#![warn(clippy::all)]

use std::collections::HashMap;

use mempal_search_core::{DEFAULT_RRF_K, build_fts_match_query, reciprocal_rank_fusion};
use rusqlite::ToSql;
use thiserror::Error;

use crate::core::{
    db::Database,
    slugs::{parse_anchor_kind, parse_domain, parse_memory_kind, parse_status, parse_tier},
    types::{RouteDecision, SearchResult},
    utils::source_file_or_synthetic,
};
use crate::embed::Embedder;
use crate::search::filter::build_filter_clause;

pub mod filter;
pub mod route;

pub type Result<T> = std::result::Result<T, SearchError>;

const DRAWER_SELECT_COLS: &str = "d.id, d.content, d.wing, d.room, d.source_file, \
    d.memory_kind, d.domain, d.field, d.statement, d.tier, d.status, \
    d.anchor_kind, d.anchor_id, d.parent_anchor_id, d.chunk_index";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchFilters {
    pub memory_kind: Option<String>,
    pub domain: Option<String>,
    pub field: Option<String>,
    pub tier: Option<String>,
    pub status: Option<String>,
    pub anchor_kind: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub filters: SearchFilters,
    pub with_neighbors: bool,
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
    if top_k == 0 {
        return Ok(Vec::new());
    }
    let vec_res =
        search_by_vector_with_filters(db, query_vector, route.clone(), &options.filters, top_k)?;
    let fts_res = search_fts_with_filters(db, query, &route, &options.filters, top_k)?;
    let mut results = if fts_res.is_empty() {
        vec_res
    } else {
        let to_hits = |v: Vec<SearchResult>| {
            v.into_iter()
                .map(|r| (r.drawer_id.clone(), r))
                .collect::<Vec<_>>()
        };
        reciprocal_rank_fusion(
            vec![to_hits(vec_res), to_hits(fts_res)],
            top_k,
            DEFAULT_RRF_K,
        )
        .into_iter()
        .map(|h| SearchResult {
            similarity: h.score as f32,
            ..h.item
        })
        .collect()
    };
    inject_tunnel_hints(db, &mut results);
    if options.with_neighbors && top_k <= 10 {
        for r in &mut results {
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
    Ok(results)
}

fn inject_tunnel_hints(db: &Database, results: &mut [SearchResult]) {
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
    for r in results.iter_mut() {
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
    search_by_vector_with_filters(db, query_vector, route, &SearchFilters::default(), top_k)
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

fn query_rows<F>(
    db: &Database,
    sql: &str,
    params: &[&dyn ToSql],
    map_row: F,
) -> Result<Vec<SearchResult>>
where
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<SearchResult>,
{
    db.conn()
        .prepare(sql)
        .map_err(err("failed to prepare search statement"))?
        .query_map(params, map_row)
        .map_err(err("failed to execute search query"))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(err("failed to collect search rows"))
}

fn search_by_vector_with_filters(
    db: &Database,
    query_vector: &[f32],
    route: RouteDecision,
    f: &SearchFilters,
    top_k: usize,
) -> Result<Vec<SearchResult>> {
    if top_k == 0 {
        return Ok(Vec::new());
    }
    let fp = filter_params(&route, f);
    let count_sql = format!(
        "SELECT COUNT(*) FROM drawers d {}",
        build_filter_clause("d", 1)
    );
    let cand: i64 = db
        .conn()
        .query_row(&count_sql, fp.as_slice(), |row| row.get(0))
        .map_err(err("failed to count candidate drawers"))?;
    if cand == 0 {
        return Ok(Vec::new());
    }
    let total: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM drawers WHERE deleted_at IS NULL",
            [],
            |row| row.get(0),
        )
        .map_err(err("failed to count total drawers"))?;
    let knn_k = total.min(4096);
    let qjson =
        serde_json::to_string(query_vector).map_err(err("failed to serialize query vector"))?;
    let top_k =
        i64::try_from(top_k).map_err(|_| SearchError::Message("top_k does not fit into i64"))?;
    let sql = format!(
        "WITH matches AS (SELECT id, distance FROM drawer_vectors WHERE embedding MATCH vec_f32(?1) AND k = ?2) \
         SELECT {DRAWER_SELECT_COLS}, matches.distance FROM matches JOIN drawers d ON d.id = matches.id {} \
         ORDER BY matches.distance ASC LIMIT ?11",
        build_filter_clause("d", 3)
    );
    let mut params: Vec<&dyn ToSql> = vec![&qjson, &knn_k];
    params.extend_from_slice(&fp);
    params.push(&top_k);
    query_rows(db, &sql, &params, |row| {
        map_row(row, &route, (1.0_f64 - row.get::<_, f64>(15)?) as f32)
    })
}

fn search_fts_with_filters(
    db: &Database,
    query: &str,
    route: &RouteDecision,
    f: &SearchFilters,
    limit: usize,
) -> Result<Vec<SearchResult>> {
    let Some(mq) = build_fts_match_query(query) else {
        return Ok(Vec::new());
    };
    let limit =
        i64::try_from(limit).map_err(|_| SearchError::Message("top_k does not fit into i64"))?;
    let sql = format!(
        "SELECT {DRAWER_SELECT_COLS}, fts.rank FROM drawers_fts fts JOIN drawers d ON d.rowid = fts.rowid {} \
         AND drawers_fts MATCH ?1 ORDER BY fts.rank LIMIT ?10",
        build_filter_clause("d", 2)
    );
    let mut params: Vec<&dyn ToSql> = vec![&mq];
    params.extend_from_slice(&filter_params(route, f));
    params.push(&limit);
    query_rows(db, &sql, &params, |row| map_row(row, route, 0.0))
}

fn parse_enum<T>(
    raw: String,
    parse: fn(&str) -> std::result::Result<T, String>,
) -> rusqlite::Result<T> {
    parse(&raw).map_err(|msg| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, msg)),
        )
    })
}

fn map_row(
    row: &rusqlite::Row<'_>,
    route: &RouteDecision,
    similarity: f32,
) -> rusqlite::Result<SearchResult> {
    fn opt_enum<T>(
        row: &rusqlite::Row<'_>,
        idx: usize,
        p: fn(&str) -> std::result::Result<T, String>,
    ) -> rusqlite::Result<Option<T>> {
        row.get::<_, Option<String>>(idx)?
            .map(|v| parse_enum(v, p))
            .transpose()
    }
    let drawer_id: String = row.get(0)?;
    let source_file = row.get::<_, Option<String>>(4)?;
    Ok(SearchResult {
        drawer_id: drawer_id.clone(),
        content: row.get(1)?,
        wing: row.get(2)?,
        room: row.get(3)?,
        source_file: source_file_or_synthetic(&drawer_id, source_file.as_deref()),
        memory_kind: parse_enum(row.get(5)?, parse_memory_kind)?,
        domain: parse_enum(row.get(6)?, parse_domain)?,
        field: row.get(7)?,
        statement: row.get(8)?,
        tier: opt_enum(row, 9, parse_tier)?,
        status: opt_enum(row, 10, parse_status)?,
        anchor_kind: parse_enum(row.get(11)?, parse_anchor_kind)?,
        anchor_id: row.get(12)?,
        parent_anchor_id: row.get(13)?,
        similarity,
        route: route.clone(),
        chunk_index: row.get(14)?,
        neighbors: None,
        tunnel_hints: vec![],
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
