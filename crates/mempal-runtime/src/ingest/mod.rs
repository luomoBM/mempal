#![warn(clippy::all)]

pub mod chunk;
pub mod detect;
pub mod diary;
pub mod lock;
pub mod noise;
pub mod normalize;
pub mod reindex;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::core::{
    db::{Database, DbError},
    types::{BootstrapEvidenceArgs, Drawer, SourceType},
    utils::{build_bootstrap_evidence_drawer_id, current_timestamp, route_room_from_taxonomy},
};
use crate::embed::Embedder;
use crate::ingest::{
    chunk::{chunk_conversation, chunk_text},
    detect::{Format, detect_format},
    normalize::{CURRENT_NORMALIZE_VERSION, NormalizeOptions, normalize_content_with_options},
};
use crate::path_filter::{ProjectPathFilterOptions, project_walk};
use thiserror::Error;

const CHUNK_WINDOW: usize = 800;
const CHUNK_OVERLAP: usize = 100;
const LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn mempal_home_from_db(db: &Database) -> PathBuf {
    db.path()
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IngestStats {
    pub files: usize,
    pub chunks: usize,
    pub skipped: usize,
    pub noise_bytes_stripped: Option<u64>,
    pub lock_wait_ms: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct IngestOptions<'a> {
    pub room: Option<&'a str>,
    pub source_root: Option<&'a Path>,
    pub dry_run: bool,
    pub source_file_override: Option<&'a str>,
    pub replace_existing_source: bool,
    pub replace_across_rooms: bool,
    pub no_strip_noise: bool,
    pub diary_rollup: bool,
    pub diary_rollup_day: Option<&'a str>,
    pub project_filter: ProjectPathFilterOptions,
}

pub type Result<T> = std::result::Result<T, IngestError>;

#[derive(Debug, Error)]
pub enum IngestError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("{context}")]
    Context {
        context: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("{0}")]
    Message(String),
    #[error("embedding count mismatch for {path}: expected {expected}, got {actual}")]
    EmbeddingCountMismatch {
        path: PathBuf,
        expected: usize,
        actual: usize,
    },
    #[error("replacement drawer id collision for {drawer_id}")]
    ReplacementDrawerCollision { drawer_id: String },
    #[error("diary_rollup requires wing=\"agent-diary\", got wing=\"{wing}\"")]
    DiaryRollupWrongWing { wing: String },
    #[error("diary_rollup requires an explicit non-empty room")]
    DiaryRollupMissingRoom,
    #[error(
        "daily rollup drawer {drawer_id} would exceed {limit_bytes} bytes ({attempted_bytes} bytes)"
    )]
    DailyRollupFull {
        drawer_id: String,
        limit_bytes: usize,
        attempted_bytes: usize,
    },
    #[error("failed to acquire ingest lock: {0}")]
    Lock(#[from] lock::LockError),
    #[error("failed to apply project ignore rules: {0}")]
    ProjectFilter(#[from] crate::path_filter::ProjectPathFilterError),
}

pub(crate) fn err_ctx<E: std::error::Error + Send + Sync + 'static>(
    context: String,
) -> impl FnOnce(E) -> IngestError {
    move |source| IngestError::Context {
        context,
        source: Box::new(source),
    }
}

pub async fn ingest_file_with_options<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    path: &Path,
    wing: &str,
    opts: IngestOptions<'_>,
) -> Result<IngestStats> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(err_ctx(format!("failed to read {}", path.display())))?;
    let mut stats = IngestStats {
        files: 1,
        ..Default::default()
    };
    let content = String::from_utf8_lossy(&bytes);
    if content.trim().is_empty() {
        return Ok(stats);
    }
    let format = detect_format(&content);
    let norm = normalize_content_with_options(
        &content,
        format,
        NormalizeOptions {
            strip_noise: !opts.no_strip_noise,
        },
    )
    .map_err(err_ctx(format!("failed to normalize {}", path.display())))?;

    if opts.diary_rollup {
        let ro = diary::DiaryRollupOptions {
            room: opts.room,
            day: opts.diary_rollup_day,
            dry_run: opts.dry_run,
            importance: 0,
        };
        let mut out = diary::ingest_diary_rollup(db, embedder, &norm.content, wing, ro).await?;
        out.stats.noise_bytes_stripped = norm.noise_bytes_stripped;
        return Ok(out.stats);
    }

    let room = match opts.room {
        Some(room) => room.to_string(),
        None => {
            let tax = db
                .taxonomy_entries()
                .map_err(err_ctx(format!("failed to load taxonomy for wing {wing}")))?;
            route_room_from_taxonomy(&norm.content, wing, &tax)
        }
    };
    let chunks = match format {
        Format::PlainText => chunk_text(&norm.content, CHUNK_WINDOW, CHUNK_OVERLAP),
        _ => chunk_conversation(&norm.content),
    };
    if chunks.is_empty() {
        return Ok(stats);
    }
    stats.noise_bytes_stripped = norm.noise_bytes_stripped;
    let source_file = opts
        .source_file_override
        .map(str::to_string)
        .unwrap_or_else(|| normalize_source_file(path, opts.source_root));
    let _lock = (!opts.dry_run)
        .then(|| {
            let g = lock::acquire_source_lock(
                &mempal_home_from_db(db),
                &lock::source_key(Path::new(&source_file)),
                LOCK_TIMEOUT,
            )?;
            stats.lock_wait_ms = Some(g.wait_duration().as_millis() as u64);
            Ok::<_, IngestError>(g)
        })
        .transpose()?;

    let source_type = match format {
        Format::PlainText => SourceType::Project,
        _ => SourceType::Conversation,
    };
    let replacing = opts.replace_existing_source && !opts.dry_run;
    let (mut pending, mut seen) = (Vec::new(), HashSet::new());

    for (idx, chunk) in chunks.iter().enumerate() {
        let id = build_bootstrap_evidence_drawer_id(
            wing,
            Some(&room),
            chunk,
            &source_type,
            Some(&source_file),
        );
        if !seen.insert(id.clone())
            || (!replacing
                && db
                    .drawer_exists(&id)
                    .map_err(err_ctx(format!("failed to check drawer {id}")))?)
        {
            stats.skipped += 1;
            continue;
        }
        if opts.dry_run {
            stats.chunks += 1;
        } else {
            pending.push((idx, chunk.as_str(), id));
        }
    }
    if opts.dry_run || pending.is_empty() {
        return Ok(stats);
    }

    let refs: Vec<&str> = pending.iter().map(|(_, c, _)| *c).collect();
    let vectors = embedder.embed(&refs).await.map_err(err_ctx(format!(
        "failed to embed chunks from {}",
        path.display()
    )))?;
    if vectors.len() != pending.len() {
        return Err(IngestError::EmbeddingCountMismatch {
            path: path.to_path_buf(),
            expected: pending.len(),
            actual: vectors.len(),
        });
    }

    let insert_rows = |db: &Database, s: &mut IngestStats| -> Result<()> {
        for ((idx, chunk, id), vec) in pending.iter().zip(&vectors) {
            let mut drawer = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
                id: id.clone(),
                content: (*chunk).into(),
                wing: wing.into(),
                room: Some(room.clone()),
                source_file: Some(source_file.clone()),
                source_type: source_type.clone(),
                added_at: current_timestamp(),
                chunk_index: Some(*idx as i64),
                importance: 0,
            });
            drawer.normalize_version = CURRENT_NORMALIZE_VERSION;
            if db
                .insert_drawer(&drawer)
                .map_err(err_ctx(format!("failed to insert drawer {id}")))?
            {
                db.insert_vector(id, vec)
                    .map_err(err_ctx(format!("failed to insert vector for {id}")))?;
                s.chunks += 1;
            } else if replacing {
                return Err(IngestError::ReplacementDrawerCollision {
                    drawer_id: drawer.id,
                });
            } else {
                s.skipped += 1;
            }
        }
        Ok(())
    };

    let mut delta = IngestStats::default();
    if replacing {
        db.with_immediate_transaction(|db| -> Result<()> {
            let res = if opts.replace_across_rooms {
                db.replace_active_source_drawers_across_rooms_in_txn(&source_file, wing)
            } else {
                db.replace_active_source_drawers_in_txn(&source_file, wing, Some(&room))
            };
            res.map_err(err_ctx(format!(
                "failed to replace source drawers for {source_file}"
            )))?;
            insert_rows(db, &mut delta)
        })?;
    } else {
        insert_rows(db, &mut delta)?;
    }
    stats.chunks += delta.chunks;
    stats.skipped += delta.skipped;
    Ok(stats)
}

pub async fn ingest_dir_with_options<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    dir: &Path,
    wing: &str,
    opts: IngestOptions<'_>,
) -> Result<IngestStats> {
    let mut stats = IngestStats::default();
    for entry in project_walk(dir, &opts.project_filter)? {
        let entry = entry.map_err(err_ctx(format!(
            "failed to walk project path {}",
            dir.display()
        )))?;
        let path = entry.path();
        if path == dir || !path.is_file() {
            continue;
        }
        if should_skip_file(path, &opts.project_filter) {
            stats.skipped += 1;
            continue;
        }
        let fs = ingest_file_with_options(db, embedder, path, wing, opts.clone()).await?;
        stats.files += fs.files;
        stats.chunks += fs.chunks;
        stats.skipped += fs.skipped;
        stats.noise_bytes_stripped = match (stats.noise_bytes_stripped, fs.noise_bytes_stripped) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
    }
    Ok(stats)
}

fn should_skip_file(path: &Path, filter: &ProjectPathFilterOptions) -> bool {
    const BINARY_EXTS: &str =
        "a|bmp|class|dll|dylib|exe|gif|ico|jar|jpeg|jpg|o|pdf|png|so|wasm|webp|zip";
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if matches!(name, ".DS_Store" | ".gitignore" | ".mempalignore")
        || name.starts_with("._")
        || filter.custom_ignore_files.iter().any(|c| {
            path == c || path.canonicalize().ok().as_ref() == c.canonicalize().ok().as_ref()
        })
    {
        return true;
    }
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        let low = e.to_ascii_lowercase();
        BINARY_EXTS.split('|').any(|b| b == low)
    })
}

fn normalize_source_file(path: &Path, source_root: Option<&Path>) -> String {
    source_root
        .and_then(|r| path.strip_prefix(r).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| path.file_name().map(PathBuf::from))
        .unwrap_or_else(|| path.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
}
