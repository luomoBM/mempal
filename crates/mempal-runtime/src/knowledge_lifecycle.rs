use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::core::{
    db::Database,
    types::{Drawer, KnowledgeStatus},
    utils::append_audit_entry,
};
use crate::dto;
use crate::knowledge_gate::{
    GateReport, evaluate_gate, load_knowledge_drawer, parse_transition_status,
    validate_demote_reason_type, validate_evidence_refs, validate_tier_status,
};

dto! {
    struct PromoteRequest {
        drawer_id: String, status: String, verification_refs: Vec<String>, reason: String,
        reviewer: Option<String>, allow_counterexamples: bool, enforce_gate: bool,
    }
    struct DemoteRequest {
        drawer_id: String, status: String, evidence_refs: Vec<String>,
        reason: String, reason_type: String,
    }
    #[derive(Serialize)]
    struct PromoteOutcome {
        drawer_id: String, old_status: String, new_status: String,
        verification_refs: Vec<String>, gate: Option<GateReport>,
    }
    #[derive(Serialize)]
    struct DemoteOutcome {
        drawer_id: String, old_status: String, new_status: String,
        counterexample_refs: Vec<String>,
    }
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

fn extend_unique(dst: &mut Vec<String>, src: &[String]) {
    for item in src {
        if !dst.contains(item) {
            dst.push(item.clone());
        }
    }
}

pub fn promote_knowledge(db: &Database, req: PromoteRequest) -> Result<PromoteOutcome> {
    let target = parse_transition_status(&req.status, true)?;
    let (mut drawer, old) = prepare_drawer(db, &req.drawer_id, &target, &req.verification_refs)?;
    extend_unique(&mut drawer.verification_refs, &req.verification_refs);
    let gate = if req.enforce_gate {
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
        Some(g)
    } else {
        None
    };
    let (old_s, new_s) = (old.as_str(), target.as_str());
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
    let target = parse_transition_status(&req.status, false)?;
    validate_demote_reason_type(&req.reason_type)?;
    let (mut drawer, old) = prepare_drawer(db, &req.drawer_id, &target, &req.evidence_refs)?;
    extend_unique(&mut drawer.counterexample_refs, &req.evidence_refs);
    let (old_s, new_s) = (old.as_str(), target.as_str());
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
