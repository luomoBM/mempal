use crate::core::{
    db::Database,
    types::{AnchorKind, BootstrapEvidenceArgs, Drawer, MemoryDomain, Provenance, SourceType},
    utils::{current_timestamp, current_unix_secs},
};
use crate::cowork::peek::days_to_ymd;
use crate::dto;
use crate::embed::Embedder;
use crate::ingest::{
    IngestError, IngestStats, LOCK_TIMEOUT, err_ctx, lock, mempal_home_from_db,
    normalize::CURRENT_NORMALIZE_VERSION,
};

pub const DIARY_ROLLUP_WING: &str = "agent-diary";
pub const DAILY_ROLLUP_LIMIT_BYTES: usize = 32 * 1024;
const DIARY_ROLLUP_SEPARATOR: &str = "\n\n---\n\n";

#[derive(Debug, Clone, Copy)]
pub struct DiaryRollupOptions<'a> {
    pub room: Option<&'a str>,
    pub day: Option<&'a str>,
    pub dry_run: bool,
    pub importance: i32,
}

dto! {
    #[derive(PartialEq, Eq)]
    struct DiaryRollupOutcome { drawer_id: String, stats: IngestStats }
}

pub struct PreparedDiaryRollup {
    pub drawer_id: String,
    pub content: String,
    pub room: String,
    pub day: String,
    pub stats: IngestStats,
    pub importance: i32,
    _lock_guard: lock::IngestLock,
}

pub fn current_rollup_day_utc() -> String {
    let (y, m, d) = days_to_ymd((current_unix_secs() / 86_400) as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn diary_rollup_drawer_id(room: &str, day: &str) -> String {
    format!("drawer_agent-diary_{room}_day_{day}")
}

fn validate_target<'a>(
    wing: &str,
    opts: DiaryRollupOptions<'a>,
) -> Result<(&'a str, String, String, IngestStats), IngestError> {
    if wing != DIARY_ROLLUP_WING {
        return Err(IngestError::DiaryRollupWrongWing { wing: wing.into() });
    }
    let room = opts
        .room
        .filter(|r| !r.trim().is_empty())
        .ok_or(IngestError::DiaryRollupMissingRoom)?;
    let day = opts
        .day
        .map(str::to_string)
        .unwrap_or_else(current_rollup_day_utc);
    let drawer_id = diary_rollup_drawer_id(room, &day);
    Ok((
        room,
        day,
        drawer_id,
        IngestStats {
            files: 1,
            chunks: 1,
            ..Default::default()
        },
    ))
}

pub fn prepare_diary_rollup(
    db: &Database,
    content: &str,
    wing: &str,
    opts: DiaryRollupOptions<'_>,
) -> Result<PreparedDiaryRollup, IngestError> {
    let (room, day, drawer_id, mut stats) = validate_target(wing, opts)?;
    let key = format!("diary_rollup_{room}_{day}");
    let guard = lock::acquire_source_lock(&mempal_home_from_db(db), &key, LOCK_TIMEOUT)?;
    stats.lock_wait_ms = Some(guard.wait_duration().as_millis() as u64);
    let merged = match db
        .get_drawer(&drawer_id)
        .map_err(err_ctx(format!("failed to check drawer {drawer_id}")))?
    {
        Some(ex) => format!("{}{DIARY_ROLLUP_SEPARATOR}{content}", ex.content),
        None => content.to_string(),
    };
    if merged.len() > DAILY_ROLLUP_LIMIT_BYTES {
        return Err(IngestError::DailyRollupFull {
            drawer_id,
            limit_bytes: DAILY_ROLLUP_LIMIT_BYTES,
            attempted_bytes: merged.len(),
        });
    }
    Ok(PreparedDiaryRollup {
        drawer_id,
        content: merged,
        room: room.into(),
        day,
        stats,
        importance: opts.importance,
        _lock_guard: guard,
    })
}

pub fn commit_prepared_diary_rollup(
    db: &Database,
    p: PreparedDiaryRollup,
    vector: &[f32],
) -> Result<DiaryRollupOutcome, IngestError> {
    let base = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
        id: p.drawer_id.clone(),
        content: p.content,
        wing: DIARY_ROLLUP_WING.into(),
        room: Some(p.room.clone()),
        source_file: Some(format!("agent-diary://rollup/{}/{}", p.room, p.day)),
        source_type: SourceType::Manual,
        added_at: current_timestamp(),
        chunk_index: Some(0),
        importance: p.importance,
    });
    let drawer = Drawer {
        normalize_version: CURRENT_NORMALIZE_VERSION,
        domain: MemoryDomain::Agent,
        field: "diary".into(),
        anchor_kind: AnchorKind::Repo,
        anchor_id: "repo://agent-diary".into(),
        parent_anchor_id: None,
        provenance: Some(Provenance::Runtime),
        ..base
    };
    db.upsert_drawer_and_replace_vector(&drawer, vector)
        .map_err(err_ctx(format!("failed to insert drawer {}", p.drawer_id)))?;
    Ok(DiaryRollupOutcome {
        drawer_id: p.drawer_id,
        stats: p.stats,
    })
}

pub async fn ingest_diary_rollup<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    content: &str,
    wing: &str,
    opts: DiaryRollupOptions<'_>,
) -> Result<DiaryRollupOutcome, IngestError> {
    if opts.dry_run {
        let (_, _, drawer_id, stats) = validate_target(wing, opts)?;
        return Ok(DiaryRollupOutcome { drawer_id, stats });
    }
    let p = prepare_diary_rollup(db, content, wing, opts)?;
    let ctx = format!(
        "failed to embed chunks from agent-diary://rollup/{}/{}",
        p.room, p.day
    );
    let vec = embedder
        .embed(&[p.content.as_str()])
        .await
        .map_err(err_ctx(ctx))?
        .into_iter()
        .next()
        .ok_or_else(|| {
            IngestError::Message(format!("embedder returned no vector for {}", p.drawer_id))
        })?;
    commit_prepared_diary_rollup(db, p, &vec)
}
