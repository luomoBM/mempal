mod common;

use std::fs;

use common::{
    CliHome, StubEmbedder, VEC3, assert_json, evidence_drawer, insert_with_vec, new_db,
    setup_mcp_server, vec384,
};
use mempal::core::db::Database;
use mempal::core::types::{RouteDecision, SearchResult, SourceType};
use mempal::ingest::{IngestOptions, ingest_file_with_options};
use mempal::search::{SearchFilters, SearchOptions, search_with_vector_options};
use serde_json::{Value, json};

fn seed_chunk(db: &Database, id: &str, body: &str, wing: &str, idx: i64, vec: &[f32]) {
    let mut d = evidence_drawer(id, body, "docs");
    d.wing = wing.into();
    d.source_file = Some("doc.md".into());
    d.source_type = SourceType::Project;
    d.added_at = format!("171000000{idx}");
    d.chunk_index = Some(idx);
    d.importance = 0;
    insert_with_vec(db, &d, vec);
}

fn seed_doc(db: &Database, count: usize, vec: &[f32]) {
    for i in 0..count {
        let needle = if i == 2 { " needle" } else { "" };
        seed_chunk(
            db,
            &format!("drawer_{i}"),
            &format!("chunk {i}{needle}"),
            "mempal",
            i as i64,
            vec,
        );
    }
}

fn search_n(
    db: &Database,
    query: &str,
    wing: &str,
    top_k: usize,
    with_neighbors: bool,
) -> Vec<SearchResult> {
    let route = RouteDecision {
        wing: Some(wing.into()),
        room: Some("docs".into()),
        confidence: 1.0,
        reason: "test".into(),
    };
    let opts = SearchOptions {
        filters: SearchFilters::default(),
        with_neighbors,
    };
    search_with_vector_options(db, query, VEC3, route, opts, top_k).expect("search")
}

#[tokio::test]
async fn test_neighbors_prev_next_boundaries_wing_isolation_and_top_k_cap() {
    let (_t1, db1) = new_db();
    seed_doc(&db1, 5, VEC3);
    let mid = search_n(&db1, "needle", "mempal", 5, true)
        .into_iter()
        .find(|r| r.drawer_id == "drawer_2")
        .expect("mid");
    let mn = mid.neighbors.expect("mid neighbors");
    assert_eq!(
        (
            mn.prev.as_ref().map(|c| c.chunk_index),
            mn.next.as_ref().map(|c| c.chunk_index)
        ),
        (Some(1), Some(3))
    );
    assert!(!mn.prev.expect("p").content.is_empty() && !mn.next.expect("n").content.is_empty());

    let first = search_n(&db1, "chunk 0", "mempal", 5, true)
        .into_iter()
        .find(|r| r.drawer_id == "drawer_0")
        .expect("first");
    let fn_ = first.neighbors.expect("first neighbors");
    assert!(fn_.prev.is_none() && fn_.next.map(|c| c.chunk_index) == Some(1));

    let last = search_n(&db1, "chunk 4", "mempal", 5, true)
        .into_iter()
        .find(|r| r.drawer_id == "drawer_4")
        .expect("last");
    let ln = last.neighbors.expect("last neighbors");
    assert!(ln.next.is_none() && ln.prev.map(|c| c.chunk_index) == Some(3));

    let (_t2, db2) = new_db();
    seed_doc(&db2, 20, VEC3);
    let big = search_n(&db2, "needle", "mempal", 20, true);
    assert!(!big.is_empty() && big.iter().all(|r| r.neighbors.is_none()));

    let (_t3, db3) = new_db();
    for (id, body, wing, idx) in [
        ("a_0", "A chunk 0", "A", 0),
        ("a_1", "A chunk 1", "A", 1),
        ("a_2", "A chunk 2 needle", "A", 2),
        ("b_3", "B chunk 3", "B", 3),
    ] {
        seed_chunk(&db3, id, body, wing, idx, VEC3);
    }
    let hit = search_n(&db3, "needle", "A", 4, true)
        .into_iter()
        .find(|r| r.drawer_id == "a_2")
        .expect("a_2");
    let hn = hit.neighbors.expect("neighbors");
    assert_eq!(hn.prev.as_ref().map(|c| c.drawer_id.as_str()), Some("a_1"));
    assert!(hn.next.is_none());

    let (_t4, db4, server) = setup_mcp_server(VEC3.to_vec());
    seed_doc(&db4, 3, VEC3);
    let resp = server
        .search_json_for_test(
            json!({"query": "needle", "wing": "mempal", "room": "docs", "top_k": 3}),
        )
        .await
        .expect("mcp");
    let v = serde_json::to_value(resp.results.first().expect("res")).expect("json");
    assert!(v.get("neighbors").is_none() && v["drawer_id"] == "drawer_2");
}

#[tokio::test]
async fn test_chunk_index_schema_sequential_ingest_and_cli_neighbors() {
    let (tmp, db) = new_db();
    assert_eq!(db.schema_version().expect("v"), 9);
    let exists: bool = db
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('drawers') WHERE name = 'chunk_index')",
            [],
            |r| r.get(0),
        )
        .expect("col");
    assert!(exists);

    let source = tmp.path().join("long.md");
    let content: String = (0..2600)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    fs::write(&source, content).expect("write");
    let opts = IngestOptions {
        room: Some("docs"),
        source_root: source.parent(),
        ..Default::default()
    };
    ingest_file_with_options(&db, &StubEmbedder::d3(), &source, "mempal", opts)
        .await
        .expect("ingest");
    let indexes: Vec<i64> = db
        .conn()
        .prepare("SELECT chunk_index FROM drawers WHERE source_file = 'long.md' AND deleted_at IS NULL ORDER BY chunk_index")
        .expect("prep")
        .query_map([], |r| r.get(0))
        .expect("q")
        .collect::<Result<Vec<_>, _>>()
        .expect("c");
    assert!(indexes.len() >= 4 && indexes == (0..indexes.len() as i64).collect::<Vec<_>>());

    let (home, cdb) = CliHome::with_db();
    seed_doc(&cdb, 5, &vec384(0.1));
    let out = home.ok_embed_s(
        "needle",
        vec384(0.1),
        "search needle --wing mempal --room docs --with-neighbors --top-k 5 --json",
    );
    let results: Vec<Value> = serde_json::from_str(&out).expect("json");
    let hit = results
        .iter()
        .find(|r| r["drawer_id"] == "drawer_2")
        .expect("hit");
    assert_json(
        hit,
        json!({"neighbors.prev.chunk_index": 1, "neighbors.next.chunk_index": 3}),
    );
}

#[test]
fn test_default_search_caps_chunks_per_source_file() {
    let (_tmp, db) = new_db();
    seed_doc(&db, 5, VEC3);
    let mut other = evidence_drawer("other_0", "chunk needle from other file", "docs");
    other.wing = "mempal".into();
    other.source_file = Some("other.md".into());
    other.source_type = SourceType::Project;
    other.chunk_index = Some(0);
    insert_with_vec(&db, &other, VEC3);

    let hits = search_n(&db, "chunk", "mempal", 5, false);
    let doc_count = hits.iter().filter(|r| r.source_file == "doc.md").count();
    assert_eq!(
        doc_count, 2,
        "default search should cap at 2 chunks per source"
    );
    assert!(
        hits.iter().any(|r| r.drawer_id == "other_0"),
        "other source should not be starved by doc.md chunks"
    );

    // Regression: top_k > 64 must not panic on clamp(min > max).
    let wide = search_n(&db, "chunk", "mempal", 65, false);
    assert!(!wide.is_empty());
}

#[test]
fn test_default_search_does_not_collapse_distinct_single_chunk_manual_agent_drawers() {
    let (_tmp, db) = new_db();
    for i in 0..4 {
        let mut d = evidence_drawer(
            &format!("manual_{i}"),
            &format!("independent architecture decision {i}"),
            "docs",
        );
        d.wing = "mempal".into();
        d.source_file = Some("codex".into());
        d.source_type = SourceType::Manual;
        d.chunk_index = Some(0);
        insert_with_vec(&db, &d, VEC3);
    }

    let hits = search_n(&db, "architecture decision", "mempal", 5, false);
    assert_eq!(
        hits.len(),
        4,
        "single-chunk manual drawers sharing an agent label must not be collapsed to 2"
    );
}
