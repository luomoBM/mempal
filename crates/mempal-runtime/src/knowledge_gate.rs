use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::core::{
    db::Database,
    types::{Drawer, KnowledgeStatus, KnowledgeTier, MemoryKind},
    utils::current_timestamp,
};
use crate::dto;

dto! {
    #[derive(Serialize)]
    struct GateReport {
        drawer_id: String, tier: String, status: String, target_status: String,
        allowed: bool, reasons: Vec<String>,
        requirements: GateRequirements, evidence_counts: GateEvidenceCounts,
    }
    #[derive(Serialize)]
    struct GateRequirements {
        min_supporting_refs: usize, min_verification_refs: usize, min_teaching_refs: usize,
        reviewer_required: bool, counterexamples_block: bool,
    }
    #[derive(Default, Serialize)]
    struct GateEvidenceCounts {
        supporting: usize, counterexample: usize, teaching: usize, verification: usize,
    }
    #[derive(Serialize)]
    struct PromotionPolicyEntry {
        tier: String, target_status: String, requirements: GateRequirements,
    }
}

pub fn promotion_policy() -> Vec<PromotionPolicyEntry> {
    use KnowledgeStatus::{Canonical, Promoted};
    use KnowledgeTier::*;
    [
        (DaoTian, Canonical),
        (DaoRen, Promoted),
        (Shu, Promoted),
        (Qi, Promoted),
    ]
    .into_iter()
    .map(|(t, s)| PromotionPolicyEntry {
        tier: t.as_str().into(),
        target_status: s.as_str().into(),
        requirements: gate_requirements(&t, &s),
    })
    .collect()
}

pub fn evaluate_gate_by_id(
    db: &Database,
    drawer_id: &str,
    target_status: Option<&str>,
    reviewer: Option<&str>,
    allow_counterexamples: bool,
) -> Result<GateReport> {
    let drawer = load_knowledge_drawer(db, drawer_id, "knowledge gate", true)?;
    let target = resolve_target_status(target_status, drawer.tier.as_ref().expect("tier"))?;
    evaluate_gate(db, &drawer, &target, reviewer, allow_counterexamples)
}

pub(crate) fn parse_status(raw: &str) -> Result<KnowledgeStatus> {
    let s = raw.trim();
    KnowledgeStatus::parse(s).ok_or_else(|| anyhow!("unsupported knowledge status: {s}"))
}

pub(crate) fn resolve_target_status(
    target: Option<&str>,
    tier: &KnowledgeTier,
) -> Result<KnowledgeStatus> {
    match target {
        Some(v) => parse_status(v),
        None => Ok(if *tier == KnowledgeTier::DaoTian {
            KnowledgeStatus::Canonical
        } else {
            KnowledgeStatus::Promoted
        }),
    }
}

pub(crate) fn parse_transition_status(raw: &str, promote: bool) -> Result<KnowledgeStatus> {
    let t = parse_status(raw)?;
    match (promote, &t) {
        (true, KnowledgeStatus::Promoted | KnowledgeStatus::Canonical)
        | (false, KnowledgeStatus::Demoted | KnowledgeStatus::Retired) => Ok(t),
        (true, _) => bail!("promote status must be promoted or canonical"),
        (false, _) => bail!("demote status must be demoted or retired"),
    }
}

pub(crate) fn load_knowledge_drawer(
    db: &Database,
    drawer_id: &str,
    subject: &str,
    require_meta: bool,
) -> Result<Drawer> {
    let drawer = db
        .get_drawer(drawer_id)
        .context("failed to look up drawer")?
        .with_context(|| format!("drawer not found: {drawer_id}"))?;
    if drawer.memory_kind != MemoryKind::Knowledge {
        bail!("{subject} requires a knowledge drawer");
    }
    if require_meta && (drawer.tier.is_none() || drawer.status.is_none()) {
        bail!("{subject} requires tier and status metadata");
    }
    Ok(drawer)
}

pub(crate) fn validate_tier_status(tier: &KnowledgeTier, status: &KnowledgeStatus) -> Result<()> {
    use KnowledgeStatus::*;
    let (ok, allowed) = match tier {
        KnowledgeTier::DaoTian => (
            matches!(status, Canonical | Demoted),
            "canonical or demoted",
        ),
        KnowledgeTier::DaoRen | KnowledgeTier::Qi => (
            matches!(status, Candidate | Promoted | Demoted | Retired),
            "candidate, promoted, demoted, or retired",
        ),
        KnowledgeTier::Shu => (
            matches!(status, Promoted | Demoted | Retired),
            "promoted, demoted, or retired",
        ),
    };
    if !ok {
        bail!("{} only allows {allowed}", tier.as_str());
    }
    Ok(())
}

pub(crate) fn validate_demote_reason_type(value: &str) -> Result<()> {
    match value.trim() {
        "contradicted" | "obsolete" | "superseded" | "out_of_scope" | "unsafe" => Ok(()),
        other => bail!("unsupported demote reason_type: {other}"),
    }
}

pub(crate) fn gate_requirements(
    tier: &KnowledgeTier,
    target: &KnowledgeStatus,
) -> GateRequirements {
    let (sup, ver, teach, rev) = match (tier, target) {
        (KnowledgeTier::DaoTian, KnowledgeStatus::Canonical) => (3, 2, 1, true),
        (KnowledgeTier::DaoRen, KnowledgeStatus::Promoted) => (2, 1, 0, false),
        (KnowledgeTier::Shu | KnowledgeTier::Qi, KnowledgeStatus::Promoted) => (1, 1, 0, false),
        _ => (0, 0, 0, false),
    };
    GateRequirements {
        min_supporting_refs: sup,
        min_verification_refs: ver,
        min_teaching_refs: teach,
        reviewer_required: rev,
        counterexamples_block: true,
    }
}

pub(crate) fn evaluate_gate_core(
    tier: &KnowledgeTier,
    target: &KnowledgeStatus,
    c: &GateEvidenceCounts,
    reviewer: Option<&str>,
    allow_counterexamples: bool,
) -> Result<(GateRequirements, Vec<String>)> {
    validate_tier_status(tier, target)?;
    let req = gate_requirements(tier, target);
    let mut reasons: Vec<String> = [
        ("supporting", c.supporting, req.min_supporting_refs),
        ("verification", c.verification, req.min_verification_refs),
        ("teaching", c.teaching, req.min_teaching_refs),
    ]
    .into_iter()
    .filter(|(_, have, need)| have < need)
    .map(|(l, h, n)| format!("{l} evidence refs below requirement: have {h}, need {n}"))
    .collect();
    if req.reviewer_required && reviewer.is_none_or(|v| v.trim().is_empty()) {
        reasons.push("reviewer is required for this gate".into());
    }
    if req.counterexamples_block && c.counterexample > 0 && !allow_counterexamples {
        reasons.push(format!("counterexample refs present: {}", c.counterexample));
    }
    Ok((req, reasons))
}

pub(crate) fn validate_evidence_refs(
    db: &Database,
    refs: &[String],
    prefix: &str,
    empty_err: Option<&str>,
    drawer_label: &str,
) -> Result<()> {
    if let Some(msg) = empty_err
        && refs.is_empty()
    {
        bail!("{msg}");
    }
    for id in refs {
        if !id.starts_with("drawer_") {
            bail!("{prefix} must contain drawer ids");
        }
        let d = db
            .get_drawer(id)
            .with_context(|| format!("failed to load {drawer_label} {id}"))?
            .with_context(|| format!("{drawer_label} not found: {id}"))?;
        if d.memory_kind != MemoryKind::Evidence {
            bail!("{prefix} must point to evidence drawers");
        }
    }
    Ok(())
}

pub(crate) fn append_audit_entry(
    db: &Database,
    ts_key: &str,
    command: &str,
    details: &serde_json::Value,
) -> Result<()> {
    let path = db
        .path()
        .parent()
        .map_or_else(|| PathBuf::from("audit.jsonl"), |p| p.join("audit.jsonl"));
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("failed to open audit log {}", path.display()))?;
    let entry =
        serde_json::json!({ ts_key: current_timestamp(), "command": command, "details": details });
    writeln!(file, "{entry}")
        .with_context(|| format!("failed to write audit log {}", path.display()))
}

pub(crate) fn evaluate_gate(
    db: &Database,
    drawer: &Drawer,
    target: &KnowledgeStatus,
    reviewer: Option<&str>,
    allow_counterexamples: bool,
) -> Result<GateReport> {
    if drawer.memory_kind != MemoryKind::Knowledge {
        bail!("knowledge gate requires a knowledge drawer");
    }
    let tier = drawer
        .tier
        .as_ref()
        .context("knowledge gate requires tier metadata")?;
    let status = drawer
        .status
        .as_ref()
        .context("knowledge gate requires status metadata")?;
    let counts = GateEvidenceCounts {
        supporting: drawer.supporting_refs.len(),
        counterexample: drawer.counterexample_refs.len(),
        teaching: drawer.teaching_refs.len(),
        verification: drawer.verification_refs.len(),
    };
    let (requirements, reasons) =
        evaluate_gate_core(tier, target, &counts, reviewer, allow_counterexamples)?;
    for refs in [
        &drawer.supporting_refs,
        &drawer.counterexample_refs,
        &drawer.teaching_refs,
        &drawer.verification_refs,
    ] {
        validate_evidence_refs(db, refs, "gate refs", None, "ref drawer")?;
    }
    Ok(GateReport {
        drawer_id: drawer.id.clone(),
        tier: tier.as_str().into(),
        status: status.as_str().into(),
        target_status: target.as_str().into(),
        allowed: reasons.is_empty(),
        reasons,
        requirements,
        evidence_counts: counts,
    })
}
