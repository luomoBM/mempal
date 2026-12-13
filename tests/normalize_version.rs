mod common;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use common::{
    CliHome, StubEmbedder, VEC3, create_legacy_db, evidence_drawer, evidence_link, knowledge_card,
    new_db, setup_mcp_server,
};
use mempal::core::db::Database;
use mempal::core::types::{
    KnowledgeEvidenceRole::Supporting, KnowledgeStatus::Candidate, KnowledgeTier::Qi, SourceType,
    Triple,
};
use mempal::ingest::lock::{acquire_source_lock, source_key};
use mempal::ingest::normalize::CURRENT_NORMALIZE_VERSION;
use mempal::ingest::reindex::{ReindexMode, ReindexOptions, ReindexReport, reindex_sources};
use mempal::ingest::{IngestOptions, ingest_file_with_options};
use tempfile::TempDir;

fn seed_v6_db(path: &Path, count: usize) {
    let conn = create_legacy_db(path, 6);
    for i in 0..count {
        conn.execute(
            "INSERT INTO drawers (id, content, wing, room, source_file, source_type, added_at, chunk_index, deleted_at, importance, provenance)
             VALUES (?1, ?2, 'mempal', 'normalize', ?3, 'project', '1710000000', ?4, NULL, 0, 'research')",
            (format!("drawer_{i:03}"), format!("content {i}"), format!("doc-{i}.md"), i as i64),
        )
        .expect("insert v6");
    }
}

fn insert_n(db: &Database, id: &str, src: &str, body: &str, ver: u32) {
    insert_ver(db, id, src, body, ver, Some("normalize"));
}

fn insert_ver(db: &Database, id: &str, src: &str, body: &str, ver: u32, room: Option<&str>) {
    let mut d = evidence_drawer(id, body, "normalize");
    d.room = room.map(str::to_string);
    d.source_file = Some(src.into());
    d.source_type = SourceType::Project;
    d.importance = 0;
    d.normalize_version = ver;
    db.insert_drawer(&d).expect("insert");
}

async fn run_reindex(db: &Database, mode: ReindexMode, dry_run: bool) -> ReindexReport {
    reindex_sources(db, &StubEmbedder::d3(), ReindexOptions { mode, dry_run })
        .await
        .expect("reindex")
}

fn query_u32s(db: &Database, sql: &str, param: Option<&str>) -> Vec<u32> {
    let mut s = db.conn().prepare(sql).expect("prep");
    let map = |r: &rusqlite::Row<'_>| r.get::<_, u32>(0);
    let rows = match param {
        Some(p) => s
            .query_map([p], map)
            .expect("q")
            .collect::<Result<Vec<_>, _>>(),
        None => s
            .query_map([], map)
            .expect("q")
            .collect::<Result<Vec<_>, _>>(),
    };
    rows.expect("collect")
}

fn stale_raw(db: &Database) -> i64 {
    db.conn()
        .query_row(
            "SELECT COUNT(*) FROM drawers WHERE deleted_at IS NULL AND normalize_version < ?1",
            [CURRENT_NORMALIZE_VERSION],
            |r| r.get(0),
        )
        .expect("stale")
}

fn active_for(db: &Database, src: &str) -> i64 {
    db.conn()
        .query_row(
            "SELECT COUNT(*) FROM drawers WHERE deleted_at IS NULL AND source_file = ?1",
            [src],
            |r| r.get(0),
        )
        .expect("active")
}

fn triple_src(db: &Database, id: &str) -> Option<String> {
    db.conn()
        .query_row(
            "SELECT source_drawer FROM triples WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("triple")
}

fn mk_triple(id: &str, subj: &str, pred: &str, obj: &str) -> Triple {
    Triple {
        id: id.into(),
        subject: subj.into(),
        predicate: pred.into(),
        object: obj.into(),
        valid_from: None,
        valid_to: None,
        confidence: 1.0,
        source_drawer: Some(subj.into()),
    }
}

#[test]
fn test_migration_v6_stamps_normalize_version_and_histogram() {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("palace.db");
    seed_v6_db(&db_path, 20);
    let db = Database::open(&db_path).expect("migrate v6");
    assert_eq!(db.schema_version().expect("s"), 9);
    assert_eq!(db.drawer_count().expect("d"), 20);
    let stamped: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM drawers WHERE normalize_version = 1",
            [],
            |r| r.get(0),
        )
        .expect("c");
    assert_eq!(stamped, 20);

    db.conn().execute("UPDATE drawers SET normalize_version = 0 WHERE id IN ('drawer_000','drawer_001','drawer_002','drawer_003','drawer_004')", []).expect("stale");
    assert_eq!(db.stale_drawer_count(1).expect("stale"), 5);
    assert_eq!(
        db.drawer_count_by_normalize_version().expect("hist"),
        vec![(0, 5), (1, 15)]
    );
}

#[tokio::test]
async fn test_new_ingest_and_reindex_modes_dry_run_stale_force_missing() {
    let (tmp, db) = new_db();
    let doc = tmp.path().join("doc.md");
    fs::write(&doc, "normalize version source content").expect("write");
    let opts = IngestOptions {
        room: Some("normalize"),
        source_root: doc.parent(),
        ..Default::default()
    };
    ingest_file_with_options(&db, &StubEmbedder::d3(), &doc, "mempal", opts)
        .await
        .expect("ingest");
    let sql = "SELECT DISTINCT normalize_version FROM drawers WHERE source_file = ?1 ORDER BY normalize_version";
    assert_eq!(
        query_u32s(&db, sql, Some("doc.md")),
        vec![CURRENT_NORMALIZE_VERSION]
    );

    let (t2, db2) = new_db();
    let src = t2.path().join("doc.md");
    fs::write(&src, "fresh").expect("w");
    insert_n(&db2, "d_stale", &src.to_string_lossy(), "old", 0);
    let dry = run_reindex(&db2, ReindexMode::Stale, true).await;
    assert_eq!(dry.candidate_drawers, 1);
    assert_eq!(dry.candidate_sources, 1);
    assert_eq!(dry.processed_sources, 0);
    assert_eq!(stale_raw(&db2), 1);

    let (t3, db3) = new_db();
    insert_n(
        &db3,
        "d_miss",
        &t3.path().join("missing.md").to_string_lossy(),
        "old",
        0,
    );
    let miss = run_reindex(&db3, ReindexMode::Stale, false).await;
    assert_eq!(miss.candidate_drawers, 1);
    assert_eq!(miss.processed_sources, 0);
    assert_eq!(miss.skipped_missing_sources, 1);
    assert_eq!(miss.skipped_missing_drawers, 1);
    assert_eq!(stale_raw(&db3), 1);

    let (t4, db4) = new_db();
    let (sa, sb) = (t4.path().join("stale.md"), t4.path().join("current.md"));
    fs::write(&sa, "fresh stale replacement").expect("w");
    fs::write(&sb, "current source").expect("w");
    let (sa_s, sb_s) = (sa.to_string_lossy(), sb.to_string_lossy());
    for i in 0..5 {
        insert_n(&db4, &format!("d_s_{i:03}"), &sa_s, &format!("old {i}"), 0);
    }
    for i in 0..15 {
        insert_n(
            &db4,
            &format!("d_c_{i:03}"),
            &sb_s,
            &format!("cur {i}"),
            CURRENT_NORMALIZE_VERSION,
        );
    }
    let st = run_reindex(&db4, ReindexMode::Stale, false).await;
    assert_eq!(st.candidate_drawers, 5);
    assert_eq!(st.candidate_sources, 1);
    assert_eq!(st.processed_sources, 1);
    assert_eq!(stale_raw(&db4), 0);
    let all_sql = "SELECT normalize_version FROM drawers WHERE deleted_at IS NULL ORDER BY id";
    assert!(
        query_u32s(&db4, all_sql, None)
            .into_iter()
            .all(|v| v == CURRENT_NORMALIZE_VERSION)
    );
    assert_eq!(
        query_u32s(&db4, sql, Some(&sb_s)),
        vec![CURRENT_NORMALIZE_VERSION]
    );

    let (t5, db5) = new_db();
    let (fa, fb) = (t5.path().join("a.md"), t5.path().join("b.md"));
    fs::write(&fa, "source a replacement").expect("w");
    fs::write(&fb, "source b replacement").expect("w");
    insert_n(&db5, "d_fa", &fa.to_string_lossy(), "old a", 0);
    insert_n(
        &db5,
        "d_fb",
        &fb.to_string_lossy(),
        "old b",
        CURRENT_NORMALIZE_VERSION,
    );
    let frc = run_reindex(&db5, ReindexMode::Force, false).await;
    assert_eq!(frc.candidate_drawers, 2);
    assert_eq!(frc.candidate_sources, 2);
    assert_eq!(frc.processed_sources, 2);
    assert_eq!(stale_raw(&db5), 0);
}

#[tokio::test]
async fn test_cli_reindex_dry_run_status_stale_count_and_per_source_lock() {
    let home = CliHome::new();
    let db_path = home.path().join("palace.db");
    home.write_db_config(&db_path);
    let db = Database::open(&db_path).expect("db");
    let miss = home.path().join("missing.md").to_string_lossy().to_string();
    for i in 0..5 {
        insert_n(&db, &format!("d_cli_{i}"), &miss, "old", 0);
    }
    home.ok_has("reindex --stale --dry-run", "would reprocess 5 drawers");
    assert_eq!(stale_raw(&db), 5);

    let (_t, mdb, server) = setup_mcp_server(VEC3.to_vec());
    for i in 0..5 {
        insert_n(&mdb, &format!("d_ms_{i}"), &format!("s-{i}.md"), "old", 0);
    }
    for i in 0..15 {
        insert_n(
            &mdb,
            &format!("d_mc_{i}"),
            &format!("c-{i}.md"),
            "cur",
            CURRENT_NORMALIZE_VERSION,
        );
    }
    let status = server.status_json_for_test().await.expect("status");
    assert_eq!(
        status.normalize_version_current,
        i32::try_from(CURRENT_NORMALIZE_VERSION).expect("i32")
    );
    assert_eq!(status.stale_drawer_count, 5);

    let tmp = TempDir::new().expect("tmp");
    let ldb_path = tmp.path().join("palace.db");
    let ldb = Database::open(&ldb_path).expect("db");
    let src = tmp.path().join("locked.md");
    fs::write(&src, "fresh locked source").expect("w");
    let src_s = src.to_string_lossy().to_string();
    insert_ver(
        &ldb,
        "drawer_locked",
        &src_s,
        "old locked",
        0,
        Some("normalize"),
    );
    drop(ldb);

    let guard = acquire_source_lock(
        tmp.path(),
        &source_key(Path::new(&src_s)),
        Duration::from_secs(1),
    )
    .expect("lock");
    let t_path = ldb_path.clone();
    let handle = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt")
            .block_on(async move {
                let db = Database::open(&t_path).expect("db");
                run_reindex(&db, ReindexMode::Stale, false).await
            })
    });
    thread::sleep(Duration::from_millis(150));
    assert!(
        !handle.is_finished(),
        "reindex must wait for per-source lock"
    );
    drop(guard);
    assert_eq!(handle.join().expect("join").processed_sources, 1);
    assert_eq!(stale_raw(&Database::open(&ldb_path).expect("reopen")), 0);
}

#[test]
fn test_replace_across_rooms_vs_scoped_and_fk_atomicity() {
    let (_t1, db) = new_db();
    insert_ver(&db, "d_null", "docs/x.md", "c1", 1, None);
    insert_ver(&db, "d_core", "docs/x.md", "c2", 1, Some("mempal-core"));
    assert_eq!(active_for(&db, "docs/x.md"), 2);
    assert_eq!(
        db.replace_active_source_drawers("docs/x.md", "mempal", Some("mempal-core"))
            .expect("scoped"),
        1
    );
    assert_eq!(active_for(&db, "docs/x.md"), 1);
    insert_ver(&db, "d_core_2", "docs/x.md", "c3", 1, Some("mempal-core"));
    assert_eq!(
        db.replace_active_source_drawers_across_rooms("docs/x.md", "mempal")
            .expect("across"),
        2
    );
    assert_eq!(active_for(&db, "docs/x.md"), 0);

    insert_ver(&db, "d_ref", "docs/y.md", "cy", 1, None);
    db.insert_triple(&mk_triple("t_ref", "d_ref", "elaborates", "other"))
        .expect("triple");
    assert_eq!(
        db.replace_active_source_drawers_across_rooms("docs/y.md", "mempal")
            .expect("replace"),
        1
    );
    assert_eq!(active_for(&db, "docs/y.md"), 0);
    assert_eq!(triple_src(&db, "t_ref"), None);

    insert_ver(&db, "d_ev", "docs/z.md", "cz", 1, None);
    db.insert_triple(&mk_triple("t_prov", "d_ev", "supports", "claim"))
        .expect("triple");
    db.insert_knowledge_card(&knowledge_card("card_x", Qi, Candidate, "general", "stmt"))
        .expect("card");
    db.insert_knowledge_evidence_link(&evidence_link("link_x", "card_x", "d_ev", Supporting))
        .expect("link");
    assert!(db.soft_delete_drawer("d_ev").expect("soft delete"));
    assert!(db.purge_deleted(None).is_err());
    assert_eq!(triple_src(&db, "t_prov"), Some("d_ev".into()));
}
