//! Executable architecture invariants replacing prose rules in AGENTS.md / specs/project.spec.md.

use std::fs;
use std::path::{Path, PathBuf};

use mempal::aaak::{AaakCodec, AaakMeta};
use mempal::core::db::{CURRENT_SCHEMA_VERSION, Database};
use mempal_agent_memory::types::SearchResult;
use mempal_mcp_protocol::MCP_INSTRUCTIONS;
use tempfile::TempDir;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_toml(path: &Path) -> toml::Value {
    let content = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    toml::from_str(&content)
        .unwrap_or_else(|err| panic!("failed to parse {}: {err}", path.display()))
}

fn workspace_members(root: &Path) -> Vec<String> {
    let manifest = read_toml(&root.join("Cargo.toml"));
    manifest
        .get("workspace")
        .and_then(|ws| ws.get("members"))
        .and_then(toml::Value::as_array)
        .expect("workspace.members array")
        .iter()
        .map(|val| val.as_str().expect("member path string").to_string())
        .collect()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    let mut entries = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("read_dir {}: {err}", dir.display()))
        .map(|entry| entry.expect("dir entry").path())
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn non_test_source(content: &str) -> &str {
    content.split("#[cfg(test)]").next().unwrap_or(content)
}

#[test]
fn test_all_workspace_crates_use_edition_2024_and_workspace_lints() {
    let root = workspace_root();
    let root_manifest = read_toml(&root.join("Cargo.toml"));

    let clippy = root_manifest
        .get("workspace")
        .and_then(|ws| ws.get("lints"))
        .and_then(|lints| lints.get("clippy"))
        .expect("[workspace.lints.clippy] must be configured in root Cargo.toml");

    assert_eq!(
        clippy.get("unwrap_used").and_then(toml::Value::as_str),
        Some("deny"),
        "unwrap_used must be denied across workspace"
    );

    let all_level = clippy.get("all").and_then(|v| {
        v.as_str()
            .or_else(|| v.get("level").and_then(toml::Value::as_str))
    });
    assert_eq!(
        all_level,
        Some("warn"),
        "clippy::all must be enabled across workspace"
    );

    let clippy_toml = fs::read_to_string(root.join("clippy.toml")).expect("read clippy.toml");
    assert!(
        clippy_toml.contains("allow-unwrap-in-tests = true"),
        "clippy.toml must allow unwrap in tests while denying it in production code"
    );

    for member in workspace_members(&root) {
        let manifest_path = root.join(&member).join("Cargo.toml");
        let manifest = read_toml(&manifest_path);

        assert_eq!(
            manifest
                .get("package")
                .and_then(|p| p.get("edition"))
                .and_then(toml::Value::as_str),
            Some("2024"),
            "{member} must use Rust edition 2024"
        );
        assert_eq!(
            manifest
                .get("lints")
                .and_then(|l| l.get("workspace"))
                .and_then(toml::Value::as_bool),
            Some(true),
            "{member} must inherit [lints] workspace = true"
        );
    }
}

#[test]
fn test_core_library_crates_do_not_depend_on_anyhow() {
    let root = workspace_root();
    let core_libs = [
        ("crates/mempal-agent-memory", true),
        ("crates/mempal-embed", true),
        ("crates/mempal-store-sqlite", true),
        ("crates/mempal-search-core", false),
        ("crates/mempal-mcp-protocol", false),
    ];

    for (crate_dir, expects_thiserror) in core_libs {
        let manifest = read_toml(&root.join(crate_dir).join("Cargo.toml"));
        let deps = manifest.get("dependencies").and_then(toml::Value::as_table);

        let has_anyhow = deps.is_some_and(|table| table.contains_key("anyhow"));
        assert!(
            !has_anyhow,
            "{crate_dir} is a library crate and must use typed errors (thiserror), not anyhow"
        );

        if expects_thiserror {
            let has_thiserror = deps.is_some_and(|table| table.contains_key("thiserror"));
            assert!(
                has_thiserror,
                "{crate_dir} should declare thiserror for typed library errors"
            );
        }
    }
}

#[test]
fn test_aaak_is_not_imported_by_ingest_search_or_store() {
    let root = workspace_root();
    let forbidden_dirs = [
        root.join("crates/mempal-runtime/src/ingest"),
        root.join("crates/mempal-runtime/src/search"),
        root.join("crates/mempal-store-sqlite/src"),
    ];

    let mut offenders = Vec::new();
    for dir in &forbidden_dirs {
        let mut files = Vec::new();
        collect_rs_files(dir, &mut files);
        assert!(
            !files.is_empty(),
            "expected .rs files under {}",
            dir.display()
        );
        for file in files {
            let content = fs::read_to_string(&file).expect("read source file");
            for (idx, line) in non_test_source(&content).lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                if trimmed.contains("aaak") || trimmed.contains("Aaak") {
                    offenders.push(format!("{}:{}: {trimmed}", file.display(), idx + 1));
                }
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "AAAK is an output-only formatter and must not be imported/called by ingest, search, or store:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn test_search_result_requires_verbatim_citation_fields() {
    fn assert_citation_shape(result: &SearchResult) {
        let _drawer_id: &String = &result.drawer_id;
        let _source_file: &String = &result.source_file;
        let _content: &String = &result.content;
        let _wing: &String = &result.wing;
        let _tunnel_hints: &Vec<String> = &result.tunnel_hints;
    }

    let _check: fn(&SearchResult) = assert_citation_shape;
}

#[test]
fn test_drawers_store_verbatim_raw_text_and_aaak_roundtrips() {
    let tmp = TempDir::new().expect("tempdir");
    let db = Database::open(&tmp.path().join("palace.db")).expect("open db");
    assert_eq!(CURRENT_SCHEMA_VERSION, 9);

    let drawer = mempal_agent_memory::types::Drawer::new_bootstrap_evidence(
        mempal_agent_memory::types::BootstrapEvidenceArgs {
            id: "drawer_invariant_verbatim_001".to_string(),
            content: "Verbatim decision: use SQLite + sqlite-vec for local palace storage."
                .to_string(),
            wing: "mempal".to_string(),
            room: Some("architecture".to_string()),
            source_file: Some("docs/adr/0001.md".to_string()),
            source_type: mempal_agent_memory::types::SourceType::Project,
            added_at: "1710000000".to_string(),
            chunk_index: Some(0),
            importance: 4,
        },
    );
    db.insert_drawer(&drawer).expect("insert verbatim drawer");
    let fetched = db
        .get_drawer("drawer_invariant_verbatim_001")
        .expect("get drawer")
        .expect("drawer exists");
    assert_eq!(fetched.content, drawer.content);

    let codec = AaakCodec::default();
    let meta = AaakMeta {
        wing: "mempal".to_string(),
        room: "architecture".to_string(),
        date: "2026-12-12".to_string(),
        source: "test".to_string(),
    };
    let text = "Decided to keep online MCP surface at 6 tools and keep governance offline on CLI.";
    let encoded = codec.encode(text, &meta);
    assert_eq!(encoded.document.header.version, 1);
    let decoded = codec.decode(&encoded.document);
    assert!(!decoded.is_empty());
    let report = codec.verify_roundtrip(text, &encoded.document);
    assert!(
        report.coverage >= 0.99,
        "AAAK roundtrip coverage must remain high, got {}",
        report.coverage
    );
}

#[test]
fn test_mcp_instructions_budget_invariant() {
    assert!(
        MCP_INSTRUCTIONS.len() <= 2000,
        "MCP_INSTRUCTIONS exceeded 2000-char budget: {}",
        MCP_INSTRUCTIONS.len()
    );
}

#[test]
fn test_no_new_raw_sqlite_in_mempal_runtime() {
    let root = workspace_root();
    let runtime_src = root.join("crates/mempal-runtime/src");
    // Frozen legacy allowlist: new storage queries/mutations must live in mempal-store-sqlite.
    let legacy_allowlist = [
        "doctor.rs",
        "knowledge_card_backfill.rs",
        "knowledge_card_lifecycle.rs",
        "projects.rs",
        "search/mod.rs",
    ];

    let mut files = Vec::new();
    collect_rs_files(&runtime_src, &mut files);
    let mut offenders = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&runtime_src)
            .expect("strip runtime_src prefix")
            .to_string_lossy()
            .replace('\\', "/");
        if legacy_allowlist.contains(&rel.as_str()) {
            continue;
        }
        let content = fs::read_to_string(&file).expect("read runtime source");
        for (idx, line) in non_test_source(&content).lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if trimmed.contains("rusqlite") || trimmed.contains(".conn()") {
                offenders.push(format!("{rel}:{}: {trimmed}", idx + 1));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "New raw SQLite access found in mempal-runtime; put SQL in mempal-store-sqlite:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn test_pure_rust_crates_forbid_unsafe_code() {
    let root = workspace_root();
    let targets = [
        "src/main.rs",
        "src/lib.rs",
        "crates/mempal-agent-memory/src/lib.rs",
        "crates/mempal-embed/src/lib.rs",
        "crates/mempal-mcp-protocol/src/lib.rs",
        "crates/mempal-search-core/src/lib.rs",
    ];

    for rel in targets {
        let content =
            fs::read_to_string(root.join(rel)).unwrap_or_else(|err| panic!("read {rel}: {err}"));
        assert!(
            content.contains("#![forbid(unsafe_code)]"),
            "{rel} must keep #![forbid(unsafe_code)]"
        );
    }
}

#[test]
fn test_valid_unix_added_at_sql_excludes_malformed_and_compares_numerically() {
    use mempal_store_sqlite::{VALID_UNIX_ADDED_AT_SQL, parse_unix_timestamp_secs};

    assert_eq!(parse_unix_timestamp_secs("1710000000"), Some(1_710_000_000));
    assert_eq!(parse_unix_timestamp_secs("900000000"), Some(900_000_000));
    assert_eq!(parse_unix_timestamp_secs(""), None);
    assert_eq!(parse_unix_timestamp_secs("2026-12-12T00:00:00Z"), None);
    assert_eq!(parse_unix_timestamp_secs("not-a-timestamp"), None);

    let tmp = TempDir::new().expect("tempdir");
    let db = Database::open(&tmp.path().join("palace.db")).expect("open db");
    for (id, ts) in [
        ("d_nine_digit", "900000000"),
        ("d_old_ten_digit", "1700000000"),
        ("d_recent", "1800000000"),
        ("d_empty", ""),
        ("d_iso", "2026-12-12T00:00:00Z"),
        ("d_garbage", "invalid"),
    ] {
        let drawer = mempal_agent_memory::types::Drawer::new_bootstrap_evidence(
            mempal_agent_memory::types::BootstrapEvidenceArgs {
                id: id.to_string(),
                content: format!("content {id}"),
                wing: "mempal".to_string(),
                room: None,
                source_file: Some("ts.md".to_string()),
                source_type: mempal_agent_memory::types::SourceType::Project,
                added_at: ts.to_string(),
                chunk_index: Some(0),
                importance: 1,
            },
        );
        db.insert_drawer(&drawer).expect("insert drawer");
    }

    let sql = format!(
        "SELECT id FROM drawers WHERE {VALID_UNIX_ADDED_AT_SQL} AND CAST(added_at AS INTEGER) < ?1 ORDER BY CAST(added_at AS INTEGER) ASC"
    );
    let mut stmt = db.conn().prepare(&sql).expect("prepare query");
    let matched: Vec<String> = stmt
        .query_map([1_750_000_000i64], |row| row.get(0))
        .expect("query_map")
        .map(|row| row.expect("row"))
        .collect();
    assert_eq!(matched, vec!["d_nine_digit", "d_old_ten_digit"]);
}

#[test]
fn test_root_agent_docs_are_minimal_identical_and_link_valid() {
    let root = workspace_root();
    let agents = fs::read_to_string(root.join("AGENTS.md")).expect("read AGENTS.md");
    let claude = fs::read_to_string(root.join("CLAUDE.md")).expect("read CLAUDE.md");

    assert_eq!(
        agents, claude,
        "AGENTS.md and CLAUDE.md must stay identical"
    );
    assert!(
        agents.len() <= 2048,
        "Root agent instructions must stay <= 2048 bytes (got {} bytes)",
        agents.len()
    );
    for forbidden in ["/Users/", "/home/", "C:\\"] {
        assert!(
            !agents.contains(forbidden),
            "AGENTS.md must not contain hardcoded machine path {forbidden}"
        );
    }

    // Verify any backticked repo-relative path actually exists on disk.
    let mut rest = agents.as_str();
    while let Some(start) = rest.find('`') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('`') else {
            break;
        };
        let token = &rest[..end];
        rest = &rest[end + 1..];
        let is_repo_path = !token.contains(' ')
            && [
                "scripts/", "docs/", "skills/", "crates/", "specs/", ".claude/", "src/", "tests/",
            ]
            .iter()
            .any(|prefix| token.starts_with(prefix));
        if is_repo_path {
            assert!(
                root.join(token).exists(),
                "AGENTS.md references missing repo path `{token}`"
            );
        }
    }
}
