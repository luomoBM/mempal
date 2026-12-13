mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use common::{
    StubEmbedder, StubEmbedderFactory, collect_files, read_toml, workspace_members, workspace_root,
};
use mempal_agent_memory::{
    anchor::{DEFAULT_FIELD, LEGACY_REPO_ANCHOR_ID},
    types::{AnchorKind, MemoryKind, SourceType},
};
use mempal_embed::{Embedder, EmbedderFactory};
use mempal_mcp_protocol::MEMORY_PROTOCOL;
use mempal_search_core::{DEFAULT_RRF_K, RankedHit, build_fts_match_query, reciprocal_rank_fusion};
use mempal_store_sqlite as store_sqlite;

fn toml_str<'a>(v: &'a toml::Value, path: &str) -> Option<&'a str> {
    path.split('.').try_fold(v, |cur, k| cur.get(k))?.as_str()
}

fn assert_publishable_path_deps(root: &Path, root_m: &toml::Value, crates: &[(&str, &str)]) {
    let ver = toml_str(root_m, "package.version").expect("root version");
    for &(name, path) in crates {
        let dep = root_m["dependencies"]
            .get(name)
            .and_then(toml::Value::as_table)
            .expect("dep");
        assert_eq!(dep.get("path").and_then(toml::Value::as_str), Some(path));
        assert_eq!(dep.get("version").and_then(toml::Value::as_str), Some(ver));
        let cm = read_toml(&root.join(path).join("Cargo.toml"));
        assert_eq!(toml_str(&cm, "package.name"), Some(name));
        assert!(
            cm["package"].get("publish").is_none(),
            "{name} must remain publishable"
        );
    }
}

#[test]
fn test_workspace_manifest_lists_public_path_version_crates() {
    let root = workspace_root();
    let manifest = read_toml(&root.join("Cargo.toml"));
    let members: BTreeSet<_> = workspace_members(&root).into_iter().collect();
    let expected = [
        ".",
        "crates/mempal-embed",
        "crates/mempal-search-core",
        "crates/mempal-agent-memory",
        "crates/mempal-mcp-protocol",
    ];
    for m in expected {
        assert!(members.contains(m), "missing workspace member {m}");
    }
    let deps = [
        ("mempal-embed", "crates/mempal-embed"),
        ("mempal-search-core", "crates/mempal-search-core"),
        ("mempal-agent-memory", "crates/mempal-agent-memory"),
        ("mempal-mcp-protocol", "crates/mempal-mcp-protocol"),
    ];
    assert_publishable_path_deps(&root, &manifest, &deps);
}

#[test]
fn test_public_reusable_crates_are_directly_usable() {
    let emb = StubEmbedder::d3();
    let factory = StubEmbedderFactory(vec![1.0, 0.0, 0.0]);
    fn assert_factory<F: EmbedderFactory>(_: &F) {}
    assert_factory(&factory);
    assert_eq!(emb.dimensions(), 3);
    assert_eq!(
        build_fts_match_query(r#"alpha "beta""#).as_deref(),
        Some(r#""alpha" AND """beta""""#)
    );

    let lists = vec![
        vec![("a".into(), "vector-a"), ("b".into(), "vector-b")],
        vec![("b".into(), "fts-b"), ("c".into(), "fts-c")],
    ];
    let fused = reciprocal_rank_fusion(lists, 3, DEFAULT_RRF_K);
    assert_eq!(
        fused.iter().map(|h| h.key.as_str()).collect::<Vec<_>>(),
        vec!["b", "a", "c"]
    );
    assert!(matches!(
        fused.first(),
        Some(RankedHit {
            item: "vector-b",
            ..
        })
    ));
    assert_eq!(MemoryKind::Evidence, MemoryKind::Evidence);
    assert_eq!(DEFAULT_FIELD, "general");
    assert!(
        LEGACY_REPO_ANCHOR_ID.starts_with("repo://")
            && MEMORY_PROTOCOL.contains("MEMPAL MEMORY PROTOCOL")
    );
    let _ = (AnchorKind::Repo, SourceType::Project);
}

#[test]
fn test_mempal_facade_preserves_legacy_public_paths() {
    fn assert_embedder<E: mempal::embed::Embedder>() {}
    assert_embedder::<StubEmbedder>();
    assert_eq!(
        mempal::core::types::MemoryKind::Evidence,
        MemoryKind::Evidence
    );
    assert_eq!(mempal::core::anchor::DEFAULT_FIELD, DEFAULT_FIELD);
    assert_eq!(
        mempal::core::protocol::MEMORY_PROTOCOL,
        mempal_mcp_protocol::MEMORY_PROTOCOL
    );
}

#[test]
fn test_workspace_split_does_not_mark_reusable_crates_private_or_change_schema() {
    let root = workspace_root();
    for path in [
        "crates/mempal-embed",
        "crates/mempal-search-core",
        "crates/mempal-agent-memory",
        "crates/mempal-mcp-protocol",
    ] {
        assert!(
            !fs::read_to_string(root.join(path).join("Cargo.toml"))
                .expect("read")
                .contains("publish = false"),
            "{path}"
        );
    }
    let db_src =
        fs::read_to_string(root.join("crates/mempal-store-sqlite/src/lib.rs")).expect("store");
    assert!(db_src.contains("pub const CURRENT_SCHEMA_VERSION: u32 = 9;"));
}

#[test]
fn test_p114_workspace_lists_coarse_runtime_crates() {
    let members: BTreeSet<_> = workspace_members(&workspace_root()).into_iter().collect();
    let coarse = [
        "crates/mempal-agent-memory",
        "crates/mempal-embed",
        "crates/mempal-mcp-protocol",
        "crates/mempal-search-core",
        "crates/mempal-store-sqlite",
        "crates/mempal-runtime",
        "crates/mempal-mcp-server",
    ];
    for m in coarse {
        assert!(members.contains(m), "missing coarse workspace member {m}");
    }
    for bad in [
        "crates/mempal-knowledge",
        "crates/mempal-cowork",
        "crates/mempal-context",
        "crates/mempal-factcheck",
    ] {
        assert!(!members.contains(bad), "forbidden fine-grained crate {bad}");
    }
}

#[test]
fn test_p114_store_sqlite_crate_owns_database_schema() {
    let _: (
        Option<store_sqlite::Database>,
        Option<store_sqlite::DbError>,
    ) = (None, None);
    assert_eq!(store_sqlite::CURRENT_SCHEMA_VERSION, 9);
}

#[test]
fn test_p114_runtime_and_mcp_crates_are_directly_usable() {
    let _: mempal_runtime::search::SearchFilters = Default::default();
    let _: Option<mempal_runtime::context::ContextRequest> = None;
    let _: Option<mempal_mcp_server::MempalMcpServer> = None;
    let _: mempal_runtime::ingest::IngestOptions<'_> = Default::default();
}

#[test]
fn test_p114_root_preserves_legacy_facades() {
    assert_eq!(
        mempal::core::db::CURRENT_SCHEMA_VERSION,
        store_sqlite::CURRENT_SCHEMA_VERSION
    );
    let _: Option<mempal::core::db::Database> = None;
    let _: mempal::search::SearchFilters = Default::default();
    let _: Option<mempal::context::ContextRequest> = None;
    let _: Option<mempal::mcp::MempalMcpServer> = None;
    let _: mempal::ingest::IngestOptions<'_> = Default::default();
}

#[test]
fn test_p114_publishable_crates_and_root_package_are_preserved() {
    let root = workspace_root();
    let manifest = read_toml(&root.join("Cargo.toml"));
    assert_eq!(toml_str(&manifest, "package.name"), Some("mempal"));
    let deps = [
        ("mempal-store-sqlite", "crates/mempal-store-sqlite"),
        ("mempal-runtime", "crates/mempal-runtime"),
        ("mempal-mcp-server", "crates/mempal-mcp-server"),
    ];
    assert_publishable_path_deps(&root, &manifest, &deps);
}

const REMOVED_TOOLS: &str = "mempal_brief mempal_projects mempal_knowledge mempal_knowledge_distill mempal_knowledge_gate mempal_knowledge_policy mempal_knowledge_promote mempal_knowledge_demote mempal_knowledge_publish_anchor mempal_knowledge_cards mempal_graph mempal_kg mempal_tunnels mempal_fact_check mempal_phase3 mempal_cowork_bus mempal_cowork_push mempal_peek_partner mempal_session_peek mempal_status mempal_doctor mempal_taxonomy mempal_field_taxonomy mempal_delete";

fn removed_tool_names_in(line: &str) -> Vec<&str> {
    let (mut found, bytes, mut i) = (Vec::new(), line.as_bytes(), 0);
    while let Some(off) = line[i..].find("mempal_") {
        let start = i + off;
        let mut end = start + "mempal_".len();
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        let tok = &line[start..end];
        if REMOVED_TOOLS.split_whitespace().any(|n| n == tok) {
            found.push(tok);
        }
        i = end;
    }
    found
}

#[test]
fn test_live_docs_use_only_new_tool_names() {
    let root = workspace_root();
    let live = [
        "README.md",
        "README_zh.md",
        "AGENTS.md",
        "CLAUDE.md",
        "docs/COWORK-RUNBOOK.md",
        "docs/MAINTENANCE-RUNBOOK.md",
        "docs/usage.md",
    ];
    let mut files: Vec<_> = live.into_iter().map(|p| root.join(p)).collect();
    collect_files(&root.join("hooks"), None, &mut files);
    collect_files(&root.join("scripts"), None, &mut files);

    let mut offenders = Vec::new();
    for file in files.into_iter().filter(|f| f.is_file()) {
        for (n, line) in fs::read_to_string(&file).expect("read").lines().enumerate() {
            for name in removed_tool_names_in(line) {
                offenders.push(format!("{}:{}: {name}", file.display(), n + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "removed MCP tool names in live docs:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn test_workspace_members_share_release_version() {
    const RELEASE_VERSION: &str = "0.10.0";
    let root = workspace_root();
    let root_m = read_toml(&root.join("Cargo.toml"));
    let members = workspace_members(&root);
    assert!(members.len() >= 8, "root plus seven crates expected");
    assert_eq!(toml_str(&root_m, "package.version"), Some(RELEASE_VERSION));

    for member in &members {
        let m = read_toml(&root.join(member).join("Cargo.toml"));
        assert_eq!(
            toml_str(&m, "package.version"),
            Some(RELEASE_VERSION),
            "{member}"
        );
        for (name, dep) in m
            .get("dependencies")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
        {
            if name.starts_with("mempal-") {
                assert_eq!(
                    dep.get("version").and_then(toml::Value::as_str),
                    Some(RELEASE_VERSION),
                    "{member} {name}"
                );
            }
        }
    }
}
