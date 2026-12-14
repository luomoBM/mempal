#![warn(clippy::all)]

use std::collections::{HashMap, HashSet};

use mempal_search_core::{DEFAULT_RRF_K, build_fts_match_query, reciprocal_rank_fusion};
use rusqlite::ToSql;
use thiserror::Error;

use crate::core::{
    db::Database,
    types::{
        AnchorKind, KnowledgeStatus, KnowledgeTier, MemoryDomain, MemoryKind, Provenance,
        RouteDecision, SearchResult, SourceType, TriggerHints,
    },
    utils::source_file_or_synthetic,
};
use crate::dto;
use crate::embed::Embedder;
use crate::search::filter::build_filter_clause;

pub mod filter;
pub mod route;

pub type Result<T> = std::result::Result<T, SearchError>;

pub(crate) const DEFAULT_PER_SOURCE_CAP: usize = 2;

pub(crate) type SourceCapKey = (String, Option<String>, String);

const DRAWER_SELECT_COLS: &str = "d.id, d.content, d.wing, d.room, d.source_file, \
    d.memory_kind, d.domain, d.field, d.statement, d.tier, d.status, \
    d.anchor_kind, d.anchor_id, d.parent_anchor_id, d.chunk_index, d.provenance, \
    d.trigger_hints, d.source_type";

#[derive(Debug, Clone)]
pub(crate) struct ScoredSearchHit {
    pub(crate) result: SearchResult,
    pub(crate) source_type: SourceType,
    pub(crate) vec_distance: Option<f32>,
    pub(crate) fts_matched: bool,
    pub(crate) trigger_hints: Option<TriggerHints>,
}

pub(crate) fn source_cap_key(r: &SearchResult) -> SourceCapKey {
    (r.wing.clone(), r.room.clone(), r.source_file.clone())
}

/// Identify manual sources that actually span multiple chunks (`chunk_index > 0`).
/// Independent single-chunk manual entries (`chunk_index = 0`) often share an agent
/// label such as `"codex"` or `"claude-code"` and should not be collapsed together.
pub(crate) fn collect_multi_chunk_manual_sources(
    hits: &[ScoredSearchHit],
) -> HashSet<SourceCapKey> {
    hits.iter()
        .filter(|h| {
            h.source_type == SourceType::Manual && h.result.chunk_index.is_some_and(|idx| idx > 0)
        })
        .map(|h| source_cap_key(&h.result))
        .collect()
}

pub(crate) fn should_cap_source(
    hit: &ScoredSearchHit,
    key: &SourceCapKey,
    multi_chunk_manual: &HashSet<SourceCapKey>,
) -> bool {
    hit.source_type != SourceType::Manual || multi_chunk_manual.contains(key)
}

dto! {
    #[derive(Default, PartialEq, Eq)]
    struct SearchFilters {
        memory_kind: Option<String>, domain: Option<String>, field: Option<String>,
        tier: Option<String>, status: Option<String>, anchor_kind: Option<String>,
    }
    #[derive(Default, PartialEq, Eq)]
    struct SearchOptions { filters: SearchFilters, with_neighbors: bool }
}

#[derive(Debug, Error)]
pub enum SearchError {
    #[error("{context}")]
    Context {
        context: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("{0}")]
    Message(&'static str),
}

fn err<E: std::error::Error + Send + Sync + 'static>(
    context: &'static str,
) -> impl FnOnce(E) -> SearchError {
    move |source| SearchError::Context {
        context,
        source: Box::new(source),
    }
}

pub async fn search<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    query: &str,
    wing: Option<&str>,
    room: Option<&str>,
    top_k: usize,
) -> Result<Vec<SearchResult>> {
    search_with_options(
        db,
        embedder,
        query,
        wing,
        room,
        SearchOptions::default(),
        top_k,
    )
    .await
}

pub async fn search_with_options<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    query: &str,
    wing: Option<&str>,
    room: Option<&str>,
    options: SearchOptions,
    top_k: usize,
) -> Result<Vec<SearchResult>> {
    if top_k == 0 {
        return Ok(Vec::new());
    }
    let route = resolve_route(db, query, wing, room)?;
    let qvec = embedder
        .embed(&[query])
        .await
        .map_err(err("failed to embed search query"))?
        .into_iter()
        .next()
        .ok_or(SearchError::Message("embedder returned no query vector"))?;
    search_with_vector_options(db, query, &qvec, route, options, top_k)
}

pub fn search_with_vector(
    db: &Database,
    query: &str,
    query_vector: &[f32],
    route: RouteDecision,
    top_k: usize,
) -> Result<Vec<SearchResult>> {
    search_with_vector_options(
        db,
        query,
        query_vector,
        route,
        SearchOptions::default(),
        top_k,
    )
}

pub fn search_with_vector_options(
    db: &Database,
    query: &str,
    query_vector: &[f32],
    route: RouteDecision,
    options: SearchOptions,
    top_k: usize,
) -> Result<Vec<SearchResult>> {
    let apply_per_source_cap = !options.with_neighbors;
    Ok(search_with_vector_scored(
        db,
        query,
        query_vector,
        route,
        options,
        top_k,
        apply_per_source_cap,
    )?
    .into_iter()
    .map(|h| h.result)
    .collect())
}

pub(crate) fn search_with_vector_scored(
    db: &Database,
    query: &str,
    query_vector: &[f32],
    route: RouteDecision,
    options: SearchOptions,
    top_k: usize,
    apply_per_source_cap: bool,
) -> Result<Vec<ScoredSearchHit>> {
    if top_k == 0 {
        return Ok(Vec::new());
    }
    if count_candidates(db, &route, &options.filters)? == 0 {
        return Ok(Vec::new());
    }
    let fetch_k = if apply_per_source_cap {
        top_k.saturating_mul(3).min(64).max(top_k)
    } else {
        top_k
    };
    let vec_res = search_by_vector_with_filters_unchecked(
        db,
        query_vector,
        route.clone(),
        &options.filters,
        fetch_k,
    )?;
    let fts_res = search_fts_with_filters(db, query, &route, &options.filters, fetch_k)?;
    let mut hits = if fts_res.is_empty() {
        vec_res
    } else {
        let vec_distances: HashMap<String, f32> = vec_res
            .iter()
            .filter_map(|h| h.vec_distance.map(|d| (h.result.drawer_id.clone(), d)))
            .collect();
        let fts_ids: HashSet<String> = fts_res.iter().map(|h| h.result.drawer_id.clone()).collect();
        let to_hits = |v: Vec<ScoredSearchHit>| {
            v.into_iter()
                .map(|h| (h.result.drawer_id.clone(), h))
                .collect()
        };
        reciprocal_rank_fusion(
            vec![to_hits(vec_res), to_hits(fts_res)],
            fetch_k,
            DEFAULT_RRF_K,
        )
        .into_iter()
        .map(|h| {
            let mut item = h.item;
            let id = &item.result.drawer_id;
            item.vec_distance = vec_distances.get(id).copied();
            item.fts_matched = fts_ids.contains(id);
            item.result.similarity = h.score as f32;
            item
        })
        .collect()
    };
    if apply_per_source_cap {
        hits = cap_per_source(hits, DEFAULT_PER_SOURCE_CAP, top_k);
    } else {
        hits.truncate(top_k);
    }
    inject_tunnel_hints_scored(db, &mut hits);
    if options.with_neighbors && top_k <= 10 {
        for h in &mut hits {
            let r = &mut h.result;
            if let Some(idx) = r.chunk_index {
                let n = db
                    .neighbor_chunks(&r.source_file, &r.wing, r.room.as_deref(), idx)
                    .map_err(err("failed to load neighbor chunks"))?;
                if n.prev.is_some() || n.next.is_some() {
                    r.neighbors = Some(n);
                }
            }
        }
    }
    Ok(hits)
}

fn cap_per_source(
    hits: Vec<ScoredSearchHit>,
    per_source_cap: usize,
    limit: usize,
) -> Vec<ScoredSearchHit> {
    if per_source_cap == 0 {
        return Vec::new();
    }
    let multi_chunk_manual = collect_multi_chunk_manual_sources(&hits);
    let mut counts: HashMap<SourceCapKey, usize> = HashMap::new();
    let mut out = Vec::with_capacity(hits.len().min(limit));
    for h in hits {
        if out.len() >= limit {
            break;
        }
        let key = source_cap_key(&h.result);
        if should_cap_source(&h, &key, &multi_chunk_manual) {
            let count = counts.entry(key).or_insert(0);
            if *count >= per_source_cap {
                continue;
            }
            *count += 1;
        }
        out.push(h);
    }
    out
}

fn inject_tunnel_hints_scored(db: &Database, hits: &mut [ScoredSearchHit]) {
    let Ok(tunnels) = db.find_tunnels() else {
        return;
    };
    if tunnels.is_empty() {
        return;
    }
    let map: HashMap<&str, &[String]> = tunnels
        .iter()
        .map(|(r, ws)| (r.as_str(), ws.as_slice()))
        .collect();
    for h in hits.iter_mut() {
        let r = &mut h.result;
        if let Some(wings) = r.room.as_deref().and_then(|room| map.get(room)) {
            r.tunnel_hints = wings.iter().filter(|w| *w != &r.wing).cloned().collect();
        }
        if let Ok(explicit) = db.explicit_tunnel_hints(&r.wing, r.room.as_deref()) {
            r.tunnel_hints.extend(explicit);
        }
        r.tunnel_hints.sort();
        r.tunnel_hints.dedup();
    }
}

pub fn search_by_vector(
    db: &Database,
    query_vector: &[f32],
    route: RouteDecision,
    top_k: usize,
) -> Result<Vec<SearchResult>> {
    if top_k == 0 {
        return Ok(Vec::new());
    }
    let filters = SearchFilters::default();
    if count_candidates(db, &route, &filters)? == 0 {
        return Ok(Vec::new());
    }
    Ok(
        search_by_vector_with_filters_unchecked(db, query_vector, route, &filters, top_k)?
            .into_iter()
            .map(|h| h.result)
            .collect(),
    )
}

fn count_candidates(db: &Database, route: &RouteDecision, f: &SearchFilters) -> Result<i64> {
    let count_sql = format!(
        "SELECT COUNT(*) FROM drawers d {}",
        build_filter_clause("d", 1)
    );
    db.conn()
        .query_row(&count_sql, filter_params(route, f).as_slice(), |r| r.get(0))
        .map_err(err("failed to count candidate drawers"))
}

fn filter_params<'a>(r: &'a RouteDecision, f: &'a SearchFilters) -> [&'a dyn ToSql; 8] {
    [
        &r.wing,
        &r.room,
        &f.memory_kind,
        &f.domain,
        &f.field,
        &f.tier,
        &f.status,
        &f.anchor_kind,
    ]
}

fn query_filtered(
    db: &Database,
    sql: &str,
    prefix: &[&dyn ToSql],
    route: &RouteDecision,
    f: &SearchFilters,
    limit: usize,
    map_row: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<ScoredSearchHit>,
) -> Result<Vec<ScoredSearchHit>> {
    let limit =
        i64::try_from(limit).map_err(|_| SearchError::Message("top_k does not fit into i64"))?;
    let mut params: Vec<&dyn ToSql> = prefix.to_vec();
    params.extend_from_slice(&filter_params(route, f));
    params.push(&limit);
    db.conn()
        .prepare(sql)
        .map_err(err("failed to prepare search statement"))?
        .query_map(params.as_slice(), map_row)
        .map_err(err("failed to execute search query"))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(err("failed to collect search rows"))
}

fn search_by_vector_with_filters_unchecked(
    db: &Database,
    query_vector: &[f32],
    route: RouteDecision,
    f: &SearchFilters,
    top_k: usize,
) -> Result<Vec<ScoredSearchHit>> {
    if top_k == 0 {
        return Ok(Vec::new());
    }
    let total: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM drawers WHERE deleted_at IS NULL",
            [],
            |r| r.get(0),
        )
        .map_err(err("failed to count total drawers"))?;
    let knn_k = total.min(4096);
    let qjson =
        serde_json::to_string(query_vector).map_err(err("failed to serialize query vector"))?;
    let sql = format!(
        "WITH matches AS (SELECT id, distance FROM drawer_vectors WHERE embedding MATCH vec_f32(?1) AND k = ?2) \
         SELECT {DRAWER_SELECT_COLS}, matches.distance FROM matches JOIN drawers d ON d.id = matches.id {} \
         ORDER BY matches.distance ASC LIMIT ?11",
        build_filter_clause("d", 3)
    );
    query_filtered(db, &sql, &[&qjson, &knn_k], &route, f, top_k, |row| {
        let distance = row.get::<_, f64>(18)? as f32;
        map_row(row, &route, 1.0 - distance, Some(distance), false)
    })
}

fn search_fts_with_filters(
    db: &Database,
    query: &str,
    route: &RouteDecision,
    f: &SearchFilters,
    limit: usize,
) -> Result<Vec<ScoredSearchHit>> {
    let Some(mq) = build_fts_match_query(query) else {
        return Ok(Vec::new());
    };
    let sql = format!(
        "SELECT {DRAWER_SELECT_COLS}, fts.rank FROM drawers_fts fts JOIN drawers d ON d.rowid = fts.rowid {} \
         AND drawers_fts MATCH ?1 ORDER BY fts.rank LIMIT ?10",
        build_filter_clause("d", 2)
    );
    query_filtered(db, &sql, &[&mq], route, f, limit, |row| {
        map_row(row, route, 0.0, None, true)
    })
}

fn parse_enum<T>(raw: String, parse: fn(&str) -> Option<T>) -> rusqlite::Result<T> {
    parse(raw.trim()).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("unsupported value: {raw}"),
            )),
        )
    })
}

fn parse_opt<T>(
    row: &rusqlite::Row<'_>,
    idx: usize,
    parse: fn(&str) -> Option<T>,
) -> rusqlite::Result<Option<T>> {
    row.get::<_, Option<String>>(idx)?
        .map(|v| parse_enum(v, parse))
        .transpose()
}

fn map_row(
    row: &rusqlite::Row<'_>,
    route: &RouteDecision,
    similarity: f32,
    vec_distance: Option<f32>,
    fts_matched: bool,
) -> rusqlite::Result<ScoredSearchHit> {
    let drawer_id: String = row.get(0)?;
    let source_file = row.get::<_, Option<String>>(4)?;
    let trigger_hints = row
        .get::<_, Option<String>>(16)?
        .filter(|s| !s.trim().is_empty())
        .map(|raw| {
            serde_json::from_str::<TriggerHints>(&raw).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    16,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })
        })
        .transpose()?;
    Ok(ScoredSearchHit {
        result: SearchResult {
            drawer_id: drawer_id.clone(),
            content: row.get(1)?,
            wing: row.get(2)?,
            room: row.get(3)?,
            source_file: source_file_or_synthetic(&drawer_id, source_file.as_deref()),
            memory_kind: parse_enum(row.get(5)?, MemoryKind::parse)?,
            domain: parse_enum(row.get(6)?, MemoryDomain::parse)?,
            field: row.get(7)?,
            statement: row.get(8)?,
            tier: parse_opt(row, 9, KnowledgeTier::parse)?,
            status: parse_opt(row, 10, KnowledgeStatus::parse)?,
            anchor_kind: parse_enum(row.get(11)?, AnchorKind::parse)?,
            anchor_id: row.get(12)?,
            parent_anchor_id: row.get(13)?,
            provenance: parse_opt(row, 15, Provenance::parse)?,
            similarity,
            route: route.clone(),
            chunk_index: row.get(14)?,
            neighbors: None,
            tunnel_hints: vec![],
        },
        source_type: parse_enum(row.get(17)?, SourceType::parse)?,
        vec_distance,
        fts_matched,
        trigger_hints,
    })
}

pub fn resolve_route(
    db: &Database,
    query: &str,
    wing: Option<&str>,
    room: Option<&str>,
) -> Result<RouteDecision> {
    if wing.is_some() || room.is_some() {
        let scope = match (wing, room) {
            (Some(w), Some(r)) => format!("{w}/{r}"),
            (Some(w), None) => w.into(),
            (None, Some(r)) => format!("room={r}"),
            (None, None) => "global".into(),
        };
        return Ok(RouteDecision {
            wing: wing.map(ToOwned::to_owned),
            room: room.map(ToOwned::to_owned),
            confidence: 1.0,
            reason: format!("explicit filters provided: {scope}"),
        });
    }
    let taxonomy = db
        .taxonomy_entries()
        .map_err(err("failed to load taxonomy entries"))?;
    let r = route::route_query(query, &taxonomy);
    Ok(if r.confidence >= 0.5 {
        r
    } else {
        RouteDecision {
            wing: None,
            room: None,
            ..r
        }
    })
}
