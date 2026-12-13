//! P117: reindex must never destroy data it cannot rebuild, and dry-run must be honest.

mod common;

use std::fs;

use common::{CliHome, StubEmbedder, VEC3, evidence_drawer, evidence_link, knowledge_card, new_db};
use mempal::core::db::{Database, DbError};
use mempal::core::types::{
    KnowledgeEvidenceRole::Supporting, KnowledgeStatus::Candidate, KnowledgeTier::Qi, MemoryKind,
    SourceType,
};
use mempal::core::utils::build_bootstrap_evidence_drawer_id;
use mempal::embed::{EmbedError, Embedder};
use mempal::ingest::normalize::CURRENT_NORMALIZE_VERSION;
use mempal::ingest::reindex::{
    ReindexError, ReindexMode::Stale, ReindexOptions, ReindexReport, reindex_sources,
};
use mempal::ingest::{IngestError, IngestOptions, ingest_file_with_options};

struct TestEmbedder(Option<usize>);
#[async_trait::async_trait]
impl Embedder for TestEmbedder {
    async fn embed(&self, _: &[&str]) -> mempal::embed::Result<Vec<Vec<f32>>> {
        match self.0 {
            None => Err(EmbedError::Runtime("embedding backend unavailable".into())),
            Some(n) => Ok(vec![VEC3.to_vec(); n]),
        }
    }
    fn dimensions(&self) -> usize {
        3
    }
    fn name(&self) -> &str {
        "test"
    }
}

fn insert_stale(db: &Database, id: &str, src: &str, body: &str) {
    let mut d = evidence_drawer(id, body, "reindex");
    d.source_file = Some(src.into());
    d.source_type = SourceType::Conversation;
    d.importance = 0;
    d.normalize_version = 1;
    db.insert_drawer(&d).expect("insert stale");
}

fn active_contents(db: &Database) -> Vec<String> {
    db.conn()
        .prepare("SELECT content FROM drawers WHERE deleted_at IS NULL ORDER BY id")
        .expect("prep")
        .query_map([], |r| r.get::<_, String>(0))
        .expect("q")
        .collect::<Result<Vec<_>, _>>()
        .expect("c")
}

async fn run_stale(
    db: &Database,
    emb: &dyn Embedder,
    dry_run: bool,
) -> Result<ReindexReport, Box<ReindexError>> {
    reindex_sources(
        db,
        emb,
        ReindexOptions {
            mode: Stale,
            dry_run,
        },
    )
    .await
    .map_err(Box::new)
}

fn protect_stage1(db: &Database, kn_id: &str, ev_id: &str) {
    let mut d = evidence_drawer(kn_id, "governed knowledge content", "knowledge");
    d.source_file = Some(format!("knowledge://project/p117/{kn_id}"));
    d.importance = 4;
    d.normalize_version = CURRENT_NORMALIZE_VERSION;
    d.memory_kind = MemoryKind::Knowledge;
    d.provenance = None;
    d.statement = Some("Protected evidence must remain citable.".into());
    d.tier = Some(Qi);
    d.status = Some(Candidate);
    d.supporting_refs = vec![ev_id.into()];
    db.insert_drawer(&d).expect("stage1 ref");
}

fn protect_phase2(db: &Database, ev_id: &str) {
    let mut c = knowledge_card(
        "card_p117_protected",
        Qi,
        Candidate,
        "software-engineering",
        "Protected evidence must remain citable.",
    );
    c.anchor_id = "repo://mempal".into();
    db.insert_knowledge_card(&c).expect("card");
    db.insert_knowledge_evidence_link(&evidence_link(
        "link_p117_protected",
        "card_p117_protected",
        ev_id,
        Supporting,
    ))
    .expect("link");
}

#[test]
fn with_immediate_transaction_rolls_back_on_error_and_commit_failure() {
    let (_t1, db1) = new_db();
    insert_stale(&db1, "drawer_txn_keep", "/tmp/p117-txn.md", "keep me");
    let res: Result<(), DbError> = db1.with_immediate_transaction(|db| {
        db.replace_active_source_drawers_across_rooms_in_txn("/tmp/p117-txn.md", "mempal")?;
        Err(DbError::InvalidDrawerMetadata("boom".into()))
    });
    assert!(res.is_err());
    assert_eq!(active_contents(&db1), vec!["keep me"]);

    let (_t2, db2) = new_db();
    db2.conn()
        .execute_batch("CREATE TABLE deferred_parent (id INTEGER PRIMARY KEY); CREATE TABLE deferred_child (parent_id INTEGER, FOREIGN KEY(parent_id) REFERENCES deferred_parent(id) DEFERRABLE INITIALLY DEFERRED);")
        .expect("ddl");
    let res: Result<(), DbError> = db2.with_immediate_transaction(|db| {
        db.conn()
            .execute("INSERT INTO deferred_child(parent_id) VALUES (42)", [])?;
        Ok(())
    });
    assert!(res.is_err() && db2.conn().is_autocommit());
    let cnt: i64 = db2
        .conn()
        .query_row("SELECT COUNT(*) FROM deferred_child", [], |r| r.get(0))
        .expect("c");
    assert_eq!(cnt, 0);
}

#[tokio::test]
async fn reindex_preserves_existing_drawers_on_embed_mismatch_and_collision_errors() {
    let (t1, db1) = new_db();
    let s1 = t1.path().join("claude.jsonl");
    fs::write(
        &s1,
        serde_json::json!({"type":"assistant","message":"precious content"}).to_string(),
    )
    .expect("w");
    insert_stale(&db1, "d_prec", &s1.to_string_lossy(), "precious content");
    assert!(run_stale(&db1, &TestEmbedder(None), false).await.is_err());
    assert_eq!(active_contents(&db1), vec!["precious content"]);

    for actual in [0, 2] {
        let (t, db) = new_db();
        let s = t.path().join("mismatch.md");
        fs::write(&s, "fresh content").expect("w");
        insert_stale(&db, "d_mis", &s.to_string_lossy(), "precious old content");
        let err = *run_stale(&db, &TestEmbedder(Some(actual)), false)
            .await
            .expect_err("mismatch");
        assert!(
            matches!(err, ReindexError::Ingest { source: IngestError::EmbeddingCountMismatch { expected: 1, actual: r, .. }, .. } if r == actual),
            "{err:?}"
        );
        assert_eq!(active_contents(&db), vec!["precious old content"]);
    }

    let (t3, db3) = new_db();
    let s3 = t3.path().join("collision.md");
    fs::write(&s3, "fresh content").expect("w");
    let sf = s3.to_string_lossy().to_string();
    insert_stale(&db3, "d_col", &sf, "precious old content");
    let repl_id = build_bootstrap_evidence_drawer_id(
        "mempal",
        Some("reindex"),
        "fresh content",
        &SourceType::Project,
        Some(&sf),
    );
    let mut colliding = evidence_drawer(&repl_id, "unrelated source content", "other");
    colliding.source_file = Some("other-source.md".into());
    colliding.source_type = SourceType::Project;
    colliding.normalize_version = CURRENT_NORMALIZE_VERSION;
    db3.insert_drawer(&colliding).expect("colliding");
    let err = *run_stale(&db3, &StubEmbedder::d3(), false)
        .await
        .expect_err("collision");
    assert!(
        matches!(
            err,
            ReindexError::Ingest {
                source: IngestError::ReplacementDrawerCollision { .. },
                ..
            }
        ),
        "{err:?}"
    );
    let contents = active_contents(&db3);
    assert_eq!(contents.len(), 2);
    assert!(
        contents.iter().any(|v| v == "precious old content")
            && contents.iter().any(|v| v == "unrelated source content")
    );
}

#[tokio::test]
async fn reindex_replaces_cleanly_and_dry_run_reports_missing() {
    let (t1, db1) = new_db();
    let s1 = t1.path().join("claude.jsonl");
    fs::write(
        &s1,
        serde_json::json!({"type":"assistant","message":"fresh content"}).to_string(),
    )
    .expect("w");
    insert_stale(
        &db1,
        "d_old",
        &s1.to_string_lossy(),
        "outdated normalized content",
    );
    let rep = run_stale(&db1, &StubEmbedder::d3(), false)
        .await
        .expect("reindex");
    assert_eq!(rep.processed_sources, 1);
    assert_eq!(active_contents(&db1), vec!["fresh content"]);
    let ver: u32 = db1
        .conn()
        .query_row(
            "SELECT normalize_version FROM drawers WHERE deleted_at IS NULL",
            [],
            |r| r.get(0),
        )
        .expect("ver");
    assert_eq!(ver, CURRENT_NORMALIZE_VERSION);

    let (t2, db2) = new_db();
    let ex = t2.path().join("exists.jsonl");
    fs::write(
        &ex,
        serde_json::json!({"type":"assistant","message":"still here"}).to_string(),
    )
    .expect("w");
    insert_stale(&db2, "d_ex", &ex.to_string_lossy(), "still here");
    insert_stale(
        &db2,
        "d_gone",
        &t2.path().join("gone.jsonl").to_string_lossy(),
        "source vanished",
    );
    let dry = run_stale(&db2, &StubEmbedder::d3(), true)
        .await
        .expect("dry");
    assert_eq!(dry.candidate_sources, 2);
    assert_eq!(dry.candidate_drawers, 2);
    assert_eq!(dry.skipped_missing_sources, 1);
    assert_eq!(dry.skipped_missing_drawers, 1);
    assert_eq!(active_contents(&db2).len(), 2);
}

#[tokio::test]
async fn reindex_and_replace_protect_knowledge_referenced_sources() {
    let (t1, db1) = new_db();
    let s1 = t1.path().join("protected.md");
    fs::write(&s1, "fresh content").expect("w");
    let sf = s1.to_string_lossy().to_string();
    insert_stale(&db1, "d_prot", &sf, "precious governed evidence");
    protect_stage1(&db1, "d_kn_prot", "d_prot");
    protect_phase2(&db1, "d_prot");

    for dry_run in [true, false] {
        let rep = run_stale(&db1, &StubEmbedder::d3(), dry_run)
            .await
            .expect("reindex");
        assert_eq!(rep.processed_sources, 0);
        assert_eq!(rep.skipped_protected_sources, 1);
        assert_eq!(rep.skipped_protected_drawers, 1);
        assert_eq!(rep.protecting_references, 2);
    }
    let body = |db: &Database, id: &str| db.get_drawer(id).expect("g").expect("e").content;
    assert_eq!(body(&db1, "d_prot"), "precious governed evidence");
    let kn_refs = db1
        .get_drawer("d_kn_prot")
        .expect("g")
        .expect("e")
        .supporting_refs;
    assert_eq!(kn_refs, vec!["d_prot"]);
    assert_eq!(
        db1.knowledge_evidence_links_for_drawer("d_prot")
            .expect("l")
            .len(),
        1
    );

    let opts = IngestOptions {
        room: Some("reindex"),
        source_root: s1.parent(),
        source_file_override: Some(&sf),
        replace_existing_source: true,
        replace_across_rooms: true,
        ..Default::default()
    };
    let err = ingest_file_with_options(&db1, &StubEmbedder::d3(), &s1, "mempal", opts)
        .await
        .expect_err("protected");
    assert!(
        format!("{err:?}").contains("SourceProtectedByKnowledgeReferences"),
        "{err:?}"
    );
    assert_eq!(body(&db1, "d_prot"), "precious governed evidence");

    let home = CliHome::new();
    let db_path = home.path().join("palace.db");
    home.write_config(&format!(
        "db_path = \"{}\"\n\n[embed]\nbackend = \"api\"\ndimensions = 3\n",
        db_path.display()
    ));
    let cdb = Database::open(&db_path).expect("db");
    let cs = home.path().join("protected-cli.md");
    fs::write(&cs, "fresh content").expect("w");
    insert_stale(
        &cdb,
        "d_cli_prot",
        &cs.to_string_lossy(),
        "precious CLI evidence",
    );
    protect_stage1(&cdb, "d_kn_cli_prot", "d_cli_prot");

    home.ok_has(
        "reindex --stale --dry-run",
        "would skip 1 drawers from 1 governance-protected sources (1 knowledge references)",
    );
    home.ok_has(
        "reindex --stale",
        "skipped 1 governance-protected drawers from 1 sources (1 knowledge references)",
    );
    assert_eq!(body(&cdb, "d_cli_prot"), "precious CLI evidence");
}
