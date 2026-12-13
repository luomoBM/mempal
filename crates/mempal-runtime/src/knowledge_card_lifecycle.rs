use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::core::{
    db::Database,
    slugs::{event_type_slug, evidence_role_slug, parse_status, status_slug, tier_slug},
    types::{
        KnowledgeCard, KnowledgeCardEvent, KnowledgeEventType, KnowledgeEvidenceLink,
        KnowledgeEvidenceRole, KnowledgeStatus,
    },
    utils::{current_timestamp, hashed_id},
};
use crate::knowledge_gate::{
    GateEvidenceCounts, GateRequirements, default_target_status, evaluate_gate_reasons,
    gate_requirements, validate_demote_reason_type, validate_evidence_refs, validate_tier_status,
};

#[derive(Debug, Clone, Serialize)]
pub struct KnowledgeCardGateReport {
    pub card_id: String,
    pub tier: String,
    pub status: String,
    pub target_status: String,
    pub allowed: bool,
    pub reasons: Vec<String>,
    pub requirements: GateRequirements,
    pub evidence_counts: GateEvidenceCounts,
}

#[derive(Debug, Clone)]
pub struct PromoteCardRequest {
    pub card_id: String,
    pub status: String,
    pub verification_refs: Vec<String>,
    pub reason: String,
    pub reviewer: Option<String>,
    pub allow_counterexamples: bool,
    pub enforce_gate: bool,
}

#[derive(Debug, Clone)]
pub struct DemoteCardRequest {
    pub card_id: String,
    pub status: String,
    pub evidence_refs: Vec<String>,
    pub reason: String,
    pub reason_type: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromoteCardOutcome {
    pub card_id: String,
    pub old_status: String,
    pub new_status: String,
    pub verification_refs: Vec<String>,
    pub gate: Option<KnowledgeCardGateReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DemoteCardOutcome {
    pub card_id: String,
    pub old_status: String,
    pub new_status: String,
    pub counterexample_refs: Vec<String>,
}

struct Transition<'a> {
    old_status: &'a KnowledgeStatus,
    target: &'a KnowledgeStatus,
    event_type: KnowledgeEventType,
    reason: String,
    actor: Option<String>,
    new_refs: &'a [String],
    role: KnowledgeEvidenceRole,
    metadata: serde_json::Value,
}

pub fn evaluate_card_gate_by_id(
    db: &Database,
    card_id: &str,
    target_status: Option<&str>,
    reviewer: Option<&str>,
    allow_counterexamples: bool,
) -> Result<KnowledgeCardGateReport> {
    let card = load_card(db, card_id)?;
    let target = match target_status {
        Some(v) => parse_status(v).map_err(|e| anyhow!(e))?,
        None => default_target_status(&card.tier),
    };
    let links = db
        .knowledge_evidence_links(card_id)
        .context("failed to list knowledge card evidence links")?;
    evaluate_card_gate(
        &card,
        &target,
        reviewer,
        allow_counterexamples,
        counts_from_links(&links),
    )
}

pub fn promote_card(db: &Database, req: PromoteCardRequest) -> Result<PromoteCardOutcome> {
    let target = parse_status(&req.status).map_err(|e| anyhow!(e))?;
    if !matches!(
        target,
        KnowledgeStatus::Promoted | KnowledgeStatus::Canonical
    ) {
        bail!("promote status must be promoted or canonical");
    }
    let role = KnowledgeEvidenceRole::Verification;
    let (mut card, old_status, links, new_refs) =
        prepare_transition(db, &req.card_id, &target, &req.verification_refs, &role)?;
    let mut counts = counts_from_links(&links);
    counts.verification += new_refs.len();
    let gate = req
        .enforce_gate
        .then(|| {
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
            Ok(g)
        })
        .transpose()?;
    let meta = serde_json::json!({ "verification_refs": req.verification_refs, "gate_enforced": req.enforce_gate });
    let tr = Transition {
        old_status: &old_status,
        target: &target,
        event_type: KnowledgeEventType::Promoted,
        reason: req.reason,
        actor: req.reviewer,
        new_refs: &new_refs,
        role: role.clone(),
        metadata: meta,
    };
    let verification_refs = apply_transition(db, &mut card, tr)?;
    Ok(PromoteCardOutcome {
        card_id: req.card_id,
        old_status: status_slug(&old_status).into(),
        new_status: status_slug(&target).into(),
        verification_refs,
        gate,
    })
}

pub fn demote_card(db: &Database, req: DemoteCardRequest) -> Result<DemoteCardOutcome> {
    let target = parse_status(&req.status).map_err(|e| anyhow!(e))?;
    if !matches!(target, KnowledgeStatus::Demoted | KnowledgeStatus::Retired) {
        bail!("demote status must be demoted or retired");
    }
    validate_demote_reason_type(&req.reason_type)?;
    let role = KnowledgeEvidenceRole::Counterexample;
    let (mut card, old_status, _, new_refs) =
        prepare_transition(db, &req.card_id, &target, &req.evidence_refs, &role)?;
    let event_type = if matches!(target, KnowledgeStatus::Retired) {
        KnowledgeEventType::Retired
    } else {
        KnowledgeEventType::Demoted
    };
    let metadata =
        serde_json::json!({ "evidence_refs": req.evidence_refs, "reason_type": req.reason_type });
    let tr = Transition {
        old_status: &old_status,
        target: &target,
        event_type,
        reason: req.reason,
        actor: None,
        new_refs: &new_refs,
        role,
        metadata,
    };
    let counterexample_refs = apply_transition(db, &mut card, tr)?;
    Ok(DemoteCardOutcome {
        card_id: req.card_id,
        old_status: status_slug(&old_status).into(),
        new_status: status_slug(&target).into(),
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
    let old_status = card.status.clone();
    let links = db
        .knowledge_evidence_links(card_id)
        .context("failed to list knowledge card evidence links")?;
    let new_refs = refs
        .iter()
        .filter(|id| {
            !links
                .iter()
                .any(|l| l.role == *role && l.evidence_drawer_id == **id)
        })
        .cloned()
        .collect();
    Ok((card, old_status, links, new_refs))
}

fn apply_transition(
    db: &Database,
    card: &mut KnowledgeCard,
    tr: Transition<'_>,
) -> Result<Vec<String>> {
    card.status = tr.target.clone();
    card.updated_at = current_timestamp();
    let role_s = evidence_role_slug(&tr.role);
    db.with_immediate_transaction(|db| {
        for eid in tr.new_refs {
            let link = KnowledgeEvidenceLink {
                id: hashed_id(
                    "link",
                    16,
                    &["knowledge-card-lifecycle-link-v1", &card.id, eid, role_s],
                ),
                card_id: card.id.clone(),
                evidence_drawer_id: eid.clone(),
                role: tr.role.clone(),
                note: Some(format!("linked during card lifecycle: {}", tr.reason)),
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
                    event_type_slug(&tr.event_type),
                    &tr.reason,
                ],
            ),
            card_id: card.id.clone(),
            event_type: tr.event_type,
            from_status: Some(tr.old_status.clone()),
            to_status: Some(tr.target.clone()),
            reason: tr.reason,
            actor: tr.actor,
            metadata: Some(tr.metadata),
            created_at: current_timestamp(),
        };
        db.append_knowledge_event(&event)
            .context("failed to append knowledge card event")
    })?;
    Ok(db
        .knowledge_evidence_links(&card.id)
        .context("failed to list knowledge card evidence links")?
        .into_iter()
        .filter(|l| l.role == tr.role)
        .map(|l| l.evidence_drawer_id)
        .collect())
}

fn load_card(db: &Database, card_id: &str) -> Result<KnowledgeCard> {
    db.get_knowledge_card(card_id)
        .context("failed to look up knowledge card")?
        .with_context(|| format!("knowledge card not found: {card_id}"))
}

fn evaluate_card_gate(
    card: &KnowledgeCard,
    target: &KnowledgeStatus,
    reviewer: Option<&str>,
    allow_counterexamples: bool,
    evidence_counts: GateEvidenceCounts,
) -> Result<KnowledgeCardGateReport> {
    validate_tier_status(&card.tier, target)?;
    let requirements = gate_requirements(&card.tier, target);
    let reasons = evaluate_gate_reasons(
        &requirements,
        &evidence_counts,
        reviewer,
        allow_counterexamples,
    );
    Ok(KnowledgeCardGateReport {
        card_id: card.id.clone(),
        tier: tier_slug(&card.tier).into(),
        status: status_slug(&card.status).into(),
        target_status: status_slug(target).into(),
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
