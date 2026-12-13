mod common;

use std::fs;
use std::thread;

use async_trait::async_trait;
use common::new_db;
use mempal::core::db::Database;
use mempal::embed::{Embedder, Result as EmbedResult};
use mempal::ingest::diary::{
    DAILY_ROLLUP_LIMIT_BYTES, DIARY_ROLLUP_WING, DiaryRollupOptions, DiaryRollupOutcome,
    diary_rollup_drawer_id, ingest_diary_rollup,
};
use mempal::ingest::{IngestError, IngestOptions, ingest_file_with_options};
use tempfile::TempDir;

struct LengthEmbedder;

#[async_trait]
impl Embedder for LengthEmbedder {
    async fn embed(&self, texts: &[&str]) -> EmbedResult<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|t| vec![t.len() as f32, t.bytes().map(u32::from).sum::<u32>() as f32])
            .collect())
    }
    fn dimensions(&self) -> usize {
        2
    }
    fn name(&self) -> &str {
        "length"
    }
}

async fn try_rollup(
    db: &Database,
    wing: &str,
    body: &str,
    room: &str,
    day: &str,
) -> Result<DiaryRollupOutcome, IngestError> {
    let opts = DiaryRollupOptions {
        room: Some(room),
        day: Some(day),
        dry_run: false,
        importance: 0,
    };
    ingest_diary_rollup(db, &LengthEmbedder, body, wing, opts).await
}

async fn rollup(db: &Database, body: &str, room: &str, day: &str) -> DiaryRollupOutcome {
    try_rollup(db, DIARY_ROLLUP_WING, body, room, day)
        .await
        .expect("rollup")
}

fn vec_json(db: &Database, id: &str) -> String {
    db.conn()
        .query_row(
            "SELECT vec_to_json(embedding) FROM drawer_vectors WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("vec")
}

#[tokio::test]
async fn test_diary_rollup_append_partitioning_vector_refresh_and_file_ingest() {
    let day = "2026-04-24";
    let (_t1, db) = new_db();

    let first = rollup(&db, "A", "claude", day).await;
    assert_eq!(
        (first.drawer_id.as_str(), db.drawer_count().expect("c")),
        (diary_rollup_drawer_id("claude", day).as_str(), 1)
    );
    let v_before = vec_json(&db, &first.drawer_id);
    let second = rollup(&db, "B", "claude", day).await;
    assert_eq!(
        (first.drawer_id.as_str(), db.drawer_count().expect("c")),
        (second.drawer_id.as_str(), 1)
    );
    assert_eq!(
        db.get_drawer(&first.drawer_id)
            .expect("g")
            .expect("e")
            .content,
        "A\n\n---\n\nB"
    );
    assert_ne!(v_before, vec_json(&db, &first.drawer_id));

    let next_day = rollup(&db, "C", "claude", "2026-04-25").await;
    let codex = rollup(&db, "D", "codex", day).await;
    assert_eq!(db.drawer_count().expect("c"), 3);
    assert!(next_day.drawer_id.contains("2026-04-25") && codex.drawer_id.contains("codex"));

    let (_t2, db2) = new_db();
    assert!(matches!(
        try_rollup(&db2, "mempal", "A", "claude", day).await,
        Err(IngestError::DiaryRollupWrongWing { .. })
    ));
    assert_eq!(db2.drawer_count().expect("c"), 0);

    let almost_full = "A".repeat(DAILY_ROLLUP_LIMIT_BYTES - 50);
    let r = rollup(&db2, &almost_full, "claude", day).await;
    assert!(matches!(
        try_rollup(&db2, DIARY_ROLLUP_WING, &"B".repeat(100), "claude", day).await,
        Err(IngestError::DailyRollupFull { .. })
    ));
    assert_eq!(
        db2.get_drawer(&r.drawer_id).expect("g").expect("e").content,
        almost_full
    );

    let (t3, db3) = new_db();
    let src = t3.path().join("entry.md");
    fs::write(&src, "OBSERVATION: file entry").expect("write");
    let opts = IngestOptions {
        room: Some("claude"),
        source_root: src.parent(),
        diary_rollup: true,
        diary_rollup_day: Some(day),
        ..Default::default()
    };
    let stats = ingest_file_with_options(&db3, &LengthEmbedder, &src, DIARY_ROLLUP_WING, opts)
        .await
        .expect("file rollup");
    assert_eq!(
        (stats.files, stats.chunks, db3.drawer_count().expect("c")),
        (1, 1, 1)
    );
}

#[test]
fn test_concurrent_rollup_same_day_serialized() {
    let tmp = TempDir::new().expect("tmp");
    let db_path = tmp.path().join("palace.db");
    Database::open(&db_path).expect("init");
    let handles: Vec<_> = ["X", "Y"]
        .into_iter()
        .map(|payload| {
            let p = db_path.clone();
            thread::spawn(move || {
                tokio::runtime::Runtime::new()
                    .expect("rt")
                    .block_on(async move {
                        rollup(
                            &Database::open(&p).expect("db"),
                            payload,
                            "claude",
                            "2026-04-24",
                        )
                        .await;
                    });
            })
        })
        .collect();
    for h in handles {
        h.join().expect("join");
    }
    let db = Database::open(&db_path).expect("reopen");
    assert_eq!(db.drawer_count().expect("c"), 1);
    let body = db
        .get_drawer(&diary_rollup_drawer_id("claude", "2026-04-24"))
        .expect("g")
        .expect("e")
        .content;
    assert!(body.contains('X') && body.contains('Y'), "{body}");
}
