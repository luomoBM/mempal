use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::core::{
    db::Database,
    types::{
        KnowledgeCard, KnowledgeCardEvent, KnowledgeEventType, KnowledgeEvidenceLink,
        KnowledgeEvidenceRole, KnowledgeStatus,
    },
    utils::{current_timestamp, hashed_id},
};
use crate::dto;
use crate::knowledge_gate::{
    GateEvidenceCounts, GateRequirements, evaluate_gate_core, parse_transition_status,
    resolve_target_status, validate_demote_reason_type, validate_evidence_refs,
    validate_tier_status,
};

dto! {
    #[derive(Serialize)]
    struct KnowledgeCardGateReport {
        card_id: String, tier: String, status: String, target_status: String,
        allowed: bool, reasons: Vec<String>,
        requirements: GateRequirements, evidence_counts: GateEvidenceCounts,
    }
    struct PromoteCardRequest {
        card_id: String, status: String, verification_refs: Vec<String>, reason: String,
        reviewer: Option<String>, allow_counterexamples: bool, enforce_gate: bool,
    }
    struct DemoteCardRequest {
        card_id: String, status: String, evidence_refs: Vec<String>,
        reason: String, reason_type: String,
    }
    #[derive(Serialize)]
    struct PromoteCardOutcome {
        card_id: String, old_status: String, new_status: String,
        verification_refs: Vec<String>, gate: Option<KnowledgeCardGateReport>,
    }
    #[derive(Serialize)]
    struct DemoteCardOutcome {
        card_id: String, old_status: String, new_status: String,
        counterexample_refs: Vec<String>,
    }
}

pub fn evaluate_card_gate_by_id(
    db: &Database,
    card_id: &str,
    target_status: Option<&str>,
    reviewer: Option<&str>,
    allow_counterexamples: bool,
) -> Result<KnowledgeCardGateReport> {
    let card = load_card(db, card_id)?;
    let target = resolve_target_status(target_status, &card.tier)?;
    let counts = counts_from_links(&load_links(db, card_id)?);
    evaluate_card_gate(&card, &target, reviewer, allow_counterexamples, counts)
}

pub fn promote_card(db: &Database, req: PromoteCardRequest) -> Result<PromoteCardOutcome> {
    let target = parse_transition_status(&req.status, true)?;
    let role = KnowledgeEvidenceRole::Verification;
    let (mut card, old, links, new_refs) =
        prepare_transition(db, &req.card_id, &target, &req.verification_refs, &role)?;
    let mut counts = counts_from_links(&links);
    counts.verification += new_refs.len();
    let gate = if req.enforce_gate {
        let g = evaluate_card_gate(
            &card,
            &target,
            req.reviewer.as_deref(),
            req.allow_counterexamples,
            counts,
        )?;
        if !g.allowed {
            bail!("promotion gate failed: {}", g.reasons.join("; "));
        }
        Some(g)
    } else {
        None
    };
    let meta = serde_json::json!({ "verification_refs": req.verification_refs, "gate_enforced": req.enforce_gate });
    let ev = (KnowledgeEventType::Promoted, req.reason, req.reviewer, meta);
    let verification_refs = apply_transition(db, &mut card, &old, &target, &new_refs, role, ev)?;
    Ok(PromoteCardOutcome {
        card_id: req.card_id,
        old_status: old.as_str().into(),
        new_status: target.as_str().into(),
        verification_refs,
        gate,
    })
}

pub fn demote_card(db: &Database, req: DemoteCardRequest) -> Result<DemoteCardOutcome> {
    let target = parse_transition_status(&req.status, false)?;
    validate_demote_reason_type(&req.reason_type)?;
    let role = KnowledgeEvidenceRole::Counterexample;
    let (mut card, old, _, new_refs) =
        prepare_transition(db, &req.card_id, &target, &req.evidence_refs, &role)?;
    let etype = if target == KnowledgeStatus::Retired {
        KnowledgeEventType::Retired
    } else {
        KnowledgeEventType::Demoted
    };
    let meta =
        serde_json::json!({ "evidence_refs": req.evidence_refs, "reason_type": req.reason_type });
    let ev = (etype, req.reason, None, meta);
    let counterexample_refs = apply_transition(db, &mut card, &old, &target, &new_refs, role, ev)?;
    Ok(DemoteCardOutcome {
        card_id: req.card_id,
        old_status: old.as_str().into(),
        new_status: target.as_str().into(),
        counterexample_refs,
    })
}

fn prepare_transition(
    db: &Database,
    card_id: &str,
    target: &KnowledgeStatus,
    refs: &[String],
    role: &KnowledgeEvidenceRole,
) -> Result<(
    KnowledgeCard,
    KnowledgeStatus,
    Vec<KnowledgeEvidenceLink>,
    Vec<String>,
)> {
    validate_evidence_refs(
        db,
        refs,
        "evidence refs",
        Some("at least one evidence ref is required"),
        "evidence drawer",
    )?;
    let card = load_card(db, card_id)?;
    validate_tier_status(&card.tier, target)?;
    let old = card.status.clone();
    let links = load_links(db, card_id)?;
    let new_refs = refs
        .iter()
        .filter(|id| {
            !links
                .iter()
                .any(|l| l.role == *role && l.evidence_drawer_id == **id)
        })
        .cloned()
        .collect();
    Ok((card, old, links, new_refs))
}

fn apply_transition(
    db: &Database,
    card: &mut KnowledgeCard,
    old_status: &KnowledgeStatus,
    target: &KnowledgeStatus,
    new_refs: &[String],
    role: KnowledgeEvidenceRole,
    (event_type, reason, actor, metadata): (
        KnowledgeEventType,
        String,
        Option<String>,
        serde_json::Value,
    ),
) -> Result<Vec<String>> {
    card.status = target.clone();
    card.updated_at = current_timestamp();
    let role_s = role.as_str();
    db.with_immediate_transaction(|db| {
        for eid in new_refs {
            let link = KnowledgeEvidenceLink {
                id: hashed_id(
                    "link",
                    16,
                    &["knowledge-card-lifecycle-link-v1", &card.id, eid, role_s],
                ),
                card_id: card.id.clone(),
                evidence_drawer_id: eid.clone(),
                role: role.clone(),
                note: Some(format!("linked during card lifecycle: {reason}")),
                created_at: current_timestamp(),
            };
            db.insert_knowledge_evidence_link(&link)
                .context("failed to insert knowledge card evidence link")?;
        }
        db.update_knowledge_card(card)
            .context("failed to update knowledge card")?;
        let event = KnowledgeCardEvent {
            id: hashed_id(
                "event",
                16,
                &[
                    "knowledge-card-lifecycle-event-v1",
                    &card.id,
                    event_type.as_str(),
                    &reason,
                ],
            ),
            card_id: card.id.clone(),
            event_type,
            from_status: Some(old_status.clone()),
            to_status: Some(target.clone()),
            reason,
            actor,
            metadata: Some(metadata),
            created_at: current_timestamp(),
        };
        db.append_knowledge_event(&event)
            .context("failed to append knowledge card event")
    })?;
    Ok(load_links(db, &card.id)?
        .into_iter()
        .filter(|l| l.role == role)
        .map(|l| l.evidence_drawer_id)
        .collect())
}

fn load_card(db: &Database, card_id: &str) -> Result<KnowledgeCard> {
    db.get_knowledge_card(card_id)
        .context("failed to look up knowledge card")?
        .with_context(|| format!("knowledge card not found: {card_id}"))
}

fn load_links(db: &Database, card_id: &str) -> Result<Vec<KnowledgeEvidenceLink>> {
    db.knowledge_evidence_links(card_id)
        .context("failed to list knowledge card evidence links")
}

fn evaluate_card_gate(
    card: &KnowledgeCard,
    target: &KnowledgeStatus,
    reviewer: Option<&str>,
    allow_counterexamples: bool,
    evidence_counts: GateEvidenceCounts,
) -> Result<KnowledgeCardGateReport> {
    let (requirements, reasons) = evaluate_gate_core(
        &card.tier,
        target,
        &evidence_counts,
        reviewer,
        allow_counterexamples,
    )?;
    Ok(KnowledgeCardGateReport {
        card_id: card.id.clone(),
        tier: card.tier.as_str().into(),
        status: card.status.as_str().into(),
        target_status: target.as_str().into(),
        allowed: reasons.is_empty(),
        reasons,
        requirements,
        evidence_counts,
    })
}

fn counts_from_links(links: &[KnowledgeEvidenceLink]) -> GateEvidenceCounts {
    let mut c = GateEvidenceCounts::default();
    for l in links {
        match l.role {
            KnowledgeEvidenceRole::Supporting => c.supporting += 1,
            KnowledgeEvidenceRole::Counterexample => c.counterexample += 1,
            KnowledgeEvidenceRole::Teaching => c.teaching += 1,
            KnowledgeEvidenceRole::Verification => c.verification += 1,
        }
    }
    c
}
