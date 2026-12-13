//! Integration tests for P9-B per-source ingest lock & project path filters.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use async_trait::async_trait;
use common::{StubEmbedder, VEC3, new_db};
use mempal::core::db::Database;
use mempal::embed::{Embedder, Result as EmbedResult};
use mempal::ingest::lock::{acquire_source_lock, source_key};
use mempal::ingest::{
    IngestOptions, IngestStats, ingest_dir_with_options, ingest_file_with_options,
};
use mempal::path_filter::ProjectPathFilterOptions;
use tempfile::TempDir;

struct HoldEmbedder {
    delay: Duration,
    entered: mpsc::Sender<()>,
}

#[async_trait]
impl Embedder for HoldEmbedder {
    async fn embed(&self, texts: &[&str]) -> EmbedResult<Vec<Vec<f32>>> {
        let _ = self.entered.send(());
        tokio::time::sleep(self.delay).await;
        Ok(texts.iter().map(|_| VEC3.to_vec()).collect())
    }
    fn dimensions(&self) -> usize {
        3
    }
    fn name(&self) -> &str {
        "hold"
    }
}

fn write_f(dir: &Path, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(&p, bytes).expect("write");
    p
}

fn active_sources(db: &Database) -> Vec<String> {
    db.conn()
        .prepare("SELECT source_file FROM drawers WHERE deleted_at IS NULL ORDER BY source_file")
        .expect("prep")
        .query_map([], |r| r.get::<_, Option<String>>(0))
        .expect("q")
        .map(|r| r.expect("row").unwrap_or_default())
        .collect()
}

fn ingest_in_thread<E: Embedder + 'static>(
    db_path: PathBuf,
    file: PathBuf,
    embedder: E,
) -> IngestStats {
    tokio::runtime::Runtime::new()
        .expect("rt")
        .block_on(async move {
            let db = Database::open(&db_path).expect("db");
            ingest_file_with_options(&db, &embedder, &file, "test", IngestOptions::default())
                .await
                .expect("ingest")
        })
}

async fn ingest_dir(db: &Database, dir: &Path, filter: ProjectPathFilterOptions) -> IngestStats {
    let opts = IngestOptions {
        room: Some("docs"),
        source_root: Some(dir),
        project_filter: filter,
        ..Default::default()
    };
    ingest_dir_with_options(db, &StubEmbedder::d3(), dir, "test", opts)
        .await
        .expect("ingest dir")
}

#[test]
fn test_concurrent_same_source_locks_dedups_and_different_sources_do_not_block() {
    let tmp = TempDir::new().expect("tmp");
    let db_path = tmp.path().join("palace.db");
    Database::open(&db_path).expect("init db");
    let file = write_f(tmp.path(), "doc.md", "hello P9-B test content");
    let (tx, rx) = mpsc::channel();
    let (p1, p2, f1, f2) = (db_path.clone(), db_path.clone(), file.clone(), file);
    let h1 = thread::spawn(move || {
        ingest_in_thread(
            p1,
            f1,
            HoldEmbedder {
                delay: Duration::from_millis(250),
                entered: tx,
            },
        )
    });
    rx.recv().expect("first entered critical section");
    let h2 = thread::spawn(move || ingest_in_thread(p2, f2, StubEmbedder::d3()));
    let (s1, s2) = (h1.join().expect("t1"), h2.join().expect("t2"));

    let db_cnt = Database::open(&db_path)
        .expect("db")
        .drawer_count()
        .expect("c");
    assert_eq!(db_cnt, 1);
    assert!(s1.lock_wait_ms.is_some() && s2.lock_wait_ms.is_some());
    let waits = [s1.lock_wait_ms.unwrap_or(0), s2.lock_wait_ms.unwrap_or(0)];
    assert_eq!(waits.into_iter().filter(|ms| *ms > 0).count(), 1);
    assert_eq!((s1.chunks, s2.chunks), (1, 0));
    assert!(s2.skipped >= 1 && s2.lock_wait_ms.unwrap_or(0) > 0);

    let tmp2 = TempDir::new().expect("tmp");
    let dp = tmp2.path().join("palace.db");
    Database::open(&dp).expect("init");
    let (fa, fb) = (
        write_f(tmp2.path(), "a.md", "content A"),
        write_f(tmp2.path(), "b.md", "content B"),
    );
    let (pa, pb) = (dp.clone(), dp.clone());
    let ha = thread::spawn(move || ingest_in_thread(pa, fa, StubEmbedder::d3()));
    let hb = thread::spawn(move || ingest_in_thread(pb, fb, StubEmbedder::d3()));
    let (sa, sb) = (ha.join().expect("a"), hb.join().expect("b"));
    assert!(sa.lock_wait_ms.unwrap_or(0) < 100 && sb.lock_wait_ms.unwrap_or(0) < 100);
    assert_eq!(
        Database::open(&dp).expect("db").drawer_count().expect("c"),
        2
    );
}

#[tokio::test]
async fn test_ingest_identity_filters_dry_run_and_lock_wait_ms() {
    let (t1, db1) = new_db();
    let (fa, fb) = (
        write_f(t1.path(), "a.md", "identical boilerplate"),
        write_f(t1.path(), "b.md", "identical boilerplate"),
    );
    let opts = IngestOptions {
        room: Some("docs"),
        source_root: Some(t1.path()),
        ..Default::default()
    };
    let sa = ingest_file_with_options(&db1, &StubEmbedder::d3(), &fa, "test", opts.clone())
        .await
        .expect("a");
    let sb = ingest_file_with_options(&db1, &StubEmbedder::d3(), &fb, "test", opts)
        .await
        .expect("b");
    assert_eq!((sa.chunks, sb.chunks), (1, 1));
    assert!(sa.lock_wait_ms.is_some_and(|ms| ms < 100));
    let drawers = db1.all_active_drawers().expect("drawers");
    assert_eq!(drawers.len(), 2);
    assert_ne!(drawers[0].0, drawers[1].0);

    let (t2, db2) = new_db();
    let f = write_f(t2.path(), "doc.md", "dry run content");
    let dry = ingest_file_with_options(
        &db2,
        &StubEmbedder::d3(),
        &f,
        "test",
        IngestOptions {
            dry_run: true,
            ..Default::default()
        },
    )
    .await
    .expect("dry");
    assert!(dry.lock_wait_ms.is_none() && db2.drawer_count().expect("c") == 0);

    let (t3, db3) = new_db();
    let src3 = t3.path().join("source");
    write_f(&src3, "note.md", "only this text");
    write_f(&src3, ".DS_Store", b"meta");
    write_f(&src3, "._note.md", b"appledouble");
    write_f(&src3, "image.png", b"\x89PNG\r\n\x1a\n");
    let s3 = ingest_dir(&db3, &src3, Default::default()).await;
    assert_eq!(s3.files, 1);
    assert_eq!(s3.chunks, 1);
    assert_eq!(s3.skipped, 3);
    assert_eq!(db3.drawer_count().expect("c"), 1);

    let (t4, db4) = new_db();
    let src4 = t4.path().join("source");
    for (name, body) in [
        ("keep.md", "keep this"),
        ("dist/ignored.md", "git ignored"),
        ("generated/remember.md", "mempal ignored"),
        ("target/ignored.md", "hard ignored"),
        (".gitignore", "dist/\n"),
        (".mempalignore", "generated/\n"),
    ] {
        write_f(&src4, name, body);
    }
    let s4 = ingest_dir(&db4, &src4, Default::default()).await;
    assert_eq!((s4.files, s4.chunks), (1, 1));
    assert_eq!(active_sources(&db4), vec!["keep.md"]);

    let (_t5, db5) = new_db();
    let f5 = ProjectPathFilterOptions {
        respect_mempalignore: false,
        ..Default::default()
    };
    let s5 = ingest_dir(&db5, &src4, f5).await;
    assert_eq!(s5.files, 2);
    assert_eq!(
        active_sources(&db5),
        vec!["generated/remember.md", "keep.md"]
    );

    let (t6, db6) = new_db();
    let src6 = t6.path().join("source");
    write_f(&src6, "keep.md", "keep");
    write_f(&src6, "notes/ignored.md", "ignore");
    let custom = write_f(&src6, "custom.ignore", "notes/\n");
    let f6 = ProjectPathFilterOptions {
        custom_ignore_files: vec![custom],
        ..Default::default()
    };
    let s6 = ingest_dir(&db6, &src6, f6).await;
    assert_eq!(s6.files, 1);
    assert_eq!(active_sources(&db6), vec!["keep.md"]);

    let (t7, db7) = new_db();
    write_f(t7.path(), ".gitignore", "dist/\n");
    let manual = write_f(t7.path(), "dist/manual.md", "explicit file still ingests");
    let o7 = IngestOptions {
        room: Some("docs"),
        source_root: Some(t7.path()),
        ..Default::default()
    };
    let s7 = ingest_file_with_options(&db7, &StubEmbedder::d3(), &manual, "test", o7)
        .await
        .expect("explicit");
    assert_eq!(s7.files, 1);
    assert_eq!(s7.chunks, 1);
    assert_eq!(db7.drawer_count().expect("c"), 1);
    assert_eq!(active_sources(&db7), vec!["dist/manual.md"]);
}

#[test]
fn test_lock_released_on_guard_drop() {
    let tmp = TempDir::new().expect("tmp");
    let key = source_key(Path::new("/tmp/test-drop-release"));
    let guard1 = acquire_source_lock(tmp.path(), &key, Duration::from_secs(1)).expect("g1");
    drop(guard1);
    let guard2 = acquire_source_lock(tmp.path(), &key, Duration::from_millis(200)).expect("g2");
    assert!(guard2.wait_duration() < Duration::from_millis(200));
}

#[cfg(unix)]
#[test]
fn test_lock_timeout_and_panic_release() {
    use mempal::ingest::lock::LockError;
    use std::sync::atomic::{AtomicBool, Ordering};

    let tmp = Arc::new(TempDir::new().expect("tmp"));
    let key = source_key(Path::new("/tmp/test-timeout"));
    let done = Arc::new(AtomicBool::new(false));
    let (ta, ka, da) = (Arc::clone(&tmp), key.clone(), Arc::clone(&done));
    let holder = thread::spawn(move || {
        let _g = acquire_source_lock(ta.path(), &ka, Duration::from_secs(1)).expect("hold");
        while !da.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(20));
        }
    });
    thread::sleep(Duration::from_millis(100));
    assert!(matches!(
        acquire_source_lock(tmp.path(), &key, Duration::from_millis(300)),
        Err(LockError::Timeout { .. })
    ));
    done.store(true, Ordering::SeqCst);
    holder.join().expect("holder");

    let key2 = source_key(Path::new("/tmp/test-panic-release"));
    let (tp, kp) = (Arc::clone(&tmp), key2.clone());
    assert!(
        std::panic::catch_unwind(move || {
            let _g = acquire_source_lock(tp.path(), &kp, Duration::from_secs(1)).expect("acq");
            panic!("simulated panic");
        })
        .is_err()
    );
    let g =
        acquire_source_lock(tmp.path(), &key2, Duration::from_millis(500)).expect("after panic");
    assert!(g.wait_duration() < Duration::from_millis(500));
    assert!(
        tmp.path()
            .join("locks")
            .join(format!("{key2}.lock"))
            .exists()
    );
}
