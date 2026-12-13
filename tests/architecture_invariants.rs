//! Executable architecture invariants replacing prose rules in AGENTS.md / specs/project.spec.md.

mod common;

use std::fs;

use common::{
    collect_files, evidence_drawer, new_db, read_toml, workspace_members, workspace_root,
};
use mempal::aaak::{AaakCodec, AaakMeta};
use mempal::core::db::CURRENT_SCHEMA_VERSION;
use mempal_agent_memory::types::{SearchResult, SourceType};
use mempal_mcp_protocol::MCP_INSTRUCTIONS;

fn non_test_source(content: &str) -> &str {
    content.split("#[cfg(test)]").next().unwrap_or(content)
}

fn toml_get<'a>(v: &'a toml::Value, path: &str) -> Option<&'a toml::Value> {
    path.split('.').try_fold(v, |cur, k| cur.get(k))
}

#[test]
fn test_all_workspace_crates_use_edition_2024_and_workspace_lints() {
    let root = workspace_root();
    let manifest = read_toml(&root.join("Cargo.toml"));
    let clippy = toml_get(&manifest, "workspace.lints.clippy").expect("[workspace.lints.clippy]");

    assert_eq!(
        clippy.get("unwrap_used").and_then(toml::Value::as_str),
        Some("deny")
    );
    let all_lvl = clippy.get("all").and_then(|v| {
        v.as_str()
            .or_else(|| v.get("level").and_then(toml::Value::as_str))
    });
    assert_eq!(all_lvl, Some("warn"));
    assert!(
        fs::read_to_string(root.join("clippy.toml"))
            .expect("clippy.toml")
            .contains("allow-unwrap-in-tests = true")
    );

    for member in workspace_members(&root) {
        let m = read_toml(&root.join(&member).join("Cargo.toml"));
        assert_eq!(
            toml_get(&m, "package.edition").and_then(toml::Value::as_str),
            Some("2024"),
            "{member}"
        );
        assert_eq!(
            toml_get(&m, "lints.workspace").and_then(toml::Value::as_bool),
            Some(true),
            "{member}"
        );
    }
}

#[test]
fn test_core_library_crates_do_not_depend_on_anyhow() {
    let root = workspace_root();
    let crates = [
        ("crates/mempal-agent-memory", true),
        ("crates/mempal-embed", true),
        ("crates/mempal-store-sqlite", true),
        ("crates/mempal-search-core", false),
        ("crates/mempal-mcp-protocol", false),
    ];
    for (dir, wants_thiserror) in crates {
        let m = read_toml(&root.join(dir).join("Cargo.toml"));
        let deps = m.get("dependencies").and_then(toml::Value::as_table);
        assert!(
            !deps.is_some_and(|t| t.contains_key("anyhow")),
            "{dir} must not depend on anyhow"
        );
        if wants_thiserror {
            assert!(
                deps.is_some_and(|t| t.contains_key("thiserror")),
                "{dir} must depend on thiserror"
            );
        }
    }
}

#[test]
fn test_aaak_is_not_imported_by_ingest_search_or_store() {
    let root = workspace_root();
    let mut offenders = Vec::new();
    for rel in [
        "crates/mempal-runtime/src/ingest",
        "crates/mempal-runtime/src/search",
        "crates/mempal-store-sqlite/src",
    ] {
        let dir = root.join(rel);
        let mut files = Vec::new();
        collect_files(&dir, Some("rs"), &mut files);
        assert!(
            !files.is_empty(),
            "expected .rs files under {}",
            dir.display()
        );
        for file in files {
            let src = fs::read_to_string(&file).expect("read");
            for (idx, line) in non_test_source(&src).lines().enumerate() {
                let t = line.trim();
                if !t.starts_with("//") && (t.contains("aaak") || t.contains("Aaak")) {
                    offenders.push(format!("{}:{}: {t}", file.display(), idx + 1));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "AAAK must not be imported/called by ingest, search, or store:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn test_search_result_requires_verbatim_citation_fields() {
    fn check(r: &SearchResult) {
        let _: (&String, &String, &String, &String, &Vec<String>) = (
            &r.drawer_id,
            &r.source_file,
            &r.content,
            &r.wing,
            &r.tunnel_hints,
        );
    }
    let _: fn(&SearchResult) = check;
}

#[test]
fn test_drawers_store_verbatim_raw_text_and_aaak_roundtrips() {
    let (_tmp, db) = new_db();
    assert_eq!(CURRENT_SCHEMA_VERSION, 9);
    let mut d = evidence_drawer(
        "drawer_invariant_verbatim_001",
        "Verbatim decision: use SQLite + sqlite-vec for local palace storage.",
        "architecture",
    );
    d.source_file = Some("docs/adr/0001.md".into());
    d.source_type = SourceType::Project;
    d.importance = 4;
    db.insert_drawer(&d).expect("insert");
    assert_eq!(
        db.get_drawer("drawer_invariant_verbatim_001")
            .expect("g")
            .expect("e")
            .content,
        d.content
    );

    let codec = AaakCodec::default();
    let meta = AaakMeta {
        wing: "mempal".into(),
        room: "architecture".into(),
        date: "2026-12-12".into(),
        source: "test".into(),
    };
    let text = "Decided to keep online MCP surface at 6 tools and keep governance offline on CLI.";
    let enc = codec.encode(text, &meta);
    assert_eq!(enc.document.header.version, 1);
    assert!(!codec.decode(&enc.document).is_empty());
    let rep = codec.verify_roundtrip(text, &enc.document);
    assert!(
        rep.coverage >= 0.99,
        "AAAK roundtrip coverage dropped to {}",
        rep.coverage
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
    let runtime_src = workspace_root().join("crates/mempal-runtime/src");
    let allow = [
        "doctor.rs",
        "knowledge_card_backfill.rs",
        "knowledge_card_lifecycle.rs",
        "projects.rs",
        "search/mod.rs",
    ];
    let mut files = Vec::new();
    collect_files(&runtime_src, Some("rs"), &mut files);
    let mut offenders = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&runtime_src)
            .expect("prefix")
            .to_string_lossy()
            .replace('\\', "/");
        if allow.contains(&rel.as_str()) {
            continue;
        }
        let src = fs::read_to_string(&file).expect("read");
        for (idx, line) in non_test_source(&src).lines().enumerate() {
            let t = line.trim();
            if !t.starts_with("//") && (t.contains("rusqlite") || t.contains(".conn()")) {
                offenders.push(format!("{rel}:{}: {t}", idx + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "New raw SQLite access in mempal-runtime:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn test_pure_rust_crates_forbid_unsafe_code() {
    let root = workspace_root();
    let paths = [
        "src/main.rs",
        "src/lib.rs",
        "crates/mempal-agent-memory/src/lib.rs",
        "crates/mempal-embed/src/lib.rs",
        "crates/mempal-mcp-protocol/src/lib.rs",
        "crates/mempal-search-core/src/lib.rs",
    ];
    for rel in paths {
        assert!(
            fs::read_to_string(root.join(rel))
                .expect("read")
                .contains("#![forbid(unsafe_code)]"),
            "{rel} must forbid unsafe_code"
        );
    }
}

#[test]
fn test_valid_unix_added_at_sql_excludes_malformed_and_compares_numerically() {
    use mempal_store_sqlite::{VALID_UNIX_ADDED_AT_SQL, parse_unix_timestamp_secs};
    assert_eq!(parse_unix_timestamp_secs("1710000000"), Some(1_710_000_000));
    assert_eq!(parse_unix_timestamp_secs("900000000"), Some(900_000_000));
    for bad in ["", "2026-12-12T00:00:00Z", "not-a-timestamp"] {
        assert_eq!(parse_unix_timestamp_secs(bad), None, "{bad}");
    }

    let (_tmp, db) = new_db();
    let rows = [
        ("d_nine_digit", "900000000"),
        ("d_old_ten_digit", "1700000000"),
        ("d_recent", "1800000000"),
        ("d_empty", ""),
        ("d_iso", "2026-12-12T00:00:00Z"),
        ("d_garbage", "invalid"),
    ];
    for (id, ts) in rows {
        let mut d = evidence_drawer(id, &format!("content {id}"), "ts");
        d.room = None;
        d.source_file = Some("ts.md".into());
        d.source_type = SourceType::Project;
        d.added_at = ts.into();
        d.importance = 1;
        db.insert_drawer(&d).expect("insert");
    }
    let sql = format!(
        "SELECT id FROM drawers WHERE {VALID_UNIX_ADDED_AT_SQL} AND CAST(added_at AS INTEGER) < ?1 ORDER BY CAST(added_at AS INTEGER) ASC"
    );
    let mut stmt = db.conn().prepare(&sql).expect("p");
    let matched: Vec<String> = stmt
        .query_map([1_750_000_000i64], |r| r.get(0))
        .expect("q")
        .map(|r| r.expect("r"))
        .collect();
    assert_eq!(matched, vec!["d_nine_digit", "d_old_ten_digit"]);
}

#[test]
fn test_root_agent_docs_are_minimal_identical_and_link_valid() {
    let root = workspace_root();
    let agents = fs::read_to_string(root.join("AGENTS.md")).expect("AGENTS.md");
    let claude = fs::read_to_string(root.join("CLAUDE.md")).expect("CLAUDE.md");
    assert_eq!(
        agents, claude,
        "AGENTS.md and CLAUDE.md must stay identical"
    );
    assert!(
        agents.len() <= 2048,
        "Root agent docs <= 2048B, got {}",
        agents.len()
    );
    for forbidden in ["/Users/", "/home/", "C:\\"] {
        assert!(
            !agents.contains(forbidden),
            "hardcoded machine path {forbidden}"
        );
    }
    let prefixes = [
        "scripts/", "docs/", "skills/", "crates/", "specs/", ".claude/", "src/", "tests/",
    ];
    let mut rest = agents.as_str();
    while let Some(s) = rest.find('`') {
        rest = &rest[s + 1..];
        let Some(e) = rest.find('`') else { break };
        let tok = &rest[..e];
        rest = &rest[e + 1..];
        if !tok.contains(' ') && prefixes.iter().any(|p| tok.starts_with(p)) {
            assert!(
                root.join(tok).exists(),
                "AGENTS.md references missing repo path `{tok}`"
            );
        }
    }
}
