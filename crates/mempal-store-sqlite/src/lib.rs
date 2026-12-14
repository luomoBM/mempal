use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use mempal_agent_memory::anchor;
use mempal_agent_memory::types::{
    AnchorKind, ChunkNeighbors, Drawer, ExplicitTunnel, KnowledgeCard, KnowledgeCardEvent,
    KnowledgeCardFilter, KnowledgeEvidenceLink, KnowledgeStatus, KnowledgeTier, MemoryDomain,
    MemoryKind, NeighborChunk, Provenance, ReindexSource, RuntimeAdoptionEvent,
    RuntimeAdoptionFilter, RuntimeAdoptionTrack, SourceType, TaxonomyEntry, Triple, TripleStats,
    TunnelEndpoint, TunnelFollowResult,
};
use rusqlite::{Connection, Params, Row, params, types::FromSql};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const CURRENT_SCHEMA_VERSION: u32 = 9;
pub const VALID_UNIX_ADDED_AT_SQL: &str = "(added_at != '' AND added_at NOT GLOB '*[^0-9]*')";

pub fn parse_unix_timestamp_secs(raw: &str) -> Option<i64> {
    (!raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()))
        .then(|| raw.parse().ok())
        .flatten()
}

pub fn current_timestamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or_else(|_| "0".to_string(), |d| d.as_secs().to_string())
}

fn trim_opt(v: Option<&str>) -> Option<&str> {
    v.map(str::trim).filter(|s| !s.is_empty())
}

pub fn build_tunnel_id(left: &TunnelEndpoint, right: &TunnelEndpoint) -> String {
    fn key(ep: &TunnelEndpoint) -> (&str, &str) {
        (ep.wing.trim(), trim_opt(ep.room.as_deref()).unwrap_or(""))
    }
    let mut eps = [key(left), key(right)];
    eps.sort();
    let mut hasher = Sha256::new();
    for part in [eps[0].0, eps[0].1, eps[1].0, eps[1].1] {
        hasher.update([0]);
        hasher.update(part.as_bytes());
    }
    format!("tunnel_{}", &format!("{:x}", hasher.finalize())[..16])
}

pub fn format_tunnel_endpoint(ep: &TunnelEndpoint) -> String {
    match ep.room.as_deref().filter(|r| !r.is_empty()) {
        Some(room) => format!("{}:{room}", ep.wing),
        None => ep.wing.clone(),
    }
}

const DRAWER_COLS: &str = "id, content, wing, room, source_file, source_type, added_at, \
    chunk_index, normalize_version, COALESCE(importance, 0) as importance, memory_kind, domain, \
    field, anchor_kind, anchor_id, parent_anchor_id, provenance, statement, tier, status, \
    supporting_refs, counterexample_refs, teaching_refs, verification_refs, scope_constraints, \
    trigger_hints";
const CARD_COLS: &str = "id, statement, content, tier, status, domain, field, anchor_kind, \
    anchor_id, parent_anchor_id, scope_constraints, trigger_hints, created_at, updated_at";
const EVENT_COLS: &str =
    "id, card_id, event_type, from_status, to_status, reason, actor, metadata, created_at";
const ADOPTION_COLS: &str = "id, track, signal, feature, query, context_hash, card_id, \
    evaluator_id, research_report_id, note, metadata, created_at";
const TRIPLE_COLS: &str =
    "id, subject, predicate, object, valid_from, valid_to, confidence, source_drawer";
const TUNNEL_COLS: &str =
    "id, left_wing, left_room, right_wing, right_room, label, created_at, created_by, deleted_at";

const INSERT_DRAWER_SQL: &str = "INSERT INTO drawers (id, content, wing, room, source_file, \
    source_type, added_at, chunk_index, normalize_version, importance, memory_kind, domain, \
    field, anchor_kind, anchor_id, parent_anchor_id, provenance, statement, tier, status, \
    supporting_refs, counterexample_refs, teaching_refs, verification_refs, scope_constraints, \
    trigger_hints) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,\
    ?20,?21,?22,?23,?24,?25,?26) ON CONFLICT(id) DO NOTHING";
const UPDATE_DRAWER_SQL: &str = "UPDATE drawers SET content=?2, wing=?3, room=?4, \
    source_file=?5, source_type=?6, added_at=?7, chunk_index=?8, normalize_version=?9, \
    importance=?10, memory_kind=?11, domain=?12, field=?13, anchor_kind=?14, anchor_id=?15, \
    parent_anchor_id=?16, provenance=?17, statement=?18, tier=?19, status=?20, \
    supporting_refs=?21, counterexample_refs=?22, teaching_refs=?23, verification_refs=?24, \
    scope_constraints=?25, trigger_hints=?26 WHERE id=?1 AND deleted_at IS NULL";

const INSERT_CARD_SQL: &str = "INSERT INTO knowledge_cards (id, statement, content, tier, status, \
    domain, field, anchor_kind, anchor_id, parent_anchor_id, scope_constraints, trigger_hints, \
    created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)";
const UPDATE_CARD_SQL: &str = "UPDATE knowledge_cards SET statement=?2, content=?3, tier=?4, \
    status=?5, domain=?6, field=?7, anchor_kind=?8, anchor_id=?9, parent_anchor_id=?10, \
    scope_constraints=?11, trigger_hints=?12, updated_at=?14 WHERE id=?1";
const FTS_DELETE_SQL: &str =
    "INSERT INTO drawers_fts(drawers_fts, rowid, content) VALUES ('delete', ?1, ?2)";

static SQLITE_VEC_AUTO_EXTENSION: OnceLock<Result<(), String>> = OnceLock::new();

#[derive(Debug, Error)]
pub enum DbError {
    #[error("failed to create database directory for {path}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to read database metadata for {path}")]
    Metadata {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("failed to parse taxonomy keywords JSON")]
    Json(#[from] serde_json::Error),
    #[error("invalid source_type stored in database: {0}")]
    InvalidSourceType(String),
    #[error("invalid {kind} stored in database: {value}")]
    InvalidEnumValue { kind: &'static str, value: String },
    #[error("invalid drawer metadata: {0}")]
    InvalidDrawerMetadata(String),
    #[error(
        "source {source_file} in wing {wing} is protected by {references} knowledge references across {referenced_drawers} drawers"
    )]
    SourceProtectedByKnowledgeReferences {
        source_file: String,
        wing: String,
        referenced_drawers: u64,
        references: u64,
    },
    #[error("invalid tunnel: {0}")]
    InvalidTunnel(String),
    #[error("invalid Unix epoch timestamp in seconds: {0}")]
    InvalidTimestamp(String),
    #[error("failed to register sqlite-vec auto extension: {0}")]
    RegisterVec(String),
    #[error("database schema version {current} is newer than supported version {supported}")]
    UnsupportedSchemaVersion { current: u32, supported: u32 },
}

pub struct Database {
    conn: Connection,
    path: PathBuf,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KnowledgeReferenceSummary {
    pub referenced_drawers: u64,
    pub references: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProvenanceBackfillReport {
    pub dry_run: bool,
    pub all_manual: bool,
    pub matched: u64,
    pub updated: u64,
    pub total_manual_human_evidence: u64,
}

const MANUAL_PROVENANCE_BASE_WHERE: &str = "deleted_at IS NULL AND source_type = 'manual' AND memory_kind = 'evidence' AND provenance = 'human'";

const MANUAL_PROVENANCE_AGENT_SOURCE_WHERE: &str = "(source_file IS NULL \
    OR TRIM(source_file) = '' \
    OR LOWER(source_file) LIKE 'mempal://%' \
    OR LOWER(source_file) LIKE 'cowork-capture://%' \
    OR LOWER(source_file) LIKE 'agent-diary://%' \
    OR LOWER(source_file) LIKE '%codex%' \
    OR LOWER(source_file) LIKE '%claude%' \
    OR LOWER(source_file) LIKE '%hook%' \
    OR LOWER(source_file) LIKE '%agent%' \
    OR LOWER(source_file) LIKE '%mcp%' \
    OR LOWER(source_file) LIKE '%cowork%' \
    OR LOWER(source_file) LIKE '%gemini%' \
    OR LOWER(source_file) LIKE '%cursor%' \
    OR LOWER(source_file) LIKE '%copilot%')";

impl Database {
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| DbError::CreateDir {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        register_sqlite_vec()?;
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        apply_migrations(&conn)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn query_all<T, P: Params>(
        &self,
        sql: &str,
        params: P,
        mut map: impl FnMut(&Row<'_>) -> Result<T, DbError>,
    ) -> Result<Vec<T>, DbError> {
        let mut stmt = self.conn.prepare(sql)?;
        let mut rows = stmt.query(params)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(map(row)?);
        }
        Ok(out)
    }

    fn query_opt<T, P: Params>(
        &self,
        sql: &str,
        params: P,
        map: impl FnOnce(&Row<'_>) -> Result<T, DbError>,
    ) -> Result<Option<T>, DbError> {
        let mut stmt = self.conn.prepare(sql)?;
        let mut rows = stmt.query(params)?;
        rows.next()?.map(map).transpose()
    }

    fn query_scalar<T: FromSql, P: Params>(&self, sql: &str, params: P) -> Result<T, DbError> {
        Ok(self.conn.query_row(sql, params, |r| r.get(0))?)
    }

    fn exec(&self, sql: &str, params: impl Params) -> Result<usize, DbError> {
        Ok(self.conn.execute(sql, params)?)
    }

    fn exec_ok(&self, sql: &str, params: impl Params) -> Result<(), DbError> {
        self.exec(sql, params)?;
        Ok(())
    }

    fn exec_changed(&self, sql: &str, params: impl Params) -> Result<bool, DbError> {
        Ok(self.exec(sql, params)? > 0)
    }

    fn exists(&self, sql: &str, params: impl Params) -> Result<bool, DbError> {
        Ok(self.query_scalar::<i64, _>(sql, params)? == 1)
    }

    fn delete_drawer_refs(&self, id: &str, vecs: bool) -> Result<(), DbError> {
        if vecs {
            self.exec_ok("DELETE FROM drawer_vectors WHERE id = ?1", [id])?;
        }
        self.exec_ok(
            "UPDATE triples SET source_drawer = NULL WHERE source_drawer = ?1",
            [id],
        )
    }

    fn execute_drawer_sql(&self, sql: &str, d: &Drawer) -> Result<usize, DbError> {
        validate_anchor(&d.domain, &d.anchor_kind)?;
        self.exec(
            sql,
            params![
                d.id,
                d.content,
                d.wing,
                d.room,
                d.source_file,
                d.source_type.as_str(),
                d.added_at,
                d.chunk_index,
                i64::from(d.normalize_version),
                d.importance,
                d.memory_kind.as_str(),
                d.domain.as_str(),
                d.field,
                d.anchor_kind.as_str(),
                d.anchor_id,
                d.parent_anchor_id,
                d.provenance.as_ref().map(Provenance::as_str),
                d.statement,
                d.tier.as_ref().map(KnowledgeTier::as_str),
                d.status.as_ref().map(KnowledgeStatus::as_str),
                encode_json(&d.supporting_refs)?,
                encode_json(&d.counterexample_refs)?,
                encode_json(&d.teaching_refs)?,
                encode_json(&d.verification_refs)?,
                d.scope_constraints,
                encode_opt_json(d.trigger_hints.as_ref())?,
            ],
        )
    }

    fn execute_card_sql(&self, sql: &str, c: &KnowledgeCard) -> Result<usize, DbError> {
        validate_anchor(&c.domain, &c.anchor_kind)?;
        self.exec(
            sql,
            params![
                c.id,
                c.statement,
                c.content,
                c.tier.as_str(),
                c.status.as_str(),
                c.domain.as_str(),
                c.field,
                c.anchor_kind.as_str(),
                c.anchor_id,
                c.parent_anchor_id,
                c.scope_constraints,
                encode_opt_json(c.trigger_hints.as_ref())?,
                c.created_at,
                c.updated_at,
            ],
        )
    }

    pub fn insert_drawer(&self, drawer: &Drawer) -> Result<bool, DbError> {
        Ok(self.execute_drawer_sql(INSERT_DRAWER_SQL, drawer)? == 1)
    }

    pub fn taxonomy_entries(&self) -> Result<Vec<TaxonomyEntry>, DbError> {
        self.query_all(
            "SELECT wing, room, display_name, keywords FROM taxonomy ORDER BY wing, room",
            [],
            |r| {
                let keywords = col_opt_json::<Value>(r, 3)?
                    .and_then(|v| v.as_array().cloned())
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                Ok(TaxonomyEntry {
                    wing: r.get(0)?,
                    room: r.get(1)?,
                    display_name: r.get(2)?,
                    keywords,
                })
            },
        )
    }

    pub fn upsert_taxonomy_entry(&self, entry: &TaxonomyEntry) -> Result<(), DbError> {
        self.exec_ok(
            "INSERT INTO taxonomy (wing, room, display_name, keywords) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(wing, room) DO UPDATE SET display_name = excluded.display_name, keywords = excluded.keywords",
            params![entry.wing, entry.room, entry.display_name, encode_json(&entry.keywords)?],
        )
    }

    pub fn top_drawers(&self, limit: usize) -> Result<Vec<Drawer>, DbError> {
        let limit = i64::try_from(limit)
            .map_err(|_| rusqlite::Error::InvalidParameterName("limit".into()))?;
        self.query_all(
            &format!(
                "SELECT {DRAWER_COLS} FROM drawers WHERE deleted_at IS NULL \
                 ORDER BY importance DESC, CAST(added_at AS INTEGER) DESC, id DESC LIMIT ?1"
            ),
            [limit],
            drawer_from_row,
        )
    }

    pub fn drawer_exists(&self, drawer_id: &str) -> Result<bool, DbError> {
        self.exists(
            "SELECT EXISTS(SELECT 1 FROM drawers WHERE id = ?1 AND deleted_at IS NULL)",
            [drawer_id],
        )
    }

    pub fn insert_vector(&self, drawer_id: &str, vector: &[f32]) -> Result<(), DbError> {
        self.ensure_vectors_table(vector.len())?;
        self.exec_ok(
            "INSERT INTO drawer_vectors (id, embedding) VALUES (?1, vec_f32(?2))",
            params![drawer_id, encode_json(vector)?],
        )
    }

    pub fn upsert_drawer_and_replace_vector(
        &self,
        drawer: &Drawer,
        vector: &[f32],
    ) -> Result<(), DbError> {
        validate_anchor(&drawer.domain, &drawer.anchor_kind)?;
        self.ensure_vectors_table(vector.len())?;
        let existing = self.query_opt(
            "SELECT rowid, content FROM drawers WHERE id = ?1 AND deleted_at IS NULL",
            [&drawer.id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )?;
        let Some((rowid, old_content)) = existing else {
            if self.insert_drawer(drawer)? {
                return self.insert_vector(&drawer.id, vector);
            }
            return Ok(());
        };
        let vec_json = encode_json(vector)?;
        self.with_immediate_transaction(|db| {
            let fts = db.table_exists("drawers_fts")?;
            if fts {
                db.exec_ok(FTS_DELETE_SQL, params![rowid, old_content])?;
            }
            db.execute_drawer_sql(UPDATE_DRAWER_SQL, drawer)?;
            if fts {
                db.exec_ok(
                    "INSERT INTO drawers_fts(rowid, content) VALUES (?1, ?2)",
                    params![rowid, drawer.content],
                )?;
            }
            db.exec_ok("DELETE FROM drawer_vectors WHERE id = ?1", [&drawer.id])?;
            db.exec_ok(
                "INSERT INTO drawer_vectors (id, embedding) VALUES (?1, vec_f32(?2))",
                params![drawer.id, vec_json],
            )
        })
    }

    fn ensure_vectors_table(&self, dim: usize) -> Result<(), DbError> {
        if !self.table_exists("drawer_vectors")? {
            self.conn.execute_batch(&format!(
                "CREATE VIRTUAL TABLE IF NOT EXISTS drawer_vectors USING vec0(id TEXT PRIMARY KEY, embedding FLOAT[{dim}]);"
            ))?;
        }
        Ok(())
    }

    pub fn drawer_count(&self) -> Result<i64, DbError> {
        self.query_scalar("SELECT COUNT(*) FROM drawers WHERE deleted_at IS NULL", [])
    }

    pub fn stale_drawer_count(&self, current_normalize_version: u32) -> Result<i64, DbError> {
        self.query_scalar(
            "SELECT COUNT(*) FROM drawers WHERE deleted_at IS NULL AND normalize_version < ?1",
            [i64::from(current_normalize_version)],
        )
    }

    pub fn drawer_count_by_normalize_version(&self) -> Result<Vec<(u32, i64)>, DbError> {
        self.query_all(
            "SELECT normalize_version, COUNT(*) FROM drawers WHERE deleted_at IS NULL \
             GROUP BY normalize_version ORDER BY normalize_version",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    pub fn diary_rollup_days(&self) -> Result<u32, DbError> {
        let count: i64 = self.query_scalar(
            "SELECT COUNT(DISTINCT substr(source_file, length(source_file) - 9, 10)) \
             FROM drawers WHERE deleted_at IS NULL AND wing = 'agent-diary' \
             AND source_file LIKE 'agent-diary://rollup/%'",
            [],
        )?;
        Ok(count as u32)
    }

    fn reindex_sources(&self, max_ver: Option<u32>) -> Result<Vec<ReindexSource>, DbError> {
        self.query_all(
            "SELECT source_file, wing, room, COUNT(*) FROM drawers \
             WHERE deleted_at IS NULL AND (?1 IS NULL OR normalize_version < ?1) \
             GROUP BY source_file, wing, room ORDER BY source_file, wing, room",
            [max_ver.map(i64::from)],
            |r| {
                Ok(ReindexSource {
                    source_file: r.get(0)?,
                    wing: r.get(1)?,
                    room: r.get(2)?,
                    drawer_count: r.get::<_, i64>(3)? as u64,
                })
            },
        )
    }

    pub fn reindex_sources_stale(
        &self,
        current_normalize_version: u32,
    ) -> Result<Vec<ReindexSource>, DbError> {
        self.reindex_sources(Some(current_normalize_version))
    }

    pub fn reindex_sources_force(&self) -> Result<Vec<ReindexSource>, DbError> {
        self.reindex_sources(None)
    }

    pub fn source_knowledge_reference_summary(
        &self,
        source_file: &str,
        wing: &str,
    ) -> Result<KnowledgeReferenceSummary, DbError> {
        let (referenced_drawers, references) = self.conn.query_row(
            "WITH all_refs(evidence_id) AS (\
                SELECT ref.value FROM drawers k, json_each(k.supporting_refs) ref WHERE k.deleted_at IS NULL AND k.memory_kind = 'knowledge' \
                UNION ALL SELECT ref.value FROM drawers k, json_each(k.counterexample_refs) ref WHERE k.deleted_at IS NULL AND k.memory_kind = 'knowledge' \
                UNION ALL SELECT ref.value FROM drawers k, json_each(k.teaching_refs) ref WHERE k.deleted_at IS NULL AND k.memory_kind = 'knowledge' \
                UNION ALL SELECT ref.value FROM drawers k, json_each(k.verification_refs) ref WHERE k.deleted_at IS NULL AND k.memory_kind = 'knowledge' \
                UNION ALL SELECT evidence_drawer_id FROM knowledge_evidence_links\
             ) SELECT COUNT(DISTINCT e.id), COUNT(*) FROM all_refs \
             JOIN drawers e ON e.id = all_refs.evidence_id \
             WHERE e.deleted_at IS NULL AND e.source_file = ?1 AND e.wing = ?2",
            (source_file, wing),
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?;
        Ok(KnowledgeReferenceSummary {
            referenced_drawers: referenced_drawers as u64,
            references: references as u64,
        })
    }

    pub fn with_immediate_transaction<T, E: From<DbError>>(
        &self,
        f: impl FnOnce(&Self) -> Result<T, E>,
    ) -> Result<T, E> {
        run_in_txn(&self.conn, || f(self))
    }

    fn replace_source_in_txn(
        &self,
        source_file: &str,
        wing: &str,
        room_filter: Option<Option<&str>>,
    ) -> Result<u64, DbError> {
        let summary = self.source_knowledge_reference_summary(source_file, wing)?;
        if summary.referenced_drawers > 0 {
            return Err(DbError::SourceProtectedByKnowledgeReferences {
                source_file: source_file.to_string(),
                wing: wing.to_string(),
                referenced_drawers: summary.referenced_drawers,
                references: summary.references,
            });
        }
        let (has_room, room) = room_filter.map_or((0i64, None), |r| (1i64, r));
        let rows: Vec<(i64, String, String)> = self.query_all(
            "SELECT rowid, id, content FROM drawers \
             WHERE deleted_at IS NULL AND source_file = ?1 AND wing = ?2 \
             AND (?3 = 0 OR (?4 IS NULL AND room IS NULL) OR room = ?4) ORDER BY rowid",
            params![source_file, wing, has_room, room],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if rows.is_empty() {
            return Ok(0);
        }
        let (fts, vecs) = (
            self.table_exists("drawers_fts")?,
            self.table_exists("drawer_vectors")?,
        );
        for (rowid, id, content) in &rows {
            if fts {
                self.exec(FTS_DELETE_SQL, params![rowid, content])?;
            }
            self.delete_drawer_refs(id, vecs)?;
            self.exec("DELETE FROM drawers WHERE rowid = ?1", [rowid])?;
        }
        Ok(rows.len() as u64)
    }

    pub fn replace_active_source_drawers_in_txn(
        &self,
        src: &str,
        wing: &str,
        room: Option<&str>,
    ) -> Result<u64, DbError> {
        self.replace_source_in_txn(src, wing, Some(room))
    }

    pub fn replace_active_source_drawers_across_rooms_in_txn(
        &self,
        src: &str,
        wing: &str,
    ) -> Result<u64, DbError> {
        self.replace_source_in_txn(src, wing, None)
    }

    pub fn replace_active_source_drawers(
        &self,
        src: &str,
        wing: &str,
        room: Option<&str>,
    ) -> Result<u64, DbError> {
        self.with_immediate_transaction(|db| db.replace_source_in_txn(src, wing, Some(room)))
    }

    pub fn replace_active_source_drawers_across_rooms(
        &self,
        src: &str,
        wing: &str,
    ) -> Result<u64, DbError> {
        self.with_immediate_transaction(|db| db.replace_source_in_txn(src, wing, None))
    }

    fn table_exists(&self, table_name: &str) -> Result<bool, DbError> {
        self.exists(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name = ?1)",
            [table_name],
        )
    }

    pub fn taxonomy_count(&self) -> Result<i64, DbError> {
        self.query_scalar("SELECT COUNT(*) FROM taxonomy", [])
    }

    pub fn scope_counts(&self) -> Result<Vec<(String, Option<String>, i64)>, DbError> {
        self.query_all(
            "SELECT wing, room, COUNT(*) FROM drawers WHERE deleted_at IS NULL \
             GROUP BY wing, room ORDER BY wing, room",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    }

    pub fn distill_field_counts(&self) -> Result<Vec<(String, i64, i64)>, DbError> {
        self.query_all(
            "SELECT field, \
             SUM(CASE WHEN memory_kind = 'evidence' THEN 1 ELSE 0 END), \
             SUM(CASE WHEN memory_kind = 'knowledge' AND status IN ('promoted', 'canonical') THEN 1 ELSE 0 END) \
             FROM drawers WHERE deleted_at IS NULL GROUP BY field",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    }

    pub fn sample_evidence_drawer_ids(
        &self,
        field: &str,
        limit: usize,
    ) -> Result<Vec<String>, DbError> {
        self.query_all(
            "SELECT id FROM drawers WHERE deleted_at IS NULL AND memory_kind = 'evidence' \
             AND field = ?1 ORDER BY rowid LIMIT ?2",
            params![field, limit as i64],
            |r| Ok(r.get(0)?),
        )
    }

    pub fn get_drawer(&self, drawer_id: &str) -> Result<Option<Drawer>, DbError> {
        self.query_opt(
            &format!("SELECT {DRAWER_COLS} FROM drawers WHERE id = ?1 AND deleted_at IS NULL"),
            [drawer_id],
            drawer_from_row,
        )
    }

    pub fn update_knowledge_lifecycle(
        &self,
        drawer_id: &str,
        status: &KnowledgeStatus,
        verification_refs: &[String],
        counterexample_refs: &[String],
    ) -> Result<bool, DbError> {
        self.exec_changed(
            "UPDATE drawers SET status = ?2, verification_refs = ?3, counterexample_refs = ?4 \
             WHERE id = ?1 AND deleted_at IS NULL AND memory_kind = 'knowledge'",
            params![
                drawer_id,
                status.as_str(),
                encode_json(verification_refs)?,
                encode_json(counterexample_refs)?,
            ],
        )
    }

    pub fn update_knowledge_anchor(
        &self,
        drawer_id: &str,
        anchor_kind: &AnchorKind,
        anchor_id: &str,
        parent_anchor_id: Option<&str>,
    ) -> Result<bool, DbError> {
        self.exec_changed(
            "UPDATE drawers SET anchor_kind = ?2, anchor_id = ?3, parent_anchor_id = ?4 \
             WHERE id = ?1 AND deleted_at IS NULL AND memory_kind = 'knowledge'",
            params![drawer_id, anchor_kind.as_str(), anchor_id, parent_anchor_id],
        )
    }

    pub fn backfill_manual_provenance_to_runtime(
        &self,
        all_manual: bool,
        dry_run: bool,
    ) -> Result<ProvenanceBackfillReport, DbError> {
        let filter_where = if all_manual {
            MANUAL_PROVENANCE_BASE_WHERE.to_string()
        } else {
            format!("{MANUAL_PROVENANCE_BASE_WHERE} AND {MANUAL_PROVENANCE_AGENT_SOURCE_WHERE}")
        };
        let run = |db: &Self| -> Result<ProvenanceBackfillReport, DbError> {
            let total_manual_human_evidence = db.query_scalar::<i64, _>(
                &format!("SELECT COUNT(*) FROM drawers WHERE {MANUAL_PROVENANCE_BASE_WHERE}"),
                [],
            )? as u64;
            let matched = db.query_scalar::<i64, _>(
                &format!("SELECT COUNT(*) FROM drawers WHERE {filter_where}"),
                [],
            )? as u64;
            let updated = if dry_run || matched == 0 {
                0
            } else {
                db.exec(
                    &format!("UPDATE drawers SET provenance = 'runtime' WHERE {filter_where}"),
                    [],
                )? as u64
            };
            Ok(ProvenanceBackfillReport {
                dry_run,
                all_manual,
                matched,
                updated,
                total_manual_human_evidence,
            })
        };
        if dry_run {
            run(self)
        } else {
            self.with_immediate_transaction(run)
        }
    }

    pub fn insert_knowledge_card(&self, c: &KnowledgeCard) -> Result<(), DbError> {
        self.execute_card_sql(INSERT_CARD_SQL, c)?;
        Ok(())
    }

    pub fn get_knowledge_card(&self, card_id: &str) -> Result<Option<KnowledgeCard>, DbError> {
        self.query_opt(
            &format!("SELECT {CARD_COLS} FROM knowledge_cards WHERE id = ?1"),
            [card_id],
            knowledge_card_from_row,
        )
    }

    fn query_by_card_filter<T>(
        &self,
        prefix: &str,
        order_by: &str,
        f: &KnowledgeCardFilter,
        map: impl FnMut(&Row<'_>) -> Result<T, DbError>,
    ) -> Result<Vec<T>, DbError> {
        self.query_all(
            &format!(
                "{prefix} (?1 IS NULL OR tier = ?1) AND (?2 IS NULL OR status = ?2) \
                 AND (?3 IS NULL OR domain = ?3) AND (?4 IS NULL OR field = ?4) \
                 AND (?5 IS NULL OR anchor_kind = ?5) AND (?6 IS NULL OR anchor_id = ?6) \
                 ORDER BY {order_by}"
            ),
            params![
                f.tier.as_ref().map(KnowledgeTier::as_str),
                f.status.as_ref().map(KnowledgeStatus::as_str),
                f.domain.as_ref().map(MemoryDomain::as_str),
                f.field.as_deref(),
                f.anchor_kind.as_ref().map(AnchorKind::as_str),
                f.anchor_id.as_deref(),
            ],
            map,
        )
    }

    pub fn list_knowledge_cards(
        &self,
        f: &KnowledgeCardFilter,
    ) -> Result<Vec<KnowledgeCard>, DbError> {
        self.query_by_card_filter(
            &format!("SELECT {CARD_COLS} FROM knowledge_cards WHERE"),
            "tier, status, id",
            f,
            knowledge_card_from_row,
        )
    }

    pub fn knowledge_card_count(&self) -> Result<i64, DbError> {
        self.query_scalar("SELECT COUNT(*) FROM knowledge_cards", [])
    }

    pub fn active_knowledge_card_count(&self) -> Result<i64, DbError> {
        self.query_scalar(
            "SELECT COUNT(*) FROM knowledge_cards WHERE status IN ('canonical', 'promoted')",
            [],
        )
    }

    pub fn insert_runtime_adoption_event(&self, e: &RuntimeAdoptionEvent) -> Result<(), DbError> {
        self.exec_ok(
            &format!(
                "INSERT INTO runtime_adoption_events ({ADOPTION_COLS}) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)"
            ),
            params![
                e.id,
                e.track.as_str(),
                e.signal.as_str(),
                e.feature,
                e.query,
                e.context_hash,
                e.card_id,
                e.evaluator_id,
                e.research_report_id,
                e.note,
                encode_opt_json(e.metadata.as_ref())?,
                e.created_at,
            ],
        )
    }

    pub fn list_runtime_adoption_events(
        &self,
        filter: &RuntimeAdoptionFilter,
        limit: usize,
    ) -> Result<Vec<RuntimeAdoptionEvent>, DbError> {
        let limit = i64::try_from(limit).map_err(|_| DbError::InvalidSourceType("limit".into()))?;
        self.query_all(
            &format!(
                "SELECT {ADOPTION_COLS} FROM runtime_adoption_events \
                 WHERE (?1 IS NULL OR track = ?1) AND (?2 IS NULL OR feature = ?2) \
                 ORDER BY created_at DESC, id DESC LIMIT ?3"
            ),
            params![
                filter.track.as_ref().map(RuntimeAdoptionTrack::as_str),
                filter.feature.as_deref(),
                limit
            ],
            runtime_adoption_event_from_row,
        )
    }

    pub fn list_knowledge_drawers_for_card_backfill(
        &self,
        f: &KnowledgeCardFilter,
    ) -> Result<Vec<Drawer>, DbError> {
        self.query_by_card_filter(
            &format!(
                "SELECT {DRAWER_COLS} FROM drawers WHERE deleted_at IS NULL AND memory_kind = 'knowledge' AND"
            ),
            "id",
            f,
            drawer_from_row,
        )
    }

    pub fn update_knowledge_card(&self, c: &KnowledgeCard) -> Result<bool, DbError> {
        Ok(self.execute_card_sql(UPDATE_CARD_SQL, c)? > 0)
    }

    pub fn insert_knowledge_evidence_link(
        &self,
        link: &KnowledgeEvidenceLink,
    ) -> Result<(), DbError> {
        let evidence = self.get_drawer(&link.evidence_drawer_id)?.ok_or_else(|| {
            DbError::InvalidDrawerMetadata(format!(
                "evidence drawer {} does not exist",
                link.evidence_drawer_id
            ))
        })?;
        if evidence.memory_kind != MemoryKind::Evidence {
            return Err(DbError::InvalidDrawerMetadata(format!(
                "evidence link target {} must be an evidence drawer",
                link.evidence_drawer_id
            )));
        }
        self.exec_ok(
            "INSERT INTO knowledge_evidence_links (id, card_id, evidence_drawer_id, role, note, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![link.id, link.card_id, link.evidence_drawer_id, link.role.as_str(), link.note, link.created_at],
        )
    }

    fn evidence_links_by(
        &self,
        col: &str,
        value: &str,
    ) -> Result<Vec<KnowledgeEvidenceLink>, DbError> {
        self.query_all(
            &format!(
                "SELECT id, card_id, evidence_drawer_id, role, note, created_at \
                 FROM knowledge_evidence_links WHERE {col} = ?1 ORDER BY created_at, id"
            ),
            [value],
            |r| {
                Ok(KnowledgeEvidenceLink {
                    id: r.get(0)?,
                    card_id: r.get(1)?,
                    evidence_drawer_id: r.get(2)?,
                    role: col_enum(r, 3, "knowledge_evidence_role")?,
                    note: r.get(4)?,
                    created_at: r.get(5)?,
                })
            },
        )
    }

    pub fn knowledge_evidence_links(
        &self,
        card_id: &str,
    ) -> Result<Vec<KnowledgeEvidenceLink>, DbError> {
        self.evidence_links_by("card_id", card_id)
    }

    pub fn knowledge_evidence_links_with_source(
        &self,
        card_id: &str,
    ) -> Result<Vec<(KnowledgeEvidenceLink, Option<String>)>, DbError> {
        self.query_all(
            "SELECT l.id, l.card_id, l.evidence_drawer_id, l.role, l.note, l.created_at, \
                    d.source_file \
             FROM knowledge_evidence_links l \
             LEFT JOIN drawers d ON d.id = l.evidence_drawer_id AND d.deleted_at IS NULL \
             WHERE l.card_id = ?1 \
             ORDER BY l.created_at, l.id",
            [card_id],
            |r| {
                Ok((
                    KnowledgeEvidenceLink {
                        id: r.get(0)?,
                        card_id: r.get(1)?,
                        evidence_drawer_id: r.get(2)?,
                        role: col_enum(r, 3, "knowledge_evidence_role")?,
                        note: r.get(4)?,
                        created_at: r.get(5)?,
                    },
                    r.get(6)?,
                ))
            },
        )
    }

    pub fn knowledge_evidence_links_for_drawer(
        &self,
        evidence_drawer_id: &str,
    ) -> Result<Vec<KnowledgeEvidenceLink>, DbError> {
        self.evidence_links_by("evidence_drawer_id", evidence_drawer_id)
    }

    pub fn append_knowledge_event(&self, e: &KnowledgeCardEvent) -> Result<(), DbError> {
        self.exec_ok(
            &format!(
                "INSERT INTO knowledge_events ({EVENT_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)"
            ),
            params![
                e.id,
                e.card_id,
                e.event_type.as_str(),
                e.from_status.as_ref().map(KnowledgeStatus::as_str),
                e.to_status.as_ref().map(KnowledgeStatus::as_str),
                e.reason,
                e.actor,
                encode_opt_json(e.metadata.as_ref())?,
                e.created_at,
            ],
        )
    }

    pub fn knowledge_events(&self, card_id: &str) -> Result<Vec<KnowledgeCardEvent>, DbError> {
        self.query_all(
            &format!("SELECT {EVENT_COLS} FROM knowledge_events WHERE card_id = ?1 ORDER BY created_at, id"),
            [card_id],
            knowledge_event_from_row,
        )
    }

    pub fn neighbor_chunks(
        &self,
        source_file: &str,
        wing: &str,
        room: Option<&str>,
        chunk_index: i64,
    ) -> Result<ChunkNeighbors, DbError> {
        let (prev_i, next_i) = (chunk_index - 1, chunk_index + 1);
        let rows = self.query_all(
            "SELECT id, content, chunk_index FROM drawers \
             WHERE deleted_at IS NULL AND source_file = ?1 AND wing = ?2 \
             AND ((?3 IS NULL AND room IS NULL) OR (?3 IS NOT NULL AND room = ?3)) \
             AND chunk_index IN (?4, ?5) ORDER BY chunk_index, id",
            params![source_file, wing, room, prev_i, next_i],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )?;
        let mut neighbors = ChunkNeighbors {
            prev: None,
            next: None,
        };
        for (drawer_id, content, row_idx) in rows {
            let Ok(chunk_index) = u32::try_from(row_idx) else {
                continue;
            };
            let slot = if row_idx == prev_i {
                &mut neighbors.prev
            } else {
                &mut neighbors.next
            };
            slot.get_or_insert(NeighborChunk {
                drawer_id,
                content,
                chunk_index,
            });
        }
        Ok(neighbors)
    }

    pub fn soft_delete_drawer(&self, drawer_id: &str) -> Result<bool, DbError> {
        self.exec_changed(
            "UPDATE drawers SET deleted_at = ?1 WHERE id = ?2 AND deleted_at IS NULL",
            params![current_timestamp(), drawer_id],
        )
    }

    pub fn purge_deleted(&self, before: Option<&str>) -> Result<u64, DbError> {
        let ids: Vec<String> = self.query_all(
            "SELECT id FROM drawers WHERE deleted_at IS NOT NULL AND (?1 IS NULL OR deleted_at < ?1)",
            [before],
            |r| Ok(r.get(0)?),
        )?;
        if ids.is_empty() {
            return Ok(0);
        }
        let vecs = self.table_exists("drawer_vectors")?;
        self.with_immediate_transaction(|db| {
            for id in &ids {
                db.delete_drawer_refs(id, vecs)?;
                db.exec("DELETE FROM drawers WHERE id = ?1", [id])?;
            }
            Ok(ids.len() as u64)
        })
    }

    pub fn deleted_drawer_count(&self) -> Result<i64, DbError> {
        self.query_scalar(
            "SELECT COUNT(*) FROM drawers WHERE deleted_at IS NOT NULL",
            [],
        )
    }

    pub fn insert_triple(&self, t: &Triple) -> Result<(), DbError> {
        self.exec_ok(
            &format!(
                "INSERT OR REPLACE INTO triples ({TRIPLE_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"
            ),
            params![
                t.id,
                t.subject,
                t.predicate,
                t.object,
                t.valid_from,
                t.valid_to,
                t.confidence,
                t.source_drawer
            ],
        )
    }

    pub fn query_triples(
        &self,
        subject: Option<&str>,
        predicate: Option<&str>,
        object: Option<&str>,
        active_only: bool,
    ) -> Result<Vec<Triple>, DbError> {
        let active = if active_only {
            "AND (valid_to IS NULL OR (valid_to != '' AND valid_to NOT GLOB '*[^0-9]*' \
             AND CAST(valid_to AS INTEGER) > CAST(strftime('%s', 'now') AS INTEGER)))"
        } else {
            ""
        };
        self.query_all(
            &format!(
                "SELECT {TRIPLE_COLS} FROM triples \
                 WHERE (?1 IS NULL OR subject = ?1) AND (?2 IS NULL OR predicate = ?2) \
                 AND (?3 IS NULL OR object = ?3) {active} ORDER BY confidence DESC, id"
            ),
            (subject, predicate, object),
            triple_from_row,
        )
    }

    pub fn invalidate_triple_at(&self, triple_id: &str, valid_to: &str) -> Result<bool, DbError> {
        let secs = parse_unix_timestamp_secs(valid_to.trim())
            .ok_or_else(|| DbError::InvalidTimestamp(valid_to.to_string()))?;
        self.exec_changed(
            "UPDATE triples SET valid_to = ?1 WHERE id = ?2 AND valid_to IS NULL",
            params![secs.to_string(), triple_id],
        )
    }

    pub fn invalidate_triple(&self, triple_id: &str) -> Result<bool, DbError> {
        self.invalidate_triple_at(triple_id, &current_timestamp())
    }

    pub fn triple_count(&self) -> Result<i64, DbError> {
        self.query_scalar("SELECT COUNT(*) FROM triples", [])
    }

    pub fn timeline_for_entity(&self, entity: &str) -> Result<Vec<Triple>, DbError> {
        self.query_all(
            &format!(
                "SELECT {TRIPLE_COLS} FROM triples WHERE subject = ?1 OR object = ?1 \
                 ORDER BY COALESCE(valid_from, '0') ASC, id ASC"
            ),
            [entity],
            triple_from_row,
        )
    }

    pub fn triple_stats(&self) -> Result<TripleStats, DbError> {
        let (total, active): (i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN valid_to IS NULL THEN 1 ELSE 0 END), 0) FROM triples",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let entities = self.query_scalar(
            "SELECT COUNT(DISTINCT e) FROM (SELECT subject AS e FROM triples UNION SELECT object AS e FROM triples)",
            [],
        )?;
        let top_predicates = self.query_all(
            "SELECT predicate, COUNT(*) as cnt FROM triples GROUP BY predicate ORDER BY cnt DESC LIMIT 5",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(TripleStats {
            total,
            active,
            expired: total - active,
            entities,
            top_predicates,
        })
    }

    pub fn find_tunnels(&self) -> Result<Vec<(String, Vec<String>)>, DbError> {
        self.query_all(
            "SELECT room, GROUP_CONCAT(DISTINCT wing) FROM drawers \
             WHERE deleted_at IS NULL AND room IS NOT NULL AND room != '' \
             GROUP BY room HAVING COUNT(DISTINCT wing) > 1 ORDER BY room",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, String>(1)?
                        .split(',')
                        .map(str::to_owned)
                        .collect(),
                ))
            },
        )
    }

    pub fn create_tunnel(
        &self,
        left: &TunnelEndpoint,
        right: &TunnelEndpoint,
        label: &str,
        created_by: Option<&str>,
    ) -> Result<ExplicitTunnel, DbError> {
        let (left, right) = (
            normalize_tunnel_endpoint(left)?,
            normalize_tunnel_endpoint(right)?,
        );
        let label = label.trim();
        if label.is_empty() {
            return Err(DbError::InvalidTunnel("label is required".into()));
        }
        if left == right {
            return Err(DbError::InvalidTunnel("self-link is not allowed".into()));
        }
        let id = build_tunnel_id(&left, &right);
        self.exec(
            &format!(
                "INSERT INTO tunnels ({TUNNEL_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,NULL) \
                 ON CONFLICT(id) DO UPDATE SET \
                 label = CASE WHEN tunnels.deleted_at IS NOT NULL THEN excluded.label ELSE tunnels.label END, \
                 created_at = CASE WHEN tunnels.deleted_at IS NOT NULL THEN excluded.created_at ELSE tunnels.created_at END, \
                 created_by = CASE WHEN tunnels.deleted_at IS NOT NULL THEN excluded.created_by ELSE tunnels.created_by END, \
                 deleted_at = NULL"
            ),
            params![id, left.wing, left.room, right.wing, right.room, label, current_timestamp(), trim_opt(created_by)],
        )?;
        self.query_opt(
            &format!("SELECT {TUNNEL_COLS} FROM tunnels WHERE id = ?1 AND deleted_at IS NULL"),
            [&id],
            explicit_tunnel_from_row,
        )?
        .ok_or_else(|| DbError::InvalidTunnel(format!("failed to create tunnel {id}")))
    }

    pub fn list_explicit_tunnels(
        &self,
        wing: Option<&str>,
    ) -> Result<Vec<ExplicitTunnel>, DbError> {
        self.query_all(
            &format!(
                "SELECT {TUNNEL_COLS} FROM tunnels WHERE deleted_at IS NULL \
                 AND (?1 IS NULL OR left_wing = ?1 OR right_wing = ?1) \
                 ORDER BY left_wing, left_room, right_wing, right_room, id"
            ),
            [trim_opt(wing)],
            explicit_tunnel_from_row,
        )
    }

    pub fn delete_explicit_tunnel(&self, tunnel_id: &str) -> Result<bool, DbError> {
        self.exec_changed(
            "UPDATE tunnels SET deleted_at = ?1 WHERE id = ?2 AND deleted_at IS NULL",
            params![current_timestamp(), tunnel_id],
        )
    }

    pub fn follow_explicit_tunnels(
        &self,
        from: &TunnelEndpoint,
        max_hops: u8,
    ) -> Result<Vec<TunnelFollowResult>, DbError> {
        if !(1..=2).contains(&max_hops) {
            return Err(DbError::InvalidTunnel("max_hops must be 1 or 2".into()));
        }
        let from = normalize_tunnel_endpoint(from)?;
        let tunnels = self.list_explicit_tunnels(None)?;
        let mut visited = BTreeSet::from([from.clone()]);
        let mut queue = VecDeque::from([(from, 0_u8)]);
        let mut results = Vec::new();
        while let Some((current, hop)) = queue.pop_front() {
            if hop >= max_hops {
                continue;
            }
            for t in &tunnels {
                let next = if t.left == current {
                    &t.right
                } else if t.right == current {
                    &t.left
                } else {
                    continue;
                };
                if visited.insert(next.clone()) {
                    results.push(TunnelFollowResult {
                        endpoint: next.clone(),
                        via_tunnel_id: t.id.clone(),
                        hop: hop + 1,
                    });
                    queue.push_back((next.clone(), hop + 1));
                }
            }
        }
        results.sort_by(|a, b| {
            (a.hop, &a.endpoint, &a.via_tunnel_id).cmp(&(b.hop, &b.endpoint, &b.via_tunnel_id))
        });
        Ok(results)
    }

    pub fn explicit_tunnel_hints(
        &self,
        wing: &str,
        room: Option<&str>,
    ) -> Result<Vec<String>, DbError> {
        let ep = TunnelEndpoint {
            wing: wing.to_string(),
            room: room.map(ToOwned::to_owned),
        };
        let hints: BTreeSet<_> = self
            .follow_explicit_tunnels(&ep, 1)?
            .into_iter()
            .map(|r| format_tunnel_endpoint(&r.endpoint))
            .collect();
        Ok(hints.into_iter().collect())
    }

    pub fn all_active_drawers(&self) -> Result<Vec<(String, String)>, DbError> {
        self.query_all(
            "SELECT id, content FROM drawers WHERE deleted_at IS NULL ORDER BY id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    pub fn database_size_bytes(&self) -> Result<u64, DbError> {
        fs::metadata(&self.path)
            .map(|m| m.len())
            .map_err(|source| DbError::Metadata {
                path: self.path.clone(),
                source,
            })
    }

    pub fn schema_version(&self) -> Result<u32, DbError> {
        read_user_version(&self.conn)
    }
}

fn validate_anchor(domain: &MemoryDomain, kind: &AnchorKind) -> Result<(), DbError> {
    anchor::validate_anchor_domain(domain, kind)
        .map_err(|msg| DbError::InvalidDrawerMetadata(msg.to_string()))
}

fn apply_migrations(conn: &Connection) -> Result<(), DbError> {
    let current = read_user_version(conn)?;
    if current > CURRENT_SCHEMA_VERSION {
        return Err(DbError::UnsupportedSchemaVersion {
            current,
            supported: CURRENT_SCHEMA_VERSION,
        });
    }
    for &(version, sql) in MIGRATIONS.iter().filter(|&&(v, _)| v > current) {
        apply_migration_atomic(conn, version, sql)?;
    }
    Ok(())
}

fn run_in_txn<T, E: From<DbError>>(
    conn: &Connection,
    f: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(DbError::from)?;
    let res = f().and_then(|v| {
        conn.execute_batch("COMMIT;").map_err(DbError::from)?;
        Ok(v)
    });
    if res.is_err() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
    res
}

fn apply_migration_atomic(conn: &Connection, version: u32, sql: &str) -> Result<(), DbError> {
    run_in_txn(conn, || {
        conn.execute_batch(sql)?;
        conn.execute_batch(&format!("PRAGMA user_version = {version};"))?;
        Ok(())
    })
}

fn read_user_version(conn: &Connection) -> Result<u32, DbError> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

fn normalize_tunnel_endpoint(ep: &TunnelEndpoint) -> Result<TunnelEndpoint, DbError> {
    let wing = ep.wing.trim();
    if wing.is_empty() {
        return Err(DbError::InvalidTunnel("endpoint wing is required".into()));
    }
    Ok(TunnelEndpoint {
        wing: wing.to_string(),
        room: trim_opt(ep.room.as_deref()).map(str::to_owned),
    })
}

fn triple_from_row(r: &Row<'_>) -> Result<Triple, DbError> {
    Ok(Triple {
        id: r.get(0)?,
        subject: r.get(1)?,
        predicate: r.get(2)?,
        object: r.get(3)?,
        valid_from: r.get(4)?,
        valid_to: r.get(5)?,
        confidence: r.get(6)?,
        source_drawer: r.get(7)?,
    })
}

fn explicit_tunnel_from_row(r: &Row<'_>) -> Result<ExplicitTunnel, DbError> {
    Ok(ExplicitTunnel {
        id: r.get(0)?,
        left: TunnelEndpoint {
            wing: r.get(1)?,
            room: r.get(2)?,
        },
        right: TunnelEndpoint {
            wing: r.get(3)?,
            room: r.get(4)?,
        },
        label: r.get(5)?,
        created_at: r.get(6)?,
        created_by: r.get(7)?,
        deleted_at: r.get(8)?,
    })
}

fn register_sqlite_vec() -> Result<(), DbError> {
    SQLITE_VEC_AUTO_EXTENSION
        .get_or_init(|| unsafe {
            let init: rusqlite::auto_extension::RawAutoExtension =
                std::mem::transmute::<*const (), rusqlite::auto_extension::RawAutoExtension>(
                    sqlite_vec::sqlite3_vec_init as *const (),
                );
            rusqlite::auto_extension::register_auto_extension(init).map_err(|e| e.to_string())
        })
        .as_ref()
        .map(|_| ())
        .map_err(|msg| DbError::RegisterVec(msg.clone()))
}

fn encode_json<T: Serialize + ?Sized>(value: &T) -> Result<String, DbError> {
    Ok(serde_json::to_string(value)?)
}

fn encode_opt_json<T: Serialize>(value: Option<&T>) -> Result<Option<String>, DbError> {
    value.map(encode_json).transpose()
}

fn parse_enum<T: FromStr>(kind: &'static str, value: &str) -> Result<T, DbError> {
    value.parse().map_err(|_| DbError::InvalidEnumValue {
        kind,
        value: value.to_string(),
    })
}

fn col_enum<T: FromStr>(r: &Row<'_>, idx: usize, kind: &'static str) -> Result<T, DbError> {
    parse_enum(kind, &r.get::<_, String>(idx)?)
}

fn col_opt_enum<T: FromStr>(
    r: &Row<'_>,
    idx: usize,
    kind: &'static str,
) -> Result<Option<T>, DbError> {
    r.get::<_, Option<String>>(idx)?
        .as_deref()
        .map(|s| parse_enum(kind, s))
        .transpose()
}

fn col_opt_json<T: DeserializeOwned>(r: &Row<'_>, idx: usize) -> Result<Option<T>, DbError> {
    r.get::<_, Option<String>>(idx)?
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(DbError::from)
}

fn col_strings(r: &Row<'_>, idx: usize) -> Result<Vec<String>, DbError> {
    Ok(col_opt_json(r, idx)?.unwrap_or_default())
}

fn knowledge_card_from_row(r: &Row<'_>) -> Result<KnowledgeCard, DbError> {
    let domain: MemoryDomain = col_enum(r, 5, "domain")?;
    let anchor_kind: AnchorKind = col_enum(r, 7, "anchor_kind")?;
    validate_anchor(&domain, &anchor_kind)?;
    Ok(KnowledgeCard {
        id: r.get(0)?,
        statement: r.get(1)?,
        content: r.get(2)?,
        tier: col_enum(r, 3, "tier")?,
        status: col_enum(r, 4, "status")?,
        domain,
        field: r.get(6)?,
        anchor_kind,
        anchor_id: r.get(8)?,
        parent_anchor_id: r.get(9)?,
        scope_constraints: r.get(10)?,
        trigger_hints: col_opt_json(r, 11)?,
        created_at: r.get(12)?,
        updated_at: r.get(13)?,
    })
}

fn knowledge_event_from_row(r: &Row<'_>) -> Result<KnowledgeCardEvent, DbError> {
    Ok(KnowledgeCardEvent {
        id: r.get(0)?,
        card_id: r.get(1)?,
        event_type: col_enum(r, 2, "knowledge_event_type")?,
        from_status: col_opt_enum(r, 3, "status")?,
        to_status: col_opt_enum(r, 4, "status")?,
        reason: r.get(5)?,
        actor: r.get(6)?,
        metadata: col_opt_json(r, 7)?,
        created_at: r.get(8)?,
    })
}

fn runtime_adoption_event_from_row(r: &Row<'_>) -> Result<RuntimeAdoptionEvent, DbError> {
    Ok(RuntimeAdoptionEvent {
        id: r.get(0)?,
        track: col_enum(r, 1, "runtime_adoption_track")?,
        signal: col_enum(r, 2, "runtime_adoption_signal")?,
        feature: r.get(3)?,
        query: r.get(4)?,
        context_hash: r.get(5)?,
        card_id: r.get(6)?,
        evaluator_id: r.get(7)?,
        research_report_id: r.get(8)?,
        note: r.get(9)?,
        metadata: col_opt_json(r, 10)?,
        created_at: r.get(11)?,
    })
}

fn drawer_from_row(r: &Row<'_>) -> Result<Drawer, DbError> {
    let source_raw: String = r.get(5)?;
    let source_type =
        SourceType::parse(&source_raw).ok_or_else(|| DbError::InvalidSourceType(source_raw))?;
    let (domain, anchor_kind): (MemoryDomain, AnchorKind) =
        (col_enum(r, 11, "domain")?, col_enum(r, 13, "anchor_kind")?);
    validate_anchor(&domain, &anchor_kind)?;
    Ok(Drawer {
        id: r.get(0)?,
        content: r.get(1)?,
        wing: r.get(2)?,
        room: r.get(3)?,
        source_file: r.get(4)?,
        source_type,
        added_at: r.get(6)?,
        chunk_index: r.get(7)?,
        normalize_version: r.get(8)?,
        importance: r.get(9)?,
        memory_kind: col_enum(r, 10, "memory_kind")?,
        domain,
        field: r.get(12)?,
        anchor_kind,
        anchor_id: r.get(14)?,
        parent_anchor_id: r.get(15)?,
        provenance: col_opt_enum(r, 16, "provenance")?,
        statement: r.get(17)?,
        tier: col_opt_enum(r, 18, "tier")?,
        status: col_opt_enum(r, 19, "status")?,
        supporting_refs: col_strings(r, 20)?,
        counterexample_refs: col_strings(r, 21)?,
        teaching_refs: col_strings(r, 22)?,
        verification_refs: col_strings(r, 23)?,
        scope_constraints: r.get(24)?,
        trigger_hints: col_opt_json(r, 25)?,
    })
}

const MIGRATIONS: &[(u32, &str)] = &[
    (
        1,
        "PRAGMA foreign_keys = ON;
        CREATE TABLE IF NOT EXISTS drawers (
            id TEXT PRIMARY KEY, content TEXT NOT NULL, wing TEXT NOT NULL, room TEXT,
            source_file TEXT, source_type TEXT NOT NULL CHECK(source_type IN ('project','conversation','manual')),
            added_at TEXT NOT NULL, chunk_index INTEGER
        );
        CREATE TABLE IF NOT EXISTS triples (
            id TEXT PRIMARY KEY, subject TEXT NOT NULL, predicate TEXT NOT NULL, object TEXT NOT NULL,
            valid_from TEXT, valid_to TEXT, confidence REAL DEFAULT 1.0, source_drawer TEXT REFERENCES drawers(id)
        );
        CREATE TABLE IF NOT EXISTS taxonomy (
            wing TEXT NOT NULL, room TEXT NOT NULL DEFAULT '', display_name TEXT, keywords TEXT,
            PRIMARY KEY (wing, room)
        );
        CREATE INDEX IF NOT EXISTS idx_drawers_wing ON drawers(wing);
        CREATE INDEX IF NOT EXISTS idx_drawers_wing_room ON drawers(wing, room);
        CREATE INDEX IF NOT EXISTS idx_triples_subject ON triples(subject);
        CREATE INDEX IF NOT EXISTS idx_triples_object ON triples(object);",
    ),
    (
        2,
        "ALTER TABLE drawers ADD COLUMN deleted_at TEXT;
        CREATE INDEX IF NOT EXISTS idx_drawers_deleted_at ON drawers(deleted_at);",
    ),
    (
        3,
        "CREATE VIRTUAL TABLE IF NOT EXISTS drawers_fts USING fts5(content, content='drawers', content_rowid='rowid');
        INSERT INTO drawers_fts(rowid, content) SELECT rowid, content FROM drawers WHERE deleted_at IS NULL;
        CREATE TRIGGER IF NOT EXISTS drawers_ai AFTER INSERT ON drawers BEGIN
            INSERT INTO drawers_fts(rowid, content) VALUES (new.rowid, new.content);
        END;
        CREATE TRIGGER IF NOT EXISTS drawers_au_softdelete AFTER UPDATE OF deleted_at ON drawers
            WHEN new.deleted_at IS NOT NULL AND old.deleted_at IS NULL BEGIN
            INSERT INTO drawers_fts(drawers_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
        END;",
    ),
    (4, "ALTER TABLE drawers ADD COLUMN importance INTEGER DEFAULT 0;"),
    (
        5,
        "ALTER TABLE drawers ADD COLUMN memory_kind TEXT NOT NULL CHECK(memory_kind IN ('evidence','knowledge')) DEFAULT 'evidence';
        ALTER TABLE drawers ADD COLUMN domain TEXT NOT NULL CHECK(domain IN ('project','agent','skill','global')) DEFAULT 'project';
        ALTER TABLE drawers ADD COLUMN field TEXT NOT NULL DEFAULT 'general';
        ALTER TABLE drawers ADD COLUMN anchor_kind TEXT NOT NULL CHECK(anchor_kind IN ('global','repo','worktree')) DEFAULT 'repo';
        ALTER TABLE drawers ADD COLUMN anchor_id TEXT NOT NULL DEFAULT 'repo://legacy';
        ALTER TABLE drawers ADD COLUMN parent_anchor_id TEXT;
        ALTER TABLE drawers ADD COLUMN provenance TEXT CHECK(provenance IN ('runtime','research','human'));
        ALTER TABLE drawers ADD COLUMN statement TEXT;
        ALTER TABLE drawers ADD COLUMN tier TEXT CHECK(tier IN ('qi','shu','dao_ren','dao_tian'));
        ALTER TABLE drawers ADD COLUMN status TEXT CHECK(status IN ('candidate','promoted','canonical','demoted','retired'));
        ALTER TABLE drawers ADD COLUMN supporting_refs TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE drawers ADD COLUMN counterexample_refs TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE drawers ADD COLUMN teaching_refs TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE drawers ADD COLUMN verification_refs TEXT NOT NULL DEFAULT '[]';
        ALTER TABLE drawers ADD COLUMN scope_constraints TEXT;
        ALTER TABLE drawers ADD COLUMN trigger_hints TEXT;
        UPDATE drawers SET memory_kind='evidence', domain='project', field='general', anchor_kind='repo',
            anchor_id='repo://legacy', parent_anchor_id=NULL,
            provenance=CASE source_type WHEN 'project' THEN 'research' WHEN 'conversation' THEN 'human' WHEN 'manual' THEN 'human' ELSE NULL END
        WHERE memory_kind='evidence' AND domain='project' AND field='general' AND anchor_kind='repo'
            AND anchor_id='repo://legacy' AND parent_anchor_id IS NULL AND provenance IS NULL;",
    ),
    (
        6,
        "CREATE TABLE IF NOT EXISTS tunnels (
            id TEXT PRIMARY KEY, left_wing TEXT NOT NULL, left_room TEXT, right_wing TEXT NOT NULL,
            right_room TEXT, label TEXT NOT NULL, created_at TEXT NOT NULL, created_by TEXT, deleted_at TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_tunnels_left ON tunnels(left_wing, left_room) WHERE deleted_at IS NULL;
        CREATE INDEX IF NOT EXISTS idx_tunnels_right ON tunnels(right_wing, right_room) WHERE deleted_at IS NULL;",
    ),
    (
        7,
        "ALTER TABLE drawers ADD COLUMN normalize_version INTEGER NOT NULL DEFAULT 1;
        CREATE INDEX IF NOT EXISTS idx_drawers_normalize_version ON drawers(normalize_version) WHERE deleted_at IS NULL;",
    ),
    (
        8,
        "CREATE TABLE IF NOT EXISTS knowledge_cards (
            id TEXT PRIMARY KEY, statement TEXT NOT NULL, content TEXT NOT NULL,
            tier TEXT NOT NULL CHECK(tier IN ('qi','shu','dao_ren','dao_tian')),
            status TEXT NOT NULL CHECK(status IN ('candidate','promoted','canonical','demoted','retired')),
            domain TEXT NOT NULL CHECK(domain IN ('project','agent','skill','global')),
            field TEXT NOT NULL DEFAULT 'general',
            anchor_kind TEXT NOT NULL CHECK(anchor_kind IN ('global','repo','worktree')),
            anchor_id TEXT NOT NULL, parent_anchor_id TEXT, scope_constraints TEXT, trigger_hints TEXT,
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS knowledge_evidence_links (
            id TEXT PRIMARY KEY, card_id TEXT NOT NULL, evidence_drawer_id TEXT NOT NULL,
            role TEXT NOT NULL CHECK(role IN ('supporting','verification','counterexample','teaching')),
            note TEXT, created_at TEXT NOT NULL,
            UNIQUE(card_id, evidence_drawer_id, role),
            FOREIGN KEY(card_id) REFERENCES knowledge_cards(id) ON DELETE RESTRICT,
            FOREIGN KEY(evidence_drawer_id) REFERENCES drawers(id) ON DELETE RESTRICT
        );
        CREATE TABLE IF NOT EXISTS knowledge_events (
            id TEXT PRIMARY KEY, card_id TEXT NOT NULL,
            event_type TEXT NOT NULL CHECK(event_type IN ('created','promoted','demoted','retired','linked','unlinked','updated','published_anchor')),
            from_status TEXT, to_status TEXT, reason TEXT NOT NULL, actor TEXT, metadata TEXT, created_at TEXT NOT NULL,
            FOREIGN KEY(card_id) REFERENCES knowledge_cards(id) ON DELETE RESTRICT
        );
        CREATE INDEX IF NOT EXISTS idx_knowledge_cards_tier_status ON knowledge_cards(tier, status);
        CREATE INDEX IF NOT EXISTS idx_knowledge_cards_domain_field ON knowledge_cards(domain, field);
        CREATE INDEX IF NOT EXISTS idx_knowledge_cards_anchor ON knowledge_cards(anchor_kind, anchor_id);
        CREATE INDEX IF NOT EXISTS idx_knowledge_evidence_links_card ON knowledge_evidence_links(card_id);
        CREATE INDEX IF NOT EXISTS idx_knowledge_evidence_links_evidence ON knowledge_evidence_links(evidence_drawer_id);
        CREATE INDEX IF NOT EXISTS idx_knowledge_events_card_created_at ON knowledge_events(card_id, created_at);
        CREATE TRIGGER IF NOT EXISTS knowledge_events_no_update BEFORE UPDATE ON knowledge_events BEGIN
            SELECT RAISE(ABORT, 'knowledge_events are append-only');
        END;
        CREATE TRIGGER IF NOT EXISTS knowledge_events_no_delete BEFORE DELETE ON knowledge_events BEGIN
            SELECT RAISE(ABORT, 'knowledge_events are append-only');
        END;",
    ),
    (
        9,
        "CREATE TABLE IF NOT EXISTS runtime_adoption_events (
            id TEXT PRIMARY KEY,
            track TEXT NOT NULL CHECK(track IN ('runtime_adoption','card_context','card_embedding','evaluator','research_adapter')),
            signal TEXT NOT NULL CHECK(signal IN ('used','accepted','rejected','miss','rollback','contradiction','neutral')),
            feature TEXT NOT NULL, query TEXT, context_hash TEXT, card_id TEXT, evaluator_id TEXT,
            research_report_id TEXT, note TEXT, metadata TEXT, created_at TEXT NOT NULL,
            FOREIGN KEY(card_id) REFERENCES knowledge_cards(id) ON DELETE SET NULL
        );
        CREATE INDEX IF NOT EXISTS idx_runtime_adoption_events_track_created_at ON runtime_adoption_events(track, created_at);
        CREATE INDEX IF NOT EXISTS idx_runtime_adoption_events_feature ON runtime_adoption_events(feature);
        CREATE INDEX IF NOT EXISTS idx_runtime_adoption_events_signal ON runtime_adoption_events(signal);",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_triple(
        id: &str,
        subject: &str,
        predicate: &str,
        object: &str,
        valid_from: &str,
        valid_to: Option<&str>,
    ) -> Triple {
        Triple {
            id: id.into(),
            subject: subject.into(),
            predicate: predicate.into(),
            object: object.into(),
            valid_from: Some(valid_from.into()),
            valid_to: valid_to.map(str::to_string),
            confidence: 1.0,
            source_drawer: None,
        }
    }

    #[test]
    fn test_atomic_migration_rolls_back_partial_schema_changes() {
        let conn = Connection::open_in_memory().expect("open in-memory");
        conn.execute_batch(
            "CREATE TABLE drawers (id TEXT PRIMARY KEY, content TEXT NOT NULL); PRAGMA user_version = 4;",
        )
        .expect("create base schema");
        let sql = "ALTER TABLE drawers ADD COLUMN memory_kind TEXT; ALTER TABLE missing_table ADD COLUMN nope TEXT;";
        let error = apply_migration_atomic(&conn, 5, sql).expect_err("migration should fail");
        assert!(matches!(error, DbError::Sqlite(_)), "unexpected: {error:?}");
        assert_eq!(read_user_version(&conn).expect("user_version"), 4);

        let mut stmt = conn
            .prepare("PRAGMA table_info(drawers)")
            .expect("table_info");
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get(1))
            .expect("query columns")
            .collect::<std::result::Result<_, _>>()
            .expect("collect columns");
        assert!(!cols.iter().any(|c| c == "memory_kind"));
    }

    #[test]
    fn test_invalidate_triple_at_sets_valid_to_once() {
        let db = Database::open(Path::new(":memory:")).expect("open in-memory db");
        db.insert_triple(&mk_triple(
            "triple_1",
            "Alice",
            "owns",
            "AuthService",
            "1600000000",
            None,
        ))
        .expect("insert t1");
        db.insert_triple(&mk_triple(
            "triple_2",
            "Bob",
            "owns",
            "BillingService",
            "1600000000",
            None,
        ))
        .expect("insert t2");

        let invalid = db
            .invalidate_triple_at("triple_1", "2026-01-01")
            .expect_err("non-unix valid_to must be rejected");
        assert!(matches!(invalid, DbError::InvalidTimestamp(_)));
        assert!(
            db.invalidate_triple_at("triple_1", "1700000000")
                .expect("invalidate t1")
        );
        assert!(
            !db.invalidate_triple_at("triple_1", "1700009999")
                .expect("already invalidated")
        );
        assert!(
            !db.invalidate_triple_at("missing_triple", "1700000000")
                .expect("missing")
        );

        let active = db.query_triples(None, None, None, true).expect("active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "triple_2");

        let timeline = db.timeline_for_entity("Alice").expect("alice timeline");
        assert_eq!(timeline.len(), 1);
        assert_eq!(timeline[0].valid_to.as_deref(), Some("1700000000"));

        assert!(db.invalidate_triple("triple_2").expect("invalidate t2"));
        assert!(!db.invalidate_triple("triple_2").expect("second invalidate"));
        let bob = db.timeline_for_entity("Bob").expect("bob timeline");
        assert_eq!(bob.len(), 1);
        let ts = bob[0].valid_to.as_deref().expect("valid_to set");
        assert!(parse_unix_timestamp_secs(ts).is_some(), "got {ts}");
    }

    #[test]
    fn test_query_triples_compares_valid_to_numerically() {
        let db = Database::open(Path::new(":memory:")).expect("open in-memory db");
        for (id, valid_to) in [
            ("t_nine_digit_past", Some("900000000")),
            ("t_single_digit_past", Some("9")),
            ("t_eleven_digit_future", Some("10000000000")),
            ("t_null_active", None),
        ] {
            db.insert_triple(&mk_triple(id, "Svc", "uses", id, "100", valid_to))
                .expect("insert triple");
        }
        let mut active_ids: Vec<String> = db
            .query_triples(Some("Svc"), None, None, true)
            .expect("query active triples")
            .into_iter()
            .map(|t| t.id)
            .collect();
        active_ids.sort();
        assert_eq!(active_ids, vec!["t_eleven_digit_future", "t_null_active"]);
    }

    #[test]
    fn test_backfill_manual_provenance_to_runtime_preserves_ids_vectors_fts_and_fks() {
        use mempal_agent_memory::types::{BootstrapEvidenceArgs, KnowledgeEvidenceRole};

        let db = Database::open(Path::new(":memory:")).expect("open in-memory db");
        let mk_ev = |id: &str, source_type: SourceType, source_file: Option<&str>| {
            Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
                id: id.into(),
                content: format!("content for {id}"),
                wing: "mempal".into(),
                room: Some("notes".into()),
                source_file: source_file.map(ToOwned::to_owned),
                source_type,
                added_at: "1710000000".into(),
                chunk_index: Some(0),
                importance: 1,
            })
        };

        let d_codex = mk_ev("d_codex", SourceType::Manual, Some("codex-session-1"));
        let d_hook = mk_ev("d_hook", SourceType::Manual, Some("Stop Hook"));
        let d_none = mk_ev("d_none", SourceType::Manual, None);
        let d_cowork = mk_ev(
            "d_cowork",
            SourceType::Manual,
            Some("cowork-capture://cap-1"),
        );
        let d_human_note = mk_ev("d_human_note", SourceType::Manual, Some("session-notes.md"));
        let d_conv = mk_ev("d_conv", SourceType::Conversation, Some("chat.json"));
        let d_proj = mk_ev("d_proj", SourceType::Project, Some("README.md"));
        let mut d_kn = mk_ev("d_kn", SourceType::Manual, Some("codex"));
        d_kn.memory_kind = MemoryKind::Knowledge;
        d_kn.provenance = None;
        d_kn.statement = Some("Always test.".into());
        d_kn.tier = Some(KnowledgeTier::Shu);
        d_kn.status = Some(KnowledgeStatus::Promoted);

        for d in [
            &d_codex,
            &d_hook,
            &d_none,
            &d_cowork,
            &d_human_note,
            &d_conv,
            &d_proj,
            &d_kn,
        ] {
            db.insert_drawer(d).expect("insert drawer");
            db.insert_vector(&d.id, &[0.25, 0.5, 0.75])
                .expect("insert vec");
        }
        db.insert_knowledge_card(&KnowledgeCard {
            id: "card_ref".into(),
            statement: "Card referencing codex evidence".into(),
            content: "Body".into(),
            tier: KnowledgeTier::Shu,
            status: KnowledgeStatus::Promoted,
            domain: MemoryDomain::Project,
            field: "general".into(),
            anchor_kind: AnchorKind::Repo,
            anchor_id: "repo://test".into(),
            parent_anchor_id: None,
            scope_constraints: None,
            trigger_hints: None,
            created_at: "1710000000".into(),
            updated_at: "1710000000".into(),
        })
        .expect("insert card");
        db.insert_knowledge_evidence_link(&KnowledgeEvidenceLink {
            id: "link_codex".into(),
            card_id: "card_ref".into(),
            evidence_drawer_id: "d_codex".into(),
            role: KnowledgeEvidenceRole::Supporting,
            note: None,
            created_at: "1710000000".into(),
        })
        .expect("insert fk link");

        let dry = db
            .backfill_manual_provenance_to_runtime(false, true)
            .expect("dry run");
        assert_eq!(
            dry,
            ProvenanceBackfillReport {
                dry_run: true,
                all_manual: false,
                matched: 4,
                updated: 0,
                total_manual_human_evidence: 5,
            }
        );
        assert_eq!(
            db.get_drawer("d_codex")
                .expect("get")
                .expect("some")
                .provenance,
            Some(Provenance::Human)
        );

        let exec = db
            .backfill_manual_provenance_to_runtime(false, false)
            .expect("execute default");
        assert_eq!(
            exec,
            ProvenanceBackfillReport {
                dry_run: false,
                all_manual: false,
                matched: 4,
                updated: 4,
                total_manual_human_evidence: 5,
            }
        );
        for id in ["d_codex", "d_hook", "d_none", "d_cowork"] {
            assert_eq!(
                db.get_drawer(id).expect("get").expect("some").provenance,
                Some(Provenance::Runtime),
                "{id} should be runtime"
            );
        }
        assert_eq!(
            db.get_drawer("d_human_note")
                .expect("get")
                .expect("some")
                .provenance,
            Some(Provenance::Human)
        );
        assert_eq!(
            db.get_drawer("d_conv")
                .expect("get")
                .expect("some")
                .provenance,
            Some(Provenance::Human)
        );
        assert_eq!(
            db.get_drawer("d_proj")
                .expect("get")
                .expect("some")
                .provenance,
            Some(Provenance::Research)
        );
        assert_eq!(
            db.get_drawer("d_kn")
                .expect("get")
                .expect("some")
                .provenance,
            None
        );

        let all_exec = db
            .backfill_manual_provenance_to_runtime(true, false)
            .expect("execute all_manual");
        assert_eq!(
            all_exec,
            ProvenanceBackfillReport {
                dry_run: false,
                all_manual: true,
                matched: 1,
                updated: 1,
                total_manual_human_evidence: 1,
            }
        );
        assert_eq!(
            db.get_drawer("d_human_note")
                .expect("get")
                .expect("some")
                .provenance,
            Some(Provenance::Runtime)
        );
        assert_eq!(
            db.get_drawer("d_conv")
                .expect("get")
                .expect("some")
                .provenance,
            Some(Provenance::Human)
        );

        let vec_count: i64 = db
            .query_scalar(
                "SELECT COUNT(*) FROM drawer_vectors WHERE id = 'd_codex'",
                [],
            )
            .expect("vec count");
        let fts_count: i64 = db
            .query_scalar(
                "SELECT COUNT(*) FROM drawers_fts WHERE drawers_fts MATCH 'd_codex'",
                [],
            )
            .expect("fts count");
        let links = db.knowledge_evidence_links("card_ref").expect("links");
        assert_eq!(vec_count, 1);
        assert_eq!(fts_count, 1);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].evidence_drawer_id, "d_codex");
    }
}
