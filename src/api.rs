#![warn(clippy::all)]

use std::{path::PathBuf, sync::Arc};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderValue, Method, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::core::{
    db::Database,
    types::{BootstrapEvidenceArgs, Drawer, SourceType, TaxonomyEntry},
    utils::{build_bootstrap_evidence_drawer_id, current_timestamp, source_file_or_synthetic},
};
use crate::embed::EmbedderFactory;
use crate::ingest::normalize::CURRENT_NORMALIZE_VERSION;
use crate::search::{resolve_route, search_with_vector};

pub const DEFAULT_REST_ADDR: &str = "127.0.0.1:3080";

const LOCAL_ORIGINS: &[&str] = &[
    "http://localhost",
    "https://localhost",
    "http://127.0.0.1",
    "https://127.0.0.1",
];

#[derive(Clone)]
pub struct ApiState {
    pub db_path: PathBuf,
    pub embedder_factory: Arc<dyn EmbedderFactory>,
}

impl ApiState {
    pub fn new(db_path: PathBuf, embedder_factory: Arc<dyn EmbedderFactory>) -> Self {
        Self {
            db_path,
            embedder_factory,
        }
    }
}

pub async fn serve(listener: tokio::net::TcpListener, state: ApiState) -> std::io::Result<()> {
    axum::serve(listener, router(state)).await
}

pub fn router(state: ApiState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin: &HeaderValue, _| {
            origin
                .to_str()
                .is_ok_and(|v| LOCAL_ORIGINS.iter().any(|p| v.starts_with(p)))
        }))
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([CONTENT_TYPE]);
    Router::new()
        .route("/api/search", get(search_handler))
        .route("/api/ingest", post(ingest_handler))
        .route("/api/taxonomy", get(taxonomy_handler))
        .route("/api/status", get(status_handler))
        .with_state(state)
        .layer(cors)
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    q: String,
    wing: Option<String>,
    room: Option<String>,
    top_k: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct IngestRequest {
    content: String,
    wing: String,
    room: Option<String>,
    source: Option<String>,
}

struct ApiError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(error: E) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": self.0.to_string() })),
        )
            .into_response()
    }
}

async fn embed_one(state: &ApiState, text: &str) -> Result<Vec<f32>, ApiError> {
    let emb = state.embedder_factory.build().await?;
    emb.embed(&[text])
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| ApiError(anyhow::anyhow!("embedder returned no vector")))
}

async fn search_handler(
    State(s): State<ApiState>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let vec = embed_one(&s, &q.q).await?;
    let db = Database::open(&s.db_path)?;
    let route = resolve_route(&db, &q.q, q.wing.as_deref(), q.room.as_deref())?;
    let hits = search_with_vector(&db, &q.q, &vec, route, q.top_k.unwrap_or(10))?;
    Ok(Json(
        hits.into_iter()
            .map(|r| {
                json!({
                    "drawer_id": r.drawer_id, "content": r.content, "wing": r.wing,
                    "room": r.room, "source_file": r.source_file,
                    "similarity": r.similarity, "route": r.route,
                })
            })
            .collect(),
    ))
}

async fn ingest_handler(
    State(s): State<ApiState>,
    Json(req): Json<IngestRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let vec = embed_one(&s, &req.content).await?;
    let db = Database::open(&s.db_path)?;
    let src_id = req
        .source
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let id = build_bootstrap_evidence_drawer_id(
        &req.wing,
        req.room.as_deref(),
        &req.content,
        &SourceType::Manual,
        src_id,
    );
    if !db.drawer_exists(&id)? {
        let base = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
            id: id.clone(),
            content: req.content,
            wing: req.wing,
            room: req.room,
            source_file: Some(source_file_or_synthetic(&id, req.source.as_deref())),
            source_type: SourceType::Manual,
            added_at: current_timestamp(),
            chunk_index: Some(0),
            importance: 0,
        });
        let drawer = Drawer {
            normalize_version: CURRENT_NORMALIZE_VERSION,
            ..base
        };
        if db.insert_drawer(&drawer)? {
            db.insert_vector(&id, &vec)?;
        }
    }
    Ok((StatusCode::CREATED, Json(json!({ "drawer_id": id }))))
}

async fn taxonomy_handler(State(s): State<ApiState>) -> Result<Json<Vec<TaxonomyEntry>>, ApiError> {
    Ok(Json(Database::open(&s.db_path)?.taxonomy_entries()?))
}

async fn status_handler(State(s): State<ApiState>) -> Result<Json<Value>, ApiError> {
    let db = Database::open(&s.db_path)?;
    let wings: Vec<Value> = db
        .scope_counts()?
        .into_iter()
        .map(|(w, r, n)| json!({ "wing": w, "room": r, "drawer_count": n }))
        .collect();
    Ok(Json(json!({
        "drawer_count": db.drawer_count()?,
        "taxonomy_count": db.taxonomy_count()?,
        "db_size_bytes": db.database_size_bytes()?,
        "wings": wings,
    })))
}
