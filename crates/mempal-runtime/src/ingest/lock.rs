//! Per-source filesystem advisory lock for ingest critical sections.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum LockError {
    #[error("timed out after {} ms acquiring ingest lock on {path}", timeout.as_millis())]
    Timeout { path: PathBuf, timeout: Duration },
    #[error("io error on ingest lock {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid source_key `{0}` (empty or contains path separators)")]
    InvalidSourceKey(String),
}

#[derive(Debug)]
pub struct IngestLock {
    _file: File,
    path: PathBuf,
    wait: Duration,
}

impl IngestLock {
    pub fn wait_duration(&self) -> Duration {
        self.wait
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn source_key(source_file: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    source_file.to_string_lossy().hash(&mut h);
    format!("{:016x}", h.finish())
}

pub fn acquire_source_lock(
    mempal_home: &Path,
    key: &str,
    timeout: Duration,
) -> Result<IngestLock, LockError> {
    if key.is_empty() || key.contains('/') || key.contains('\\') || key.contains("..") {
        return Err(LockError::InvalidSourceKey(key.into()));
    }
    let dir = mempal_home.join("locks");
    if !dir.exists() {
        std::fs::create_dir_all(&dir).map_err(|source| LockError::Io {
            path: dir.clone(),
            source,
        })?;
    }
    let path = dir.join(format!("{key}.lock"));
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|source| LockError::Io {
            path: path.clone(),
            source,
        })?;
    let start = Instant::now();
    loop {
        match try_lock_exclusive(&file) {
            Ok(()) => {
                return Ok(IngestLock {
                    _file: file,
                    path,
                    wait: start.elapsed(),
                });
            }
            Err(LockAcquire::WouldBlock) => {
                if start.elapsed() >= timeout {
                    return Err(LockError::Timeout { path, timeout });
                }
                let jitter = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| u64::from(d.subsec_nanos()) % 30);
                std::thread::sleep(Duration::from_millis(50 + jitter));
            }
            Err(LockAcquire::Io(source)) => return Err(LockError::Io { path, source }),
        }
    }
}

enum LockAcquire {
    WouldBlock,
    Io(io::Error),
}

#[cfg(unix)]
fn try_lock_exclusive(file: &File) -> Result<(), LockAcquire> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    if unsafe { flock(file.as_raw_fd(), 2 | 4) } == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(11 | 35) => Err(LockAcquire::WouldBlock),
        _ => Err(LockAcquire::Io(err)),
    }
}

#[cfg(windows)]
fn try_lock_exclusive(_file: &File) -> Result<(), LockAcquire> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_key_and_validation() {
        let p = Path::new("/tmp/foo/bar.md");
        assert_eq!(source_key(p), source_key(p));
        let k = source_key(Path::new("/tmp/a/b/c.md"));
        assert!(k.len() == 16 && k.chars().all(|c| c.is_ascii_hexdigit()));
        let tmp = tempfile::tempdir().unwrap();
        for bad in ["a/b", ".."] {
            let e = acquire_source_lock(tmp.path(), bad, Duration::from_millis(100)).unwrap_err();
            assert!(matches!(e, LockError::InvalidSourceKey(_)));
        }
    }

    #[cfg(unix)]
    #[test]
    fn acquire_release_and_concurrent_serialization() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tmp = tempfile::tempdir().unwrap();
        let key = source_key(Path::new("/tmp/test-source"));
        drop(acquire_source_lock(tmp.path(), &key, Duration::from_secs(1)).expect("first"));
        let g = acquire_source_lock(tmp.path(), &key, Duration::from_millis(500)).expect("second");
        assert!(g.wait_duration() < Duration::from_millis(500));

        let ckey = source_key(Path::new("/tmp/concurrent-source"));
        let active = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    let _g =
                        acquire_source_lock(tmp.path(), &ckey, Duration::from_secs(5)).unwrap();
                    assert_eq!(active.fetch_add(1, Ordering::SeqCst), 0);
                    std::thread::sleep(Duration::from_millis(50));
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
    }
}
