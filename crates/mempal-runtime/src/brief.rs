#![warn(clippy::all)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::Serialize;
use thiserror::Error;

use crate::context::{
    ContextError, ContextEvidenceCitation, ContextPack, ContextRequest, assemble_context,
};
use crate::core::types::{AnchorKind, MemoryDomain};
use crate::embed::Embedder;

pub type Result<T> = std::result::Result<T, BriefError>;
pub type BriefEvidenceCitation = ContextEvidenceCitation;

#[derive(Debug, Error)]
pub enum BriefError {
    #[error("failed to assemble brief context")]
    Context(#[from] ContextError),
}

#[derive(Debug, Clone)]
pub struct BriefRequest {
    pub query: String,
    pub domain: MemoryDomain,
    pub field: String,
    pub cwd: PathBuf,
    pub max_items: usize,
    pub dao_tian_limit: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CognitiveBrief {
    pub query: String,
    pub domain: MemoryDomain,
    pub field: String,
    pub summary: BriefSummary,
    pub key_facts: Vec<BriefFact>,
    pub evidence: Vec<BriefEvidence>,
    pub cards: Vec<BriefCard>,
    pub entities: Vec<String>,
    pub unresolved_items: Vec<BriefUnresolvedItem>,
    pub uncertainty: Vec<BriefUncertainty>,
    pub next_actions: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefSummary {
    pub narrative: String,
    pub key_fact_count: usize,
    pub evidence_count: usize,
    pub card_count: usize,
    pub unresolved_count: usize,
    pub uncertainty_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefFact {
    pub text: String,
    pub section: String,
    pub citation: BriefCitation,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefEvidence {
    pub text: String,
    pub citation: BriefCitation,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefCard {
    pub card_id: String,
    pub text: String,
    pub citation: BriefCitation,
    pub evidence_citations: Vec<BriefEvidenceCitation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefUnresolvedItem {
    pub text: String,
    pub citation: BriefCitation,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefUncertainty {
    pub kind: String,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub citations: Vec<BriefCitation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefCitation {
    pub drawer_id: String,
    pub source_file: String,
    pub anchor_kind: AnchorKind,
    pub anchor_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
}

pub async fn assemble_brief<E: Embedder + ?Sized>(
    db: &crate::core::db::Database,
    embedder: &E,
    req: BriefRequest,
) -> Result<CognitiveBrief> {
    let ctx = assemble_context(
        db,
        embedder,
        ContextRequest {
            query: req.query,
            domain: req.domain,
            field: req.field,
            cwd: req.cwd,
            include_evidence: true,
            include_cards: true,
            max_items: req.max_items,
            dao_tian_limit: req.dao_tian_limit,
            include_distill_suggestions: false,
        },
    )
    .await?;
    Ok(brief_from_context(ctx))
}

fn has_any(text: &str, cues: &str) -> bool {
    cues.split('|').any(|n| text.contains(n))
}

pub fn brief_from_context(ctx: ContextPack) -> CognitiveBrief {
    let (mut key_facts, mut evidence, mut cards, mut unresolved_items, mut conflicts) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut entities = BTreeSet::new();

    for section in &ctx.sections {
        for i in &section.items {
            let cit = BriefCitation {
                drawer_id: i.drawer_id.clone(),
                source_file: i.source_file.clone(),
                anchor_kind: i.anchor_kind.clone(),
                anchor_id: i.anchor_id.clone(),
                card_id: i.card_id.clone(),
            };
            if let Some(cid) = i.card_id.as_deref() {
                cards.push(BriefCard {
                    card_id: cid.into(),
                    text: i.text.clone(),
                    citation: cit.clone(),
                    evidence_citations: i.evidence_citations.clone(),
                });
            } else if section.name == "evidence" {
                evidence.push(BriefEvidence {
                    text: i.text.clone(),
                    citation: cit.clone(),
                });
            } else {
                key_facts.push(BriefFact {
                    text: i.text.clone(),
                    section: section.name.clone(),
                    citation: cit.clone(),
                });
            }
            let lower = i.text.to_lowercase();
            if has_any(
                &lower,
                "todo|action item|follow up|unresolved|remain|blocked|next step",
            ) {
                unresolved_items.push(BriefUnresolvedItem {
                    text: i.text.clone(),
                    citation: cit.clone(),
                });
            }
            if has_any(&lower, "contradiction|rollback|stale|counterexample") {
                conflicts.push(cit);
            }
            for raw in i.text.split(|c: char| !c.is_alphanumeric() && c != '-') {
                let tok = raw.trim_matches('-');
                if tok.chars().count() >= 2
                    && tok.chars().next().is_some_and(char::is_uppercase)
                    && !matches!(
                        tok,
                        "The" | "This" | "That" | "No" | "Brief" | "Use" | "Review"
                    )
                {
                    entities.insert(tok.to_string());
                }
            }
        }
    }

    let (mut uncertainty, mut next_actions) = (Vec::new(), Vec::new());
    for (empty, kind, unc_msg, act_msg) in [
        (
            evidence.is_empty(),
            "no_evidence",
            "No cited evidence was found for this query.",
            "Ingest or add evidence before relying on this brief.",
        ),
        (
            key_facts.is_empty(),
            "no_key_facts",
            "No governed knowledge statement was found for this query.",
            "Distill candidate knowledge only after supporting evidence exists.",
        ),
        (
            cards.is_empty(),
            "no_cards",
            "No active knowledge card was found for this query.",
            "Create or retrieve a knowledge card if this topic recurs.",
        ),
    ] {
        if empty {
            uncertainty.push(BriefUncertainty {
                kind: kind.into(),
                message: unc_msg.into(),
                citations: vec![],
            });
            next_actions.push(act_msg.into());
        }
    }
    if !unresolved_items.is_empty() {
        uncertainty.push(BriefUncertainty {
            kind: "unresolved_items".into(),
            message: format!(
                "{} cited item(s) mention unresolved work or follow-up.",
                unresolved_items.len()
            ),
            citations: unresolved_items
                .iter()
                .map(|i| i.citation.clone())
                .collect(),
        });
        next_actions.push("Review and resolve the cited unresolved items.".into());
    }
    if !conflicts.is_empty() {
        uncertainty.push(BriefUncertainty {
            kind: "conflict_cue".into(),
            message: "Relevant cited text contains contradiction, rollback, stale, or counterexample language.".into(),
            citations: conflicts,
        });
    }
    if next_actions.is_empty() {
        next_actions.push("Review the cited evidence before acting on the brief.".into());
    }

    let (kf, ev, cd, un, uc) = (
        key_facts.len(),
        evidence.len(),
        cards.len(),
        unresolved_items.len(),
        uncertainty.len(),
    );
    let narrative = if kf + ev + cd == 0 {
        "No cited memory was found for this query; treat any answer as unsupported until evidence is ingested.".into()
    } else {
        format!(
            "Brief assembled from {kf} cited key facts, {ev} evidence items, and {cd} cards; {un} unresolved cues and {uc} uncertainty signals require review."
        )
    };
    CognitiveBrief {
        query: ctx.query,
        domain: ctx.domain,
        field: ctx.field,
        summary: BriefSummary {
            narrative,
            key_fact_count: kf,
            evidence_count: ev,
            card_count: cd,
            unresolved_count: un,
            uncertainty_count: uc,
        },
        key_facts,
        evidence,
        cards,
        entities: entities.into_iter().collect(),
        unresolved_items,
        uncertainty,
        next_actions,
    }
}
