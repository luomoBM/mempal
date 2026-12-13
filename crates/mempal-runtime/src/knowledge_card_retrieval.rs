#![warn(clippy::all)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Serialize;
use thiserror::Error;

use crate::context::derive_anchor_chain;
use crate::core::{
    anchor,
    db::{Database, DbError},
    slugs::{anchor_kind_slug, domain_slug, memory_kind_slug},
    types::{
        KnowledgeCard, KnowledgeEvidenceRole, KnowledgeStatus, MemoryDomain, MemoryKind,
        RouteDecision,
    },
};
use crate::embed::{EmbedError, Embedder};
use crate::search::{SearchError, SearchFilters, SearchOptions, search_with_vector_options};

pub type Result<T> = std::result::Result<T, KnowledgeCardRetrievalError>;

#[derive(Debug, Error)]
pub enum KnowledgeCardRetrievalError {
    #[error("failed to derive retrieval anchors")]
    DeriveAnchor(#[from] anchor::AnchorError),
    #[error("failed to embed card retrieval query")]
    EmbedQuery(#[source] EmbedError),
    #[error("embedder returned no card retrieval query vector")]
    MissingQueryVector,
    #[error("failed to search linked evidence")]
    SearchEvidence(#[source] SearchError),
    #[error("failed to load card retrieval metadata")]
    LoadMetadata(#[source] DbError),
}

#[derive(Debug, Clone)]
pub struct KnowledgeCardRetrievalRequest {
    pub query: String,
    pub domain: MemoryDomain,
    pub field: String,
    pub cwd: PathBuf,
    pub top_k: usize,
    pub evidence_top_k: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RetrievedKnowledgeCard {
    pub card: KnowledgeCard,
    pub evidence_citations: Vec<RetrievedEvidenceCitation>,
    pub score: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct RetrievedEvidenceCitation {
    pub evidence_drawer_id: String,
    pub role: KnowledgeEvidenceRole,
    pub source_file: String,
    pub score: f32,
}

pub async fn retrieve_knowledge_cards<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    req: KnowledgeCardRetrievalRequest,
) -> Result<Vec<RetrievedKnowledgeCard>> {
    if req.top_k == 0 {
        return Ok(Vec::new());
    }
    let qvec = embedder
        .embed(&[req.query.as_str()])
        .await
        .map_err(KnowledgeCardRetrievalError::EmbedQuery)?
        .into_iter()
        .next()
        .ok_or(KnowledgeCardRetrievalError::MissingQueryVector)?;
    retrieve_knowledge_cards_with_vector(db, req, &qvec)
}

pub fn retrieve_knowledge_cards_with_vector(
    db: &Database,
    req: KnowledgeCardRetrievalRequest,
    query_vector: &[f32],
) -> Result<Vec<RetrievedKnowledgeCard>> {
    if req.top_k == 0 {
        return Ok(Vec::new());
    }
    let mut by_card = BTreeMap::<String, RetrievedKnowledgeCard>::new();
    let route = RouteDecision {
        wing: None,
        room: None,
        confidence: 0.0,
        reason: "knowledge card linked-evidence retrieval".into(),
    };

    for anchor in derive_anchor_chain(&req.cwd, &req.domain)? {
        let opts = SearchOptions {
            filters: SearchFilters {
                memory_kind: Some(memory_kind_slug(&MemoryKind::Evidence).into()),
                domain: Some(domain_slug(&anchor.domain).into()),
                field: Some(req.field.clone()),
                tier: None,
                status: None,
                anchor_kind: Some(anchor_kind_slug(&anchor.anchor_kind).into()),
            },
            with_neighbors: false,
        };
        let hits = search_with_vector_options(
            db,
            &req.query,
            query_vector,
            route.clone(),
            opts,
            req.evidence_top_k.max(req.top_k),
        )
        .map_err(KnowledgeCardRetrievalError::SearchEvidence)?;

        for ev in hits.into_iter().filter(|e| e.anchor_id == anchor.anchor_id) {
            for link in db
                .knowledge_evidence_links_for_drawer(&ev.drawer_id)
                .map_err(KnowledgeCardRetrievalError::LoadMetadata)?
            {
                let Some(card) = db
                    .get_knowledge_card(&link.card_id)
                    .map_err(KnowledgeCardRetrievalError::LoadMetadata)?
                else {
                    continue;
                };
                if !matches!(
                    card.status,
                    KnowledgeStatus::Canonical | KnowledgeStatus::Promoted
                ) || card.domain != anchor.domain
                    || card.field != req.field
                    || card.anchor_kind != anchor.anchor_kind
                    || card.anchor_id != anchor.anchor_id
                {
                    continue;
                }
                let cit = RetrievedEvidenceCitation {
                    evidence_drawer_id: link.evidence_drawer_id,
                    role: link.role,
                    source_file: ev.source_file.clone(),
                    score: ev.similarity,
                };
                by_card
                    .entry(card.id.clone())
                    .and_modify(|e| {
                        e.score = e.score.max(cit.score);
                        e.evidence_citations.push(cit.clone());
                    })
                    .or_insert_with(|| RetrievedKnowledgeCard {
                        card,
                        score: cit.score,
                        evidence_citations: vec![cit],
                    });
            }
        }
    }

    let mut out: Vec<_> = by_card.into_values().collect();
    out.sort_by(|l, r| {
        r.score
            .partial_cmp(&l.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| l.card.id.cmp(&r.card.id))
    });
    out.truncate(req.top_k);
    Ok(out)
}
