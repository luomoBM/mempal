#![warn(clippy::all)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Serialize;
use thiserror::Error;

use crate::context::derive_anchor_chain;
use crate::core::{
    anchor,
    db::{Database, DbError},
    types::{
        KnowledgeCard, KnowledgeEvidenceRole, KnowledgeStatus, MemoryDomain, MemoryKind,
        RouteDecision,
    },
};
use crate::dto;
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

dto! {
    struct KnowledgeCardRetrievalRequest {
        query: String, domain: MemoryDomain, field: String, cwd: PathBuf,
        top_k: usize, evidence_top_k: usize,
    }
    #[derive(Serialize)]
    struct RetrievedKnowledgeCard {
        card: KnowledgeCard, evidence_citations: Vec<RetrievedEvidenceCitation>, score: f32,
    }
    #[derive(Serialize)]
    struct RetrievedEvidenceCitation {
        evidence_drawer_id: String, role: KnowledgeEvidenceRole, source_file: String, score: f32,
    }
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
    let mut by_card = BTreeMap::<String, RetrievedKnowledgeCard>::new();
    let route = RouteDecision {
        wing: None,
        room: None,
        confidence: 0.0,
        reason: "knowledge card linked-evidence retrieval".into(),
    };

    for anc in derive_anchor_chain(&req.cwd, &req.domain)? {
        let opts = SearchOptions {
            filters: SearchFilters {
                memory_kind: Some(MemoryKind::Evidence.as_str().into()),
                domain: Some(anc.domain.as_str().into()),
                field: Some(req.field.clone()),
                anchor_kind: Some(anc.anchor_kind.as_str().into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let hits = search_with_vector_options(
            db,
            &req.query,
            &qvec,
            route.clone(),
            opts,
            req.evidence_top_k.max(req.top_k),
        )
        .map_err(KnowledgeCardRetrievalError::SearchEvidence)?;

        for ev in hits.into_iter().filter(|e| e.anchor_id == anc.anchor_id) {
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
                ) || card.domain != anc.domain
                    || card.field != req.field
                    || card.anchor_kind != anc.anchor_kind
                    || card.anchor_id != anc.anchor_id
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
