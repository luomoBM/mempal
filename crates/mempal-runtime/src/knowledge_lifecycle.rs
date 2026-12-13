use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::core::{
    db::Database,
    slugs::{parse_status, status_slug},
    types::{Drawer, KnowledgeStatus},
};
use crate::knowledge_gate::{
    GateReport, append_audit_entry, evaluate_gate, load_knowledge_drawer,
    validate_demote_reason_type, validate_evidence_refs, validate_tier_status,
};

#[derive(Debug, Clone)]
pub struct PromoteRequest {
    pub drawer_id: String,
    pub status: String,
    pub verification_refs: Vec<String>,
    pub reason: String,
    pub reviewer: Option<String>,
    pub allow_counterexamples: bool,
    pub enforce_gate: bool,
}

#[derive(Debug, Clone)]
pub struct DemoteRequest {
    pub drawer_id: String,
    pub status: String,
    pub evidence_refs: Vec<String>,
    pub reason: String,
    pub reason_type: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromoteOutcome {
    pub drawer_id: String,
    pub old_status: String,
    pub new_status: String,
    pub verification_refs: Vec<String>,
    pub gate: Option<GateReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DemoteOutcome {
    pub drawer_id: String,
    pub old_status: String,
    pub new_status: String,
    pub counterexample_refs: Vec<String>,
}

fn prepare_drawer(
    db: &Database,
    id: &str,
    target: &KnowledgeStatus,
    refs: &[String],
) -> Result<(Drawer, KnowledgeStatus)> {
    let drawer = load_knowledge_drawer(db, id, "knowledge lifecycle", true)?;
    validate_tier_status(
        drawer.tier.as_ref().expect("knowledge drawer has tier"),
        target,
    )?;
    validate_evidence_refs(
        db,
        refs,
        "lifecycle refs",
        Some("at least one lifecycle evidence ref is required"),
        "ref drawer",
    )?;
    let old = drawer.status.clone().expect("knowledge drawer has status");
    Ok((drawer, old))
}

fn commit_lifecycle(
    db: &Database,
    drawer: &Drawer,
    target: &KnowledgeStatus,
    cmd: &str,
    audit: &serde_json::Value,
) -> Result<()> {
    db.update_knowledge_lifecycle(
        &drawer.id,
        target,
        &drawer.verification_refs,
        &drawer.counterexample_refs,
    )
    .context("failed to update knowledge lifecycle")?;
    append_audit_entry(db, "timestamp", cmd, audit).context("failed to append audit log")
}

pub fn promote_knowledge(db: &Database, req: PromoteRequest) -> Result<PromoteOutcome> {
    let target = parse_status(&req.status).map_err(|e| anyhow!(e))?;
    if !matches!(
        target,
        KnowledgeStatus::Promoted | KnowledgeStatus::Canonical
    ) {
        bail!("promote status must be promoted or canonical");
    }
    let (mut drawer, old) = prepare_drawer(db, &req.drawer_id, &target, &req.verification_refs)?;
    append_unique_refs(&mut drawer.verification_refs, &req.verification_refs);
    let gate = req
        .enforce_gate
        .then(|| {
            let g = evaluate_gate(
                db,
                &drawer,
                &target,
                req.reviewer.as_deref(),
                req.allow_counterexamples,
            )?;
            if !g.allowed {
                bail!("promotion gate failed: {}", g.reasons.join("; "));
            }
            Ok(g)
        })
        .transpose()?;
    let (old_s, new_s) = (status_slug(&old), status_slug(&target));
    let audit = serde_json::json!({
        "drawer_id": req.drawer_id, "old_status": old_s, "new_status": new_s,
        "verification_refs": req.verification_refs, "reason": req.reason, "reviewer": req.reviewer,
    });
    commit_lifecycle(db, &drawer, &target, "knowledge_promote", &audit)?;
    Ok(PromoteOutcome {
        drawer_id: drawer.id,
        old_status: old_s.into(),
        new_status: new_s.into(),
        verification_refs: drawer.verification_refs,
        gate,
    })
}

pub fn demote_knowledge(db: &Database, req: DemoteRequest) -> Result<DemoteOutcome> {
    let target = parse_status(&req.status).map_err(|e| anyhow!(e))?;
    if !matches!(target, KnowledgeStatus::Demoted | KnowledgeStatus::Retired) {
        bail!("demote status must be demoted or retired");
    }
    validate_demote_reason_type(&req.reason_type)?;
    let (mut drawer, old) = prepare_drawer(db, &req.drawer_id, &target, &req.evidence_refs)?;
    append_unique_refs(&mut drawer.counterexample_refs, &req.evidence_refs);
    let (old_s, new_s) = (status_slug(&old), status_slug(&target));
    let audit = serde_json::json!({
        "drawer_id": req.drawer_id, "old_status": old_s, "new_status": new_s,
        "evidence_refs": req.evidence_refs, "reason": req.reason, "reason_type": req.reason_type,
    });
    commit_lifecycle(db, &drawer, &target, "knowledge_demote", &audit)?;
    Ok(DemoteOutcome {
        drawer_id: drawer.id,
        old_status: old_s.into(),
        new_status: new_s.into(),
        counterexample_refs: drawer.counterexample_refs,
    })
}

fn append_unique_refs(target: &mut Vec<String>, refs: &[String]) {
    for item in refs {
        if !target.contains(item) {
            target.push(item.clone());
        }
    }
}
