#![warn(clippy::all)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::Serialize;
use thiserror::Error;

use crate::context::{
    ContextError, ContextEvidenceCitation, ContextPack, ContextRequest, assemble_context,
};
use crate::core::types::{AnchorKind, MemoryDomain, Provenance};
use crate::dto;
use crate::embed::Embedder;

pub type Result<T> = std::result::Result<T, BriefError>;
pub type BriefEvidenceCitation = ContextEvidenceCitation;

pub const UNRESOLVED_CUES: &[&str] = &[
    "todo",
    "action item",
    "follow up",
    "unresolved",
    "remain",
    "blocked",
    "next step",
];
pub const NO_CARDS_NEXT_ACTION: &str = "Create or retrieve a knowledge card if this topic recurs.";
pub const DEFAULT_BRIEF_NEXT_ACTION: &str = "Review the cited evidence before acting on the brief.";

#[derive(Debug, Error)]
pub enum BriefError {
    #[error("failed to assemble brief context")]
    Context(#[from] ContextError),
}

dto! {
    struct BriefRequest {
        query: String, domain: MemoryDomain, field: String, cwd: PathBuf,
        max_items: usize, dao_tian_limit: usize,
    }
    #[derive(Serialize)]
    struct CognitiveBrief {
        query: String, domain: MemoryDomain, field: String, summary: BriefSummary,
        key_facts: Vec<BriefFact>, evidence: Vec<BriefEvidence>, cards: Vec<BriefCard>,
        entities: Vec<String>, unresolved_items: Vec<BriefUnresolvedItem>,
        uncertainty: Vec<BriefUncertainty>, next_actions: Vec<String>,
    }
    #[derive(Serialize)]
    struct BriefSummary {
        narrative: String, key_fact_count: usize, evidence_count: usize, card_count: usize,
        unresolved_count: usize, uncertainty_count: usize,
    }
    #[derive(Serialize)]
    struct BriefFact { text: String, section: String, citation: BriefCitation }
    #[derive(Serialize)]
    struct BriefEvidence { text: String, citation: BriefCitation }
    #[derive(Serialize)]
    struct BriefCard {
        card_id: String, text: String, citation: BriefCitation,
        evidence_citations: Vec<BriefEvidenceCitation>,
    }
    #[derive(Serialize)]
    struct BriefUnresolvedItem { text: String, citation: BriefCitation }
    #[derive(Serialize)]
    struct BriefUncertainty {
        kind: String, message: String,
        #[serde(skip_serializing_if = "Vec::is_empty", default)] citations: Vec<BriefCitation>,
    }
    #[derive(Serialize)]
    struct BriefCitation {
        drawer_id: String, source_file: String, anchor_kind: AnchorKind, anchor_id: String,
        #[serde(skip_serializing_if = "Option::is_none")] card_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] provenance: Option<Provenance>,
    }
}

pub async fn assemble_brief<E: Embedder + ?Sized>(
    db: &crate::core::db::Database,
    embedder: &E,
    req: BriefRequest,
) -> Result<CognitiveBrief> {
    let ctx_req = ContextRequest {
        query: req.query,
        domain: req.domain,
        field: req.field,
        cwd: req.cwd,
        include_evidence: true,
        include_cards: true,
        max_items: req.max_items,
        dao_tian_limit: req.dao_tian_limit,
        include_distill_suggestions: false,
    };
    Ok(brief_from_context(
        assemble_context(db, embedder, ctx_req).await?,
    ))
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
                provenance: i.provenance.clone(),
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
            if UNRESOLVED_CUES.iter().any(|cue| lower.contains(cue)) {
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
    let mut add_unc = |kind: &str, msg: String, citations| {
        uncertainty.push(BriefUncertainty {
            kind: kind.into(),
            message: msg,
            citations,
        });
    };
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
            NO_CARDS_NEXT_ACTION,
        ),
    ] {
        if empty {
            add_unc(kind, unc_msg.into(), vec![]);
            next_actions.push(act_msg.into());
        }
    }
    if !unresolved_items.is_empty() {
        let msg = format!(
            "{} cited item(s) mention unresolved work or follow-up.",
            unresolved_items.len()
        );
        let cits = unresolved_items
            .iter()
            .map(|i| i.citation.clone())
            .collect();
        add_unc("unresolved_items", msg, cits);
        next_actions.push("Review and resolve the cited unresolved items.".into());
    }
    if !conflicts.is_empty() {
        add_unc(
            "conflict_cue",
            "Relevant cited text contains contradiction, rollback, stale, or counterexample language.".into(),
            conflicts,
        );
    }
    if next_actions.is_empty() {
        next_actions.push(DEFAULT_BRIEF_NEXT_ACTION.into());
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
