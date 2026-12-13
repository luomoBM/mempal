use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use thiserror::Error;

use crate::core::db::Database;
use crate::embed::Embedder;

use super::{
    IngestError, IngestOptions, ingest_file_with_options, normalize::CURRENT_NORMALIZE_VERSION,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReindexMode {
    Stale,
    Force,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReindexOptions {
    pub mode: ReindexMode,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReindexReport {
    pub candidate_drawers: u64,
    pub candidate_sources: u64,
    pub processed_sources: u64,
    pub reingested_files: usize,
    pub reingested_chunks: usize,
    pub skipped_existing_chunks: usize,
    pub skipped_missing_sources: u64,
    pub skipped_missing_drawers: u64,
    pub skipped_protected_sources: u64,
    pub skipped_protected_drawers: u64,
    pub protecting_references: u64,
}

#[derive(Debug, Error)]
pub enum ReindexError {
    #[error(transparent)]
    Db(#[from] crate::core::db::DbError),
    #[error("failed to reindex source {source_file}")]
    Ingest {
        source_file: String,
        #[source]
        source: IngestError,
    },
}

#[allow(clippy::result_large_err)]
pub async fn reindex_sources<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    opts: ReindexOptions,
) -> Result<ReindexReport, ReindexError> {
    let sources = match opts.mode {
        ReindexMode::Stale => db.reindex_sources_stale(CURRENT_NORMALIZE_VERSION)?,
        ReindexMode::Force => db.reindex_sources_force()?,
    };
    let mut report = ReindexReport {
        candidate_drawers: sources.iter().map(|s| s.drawer_count).sum(),
        candidate_sources: sources.len() as u64,
        ..Default::default()
    };
    let (mut todo, mut summaries, mut counted) = (Vec::new(), HashMap::new(), HashSet::new());
    for s in sources {
        let Some(sf) = s
            .source_file
            .as_deref()
            .filter(|p| PathBuf::from(p).is_file())
        else {
            report.skipped_missing_sources += 1;
            report.skipped_missing_drawers += s.drawer_count;
            continue;
        };
        let key = (sf.to_string(), s.wing.clone());
        let sum = match summaries.get(&key) {
            Some(&v) => v,
            None => {
                let v = db.source_knowledge_reference_summary(sf, &s.wing)?;
                summaries.insert(key.clone(), v);
                v
            }
        };
        if sum.referenced_drawers > 0 {
            report.skipped_protected_sources += 1;
            report.skipped_protected_drawers += s.drawer_count;
            if counted.insert(key) {
                report.protecting_references += sum.references;
            }
            continue;
        }
        todo.push(s);
    }
    if opts.dry_run {
        return Ok(report);
    }
    for s in todo {
        let sf = s.source_file.as_deref().expect("checked Some above");
        let path = PathBuf::from(sf);
        let io = IngestOptions {
            room: s.room.as_deref(),
            source_root: path.parent(),
            source_file_override: Some(sf),
            replace_existing_source: true,
            replace_across_rooms: true,
            ..Default::default()
        };
        let st = ingest_file_with_options(db, embedder, &path, &s.wing, io)
            .await
            .map_err(|source| ReindexError::Ingest {
                source_file: sf.into(),
                source,
            })?;
        report.processed_sources += 1;
        report.reingested_files += st.files;
        report.reingested_chunks += st.chunks;
        report.skipped_existing_chunks += st.skipped;
    }
    Ok(report)
}
