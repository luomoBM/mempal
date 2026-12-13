use std::collections::HashMap;
use std::path::Path;

use rmcp::schemars::{self, JsonSchema};
use serde::Serialize;

use crate::core::db::{Database, DbError};

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProjectSummary {
    pub wing: String,
    pub path: Option<String>,
    pub last_activity: String,
    pub total: i64,
    pub evidence: i64,
    pub knowledge: i64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ResumeEvidence {
    pub drawer_id: String,
    pub source_file: Option<String>,
    pub snippet: String,
    pub added_at: String,
    pub importance: i64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ResumeCandidate {
    pub drawer_id: String,
    pub statement: Option<String>,
    pub tier: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ResumePack {
    pub wing: String,
    pub path: Option<String>,
    pub last_activity: String,
    pub total: i64,
    pub evidence: i64,
    pub knowledge: i64,
    pub recent_evidence: Vec<ResumeEvidence>,
    pub in_flight: Vec<ResumeCandidate>,
    pub next_step: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(tag = "resolution", rename_all = "snake_case")]
pub enum ResumeResolution {
    Resolved(Box<ResumePack>),
    Ambiguous {
        query: String,
        candidates: Vec<ProjectSummary>,
    },
    NotFound {
        query: String,
        available: Vec<String>,
    },
}

fn query_rows<T, P: rusqlite::Params>(
    db: &Database,
    sql: &str,
    params: P,
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, DbError> {
    Ok(db
        .conn()
        .prepare(sql)?
        .query_map(params, map)?
        .collect::<std::result::Result<Vec<_>, _>>()?)
}

pub fn list_projects(db: &Database) -> Result<Vec<ProjectSummary>, DbError> {
    let mut summaries = query_rows(
        db,
        "SELECT wing, COUNT(*), SUM(CASE WHEN memory_kind = 'evidence' THEN 1 ELSE 0 END), \
         SUM(CASE WHEN memory_kind = 'knowledge' THEN 1 ELSE 0 END), MAX(added_at) \
         FROM drawers WHERE deleted_at IS NULL GROUP BY wing",
        [],
        |row| {
            Ok(ProjectSummary {
                wing: row.get(0)?,
                path: None,
                total: row.get(1)?,
                evidence: row.get(2)?,
                knowledge: row.get(3)?,
                last_activity: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            })
        },
    )?;
    let path_map: HashMap<String, String> = query_rows(
        db,
        "SELECT wing, anchor_id, MAX(added_at) FROM drawers \
         WHERE deleted_at IS NULL AND anchor_kind = 'worktree' AND anchor_id LIKE 'worktree://%' \
         GROUP BY wing",
        [],
        |row| {
            let a: String = row.get(1)?;
            Ok((
                row.get(0)?,
                a.strip_prefix("worktree://").unwrap_or(&a).into(),
            ))
        },
    )?
    .into_iter()
    .collect();

    for s in &mut summaries {
        s.path = path_map.get(&s.wing).cloned();
    }
    let ts = |s: &ProjectSummary| s.last_activity.parse::<i64>().unwrap_or(0);
    summaries.sort_by(|a, b| ts(b).cmp(&ts(a)).then_with(|| a.wing.cmp(&b.wing)));
    Ok(summaries)
}

pub fn resume_project(
    db: &Database,
    query: &str,
    evidence_limit: usize,
    candidate_limit: usize,
) -> Result<ResumeResolution, DbError> {
    let needle = query.trim().to_lowercase();
    let projects = list_projects(db)?;
    let not_found = || ResumeResolution::NotFound {
        query: query.into(),
        available: projects.iter().map(|p| p.wing.clone()).collect(),
    };
    if needle.is_empty() {
        return Ok(not_found());
    }
    let exact: Vec<&ProjectSummary> = projects
        .iter()
        .filter(|p| p.wing.to_lowercase() == needle)
        .collect();
    let matches = if !exact.is_empty() {
        exact
    } else {
        projects
            .iter()
            .filter(|p| {
                p.wing.to_lowercase().contains(&needle)
                    || p.path
                        .as_deref()
                        .and_then(|s| Path::new(s).file_name()?.to_str())
                        .is_some_and(|n| n.to_lowercase().contains(&needle))
            })
            .collect()
    };
    match matches.as_slice() {
        [] => Ok(not_found()),
        [p] => {
            let recent_evidence = query_rows(
                db,
                "SELECT id, source_file, substr(content, 1, 200), added_at, importance \
                 FROM drawers WHERE deleted_at IS NULL AND wing = ?1 AND memory_kind = 'evidence' \
                 ORDER BY added_at DESC, importance DESC LIMIT ?2",
                rusqlite::params![&p.wing, evidence_limit as i64],
                |row| {
                    Ok(ResumeEvidence {
                        drawer_id: row.get(0)?,
                        source_file: row.get(1)?,
                        snippet: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        added_at: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        importance: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    })
                },
            )?;
            let in_flight = query_rows(
                db,
                "SELECT id, statement, tier FROM drawers \
                 WHERE deleted_at IS NULL AND wing = ?1 AND memory_kind = 'knowledge' AND status = 'candidate' \
                 ORDER BY added_at DESC LIMIT ?2",
                rusqlite::params![&p.wing, candidate_limit as i64],
                |row| {
                    Ok(ResumeCandidate {
                        drawer_id: row.get(0)?,
                        statement: row.get(1)?,
                        tier: row.get(2)?,
                    })
                },
            )?;
            let next_step = match &p.path {
                Some(path) => format!("cd {path} && mempal context \"resume {}\"", p.wing),
                None => format!(
                    "project '{}' has no recorded worktree path (legacy drawers); supply the path, then run mempal context",
                    p.wing
                ),
            };
            Ok(ResumeResolution::Resolved(Box::new(ResumePack {
                wing: p.wing.clone(),
                path: p.path.clone(),
                last_activity: p.last_activity.clone(),
                total: p.total,
                evidence: p.evidence,
                knowledge: p.knowledge,
                recent_evidence,
                in_flight,
                next_step,
            })))
        }
        _ => Ok(ResumeResolution::Ambiguous {
            query: query.into(),
            candidates: matches.into_iter().cloned().collect(),
        }),
    }
}
