use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::core::{
    anchor,
    db::Database,
    slugs::{parse_domain, status_slug, tier_slug},
    types::{
        AnchorKind, BootstrapIdentityParts, Drawer, KnowledgeStatus, KnowledgeTier, MemoryDomain,
        MemoryKind, SourceType, TriggerHints,
    },
    utils::{build_bootstrap_drawer_id_from_parts, current_timestamp, knowledge_source_file},
};
use crate::ingest::normalize::CURRENT_NORMALIZE_VERSION;
use crate::knowledge_gate::{append_audit_entry, validate_evidence_refs};

#[derive(Debug, Clone)]
pub struct DistillRequest {
    pub statement: String,
    pub content: String,
    pub tier: String,
    pub supporting_refs: Vec<String>,
    pub wing: String,
    pub room: String,
    pub domain: String,
    pub field: String,
    pub cwd: Option<PathBuf>,
    pub scope_constraints: Option<String>,
    pub counterexample_refs: Vec<String>,
    pub teaching_refs: Vec<String>,
    pub trigger_hints: Option<TriggerHints>,
    pub importance: i32,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DistillOutcome {
    pub drawer_id: String,
    pub created: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub enum DistillPlan {
    Done(DistillOutcome),
    Create(Box<PreparedDistill>),
}

#[derive(Debug, Clone)]
pub struct PreparedDistill {
    pub drawer_id: String,
    pub content: String,
    drawer: Drawer,
}

pub fn prepare_distill(db: &Database, req: DistillRequest) -> Result<DistillPlan> {
    if !(0..=5).contains(&req.importance) {
        bail!("importance must be between 0 and 5");
    }
    let trim_req = |v: &str, name: &str| {
        let t = v.trim();
        (!t.is_empty())
            .then(|| t.to_string())
            .ok_or_else(|| anyhow!("{name} must not be empty"))
    };
    let statement = trim_req(&req.statement, "statement")?;
    let content = trim_req(&req.content, "content")?;
    let wing = trim_req(&req.wing, "wing")?;
    let room = trim_req(&req.room, "room")?;
    let field = trim_req(&req.field, "field")?;
    let domain = parse_domain(&req.domain).map_err(|e| anyhow!(e))?;
    let tier = match req.tier.trim() {
        "dao_ren" => KnowledgeTier::DaoRen,
        "qi" => KnowledgeTier::Qi,
        "dao_tian" | "shu" => bail!("distill only allows candidate dao_ren or qi"),
        other => bail!("unsupported knowledge tier: {other}"),
    };
    let status = KnowledgeStatus::Candidate;

    let supporting_refs = non_empty(&req.supporting_refs);
    let counterexample_refs = non_empty(&req.counterexample_refs);
    let teaching_refs = non_empty(&req.teaching_refs);
    for (refs, label, empty_err) in [
        (
            &supporting_refs,
            "supporting_refs",
            Some("supporting_refs must not be empty"),
        ),
        (&counterexample_refs, "counterexample_refs", None),
        (&teaching_refs, "teaching_refs", None),
    ] {
        validate_evidence_refs(db, refs, label, empty_err, "ref drawer")?;
    }

    let scope_constraints = req
        .scope_constraints
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let trigger_hints = req.trigger_hints.and_then(|h| {
        let (intent_tags, workflow_bias, tool_needs) = (
            non_empty(&h.intent_tags),
            non_empty(&h.workflow_bias),
            non_empty(&h.tool_needs),
        );
        (!(intent_tags.is_empty() && workflow_bias.is_empty() && tool_needs.is_empty())).then_some(
            TriggerHints {
                intent_tags,
                workflow_bias,
                tool_needs,
            },
        )
    });
    let anc = distill_anchor(&domain, req.cwd.as_deref())?;
    anchor::validate_anchor_domain(&domain, &anc.anchor_kind).map_err(|m| anyhow!(m))?;

    let drawer_id = build_bootstrap_drawer_id_from_parts(
        &wing,
        Some(&room),
        &content,
        BootstrapIdentityParts {
            memory_kind: &MemoryKind::Knowledge,
            domain: &domain,
            field: &field,
            anchor_kind: &anc.anchor_kind,
            anchor_id: &anc.anchor_id,
            parent_anchor_id: anc.parent_anchor_id.as_deref(),
            provenance: None,
            statement: Some(&statement),
            tier: Some(&tier),
            status: Some(&status),
            supporting_refs: &supporting_refs,
            counterexample_refs: &counterexample_refs,
            teaching_refs: &teaching_refs,
            verification_refs: &[],
            scope_constraints: scope_constraints.as_deref(),
            trigger_hints: trigger_hints.as_ref(),
        },
    );

    if req.dry_run
        || db
            .drawer_exists(&drawer_id)
            .context("failed to check existing distilled drawer")?
    {
        return Ok(DistillPlan::Done(DistillOutcome {
            drawer_id,
            created: false,
            dry_run: req.dry_run,
        }));
    }
    let drawer = Drawer {
        id: drawer_id.clone(),
        content: content.clone(),
        wing,
        room: Some(room),
        source_file: Some(knowledge_source_file(&domain, &field, &tier, &statement)),
        source_type: SourceType::Manual,
        added_at: current_timestamp(),
        chunk_index: Some(0),
        normalize_version: CURRENT_NORMALIZE_VERSION,
        importance: req.importance,
        memory_kind: MemoryKind::Knowledge,
        domain,
        field,
        anchor_kind: anc.anchor_kind,
        anchor_id: anc.anchor_id,
        parent_anchor_id: anc.parent_anchor_id,
        provenance: None,
        statement: Some(statement),
        tier: Some(tier),
        status: Some(status),
        supporting_refs,
        counterexample_refs,
        teaching_refs,
        verification_refs: Vec::new(),
        scope_constraints,
        trigger_hints,
    };
    Ok(DistillPlan::Create(Box::new(PreparedDistill {
        drawer_id,
        content,
        drawer,
    })))
}

pub fn commit_distill(
    db: &Database,
    prepared: PreparedDistill,
    vector: &[f32],
) -> Result<DistillOutcome> {
    let d = &prepared.drawer;
    db.insert_drawer(d)
        .context("failed to insert distilled knowledge drawer")?;
    db.insert_vector(&prepared.drawer_id, vector)
        .context("failed to insert distilled knowledge vector")?;
    let details = serde_json::json!({
        "drawer_id": prepared.drawer_id, "statement": d.statement,
        "tier": d.tier.as_ref().map(tier_slug), "status": d.status.as_ref().map(status_slug),
        "supporting_refs": d.supporting_refs, "counterexample_refs": d.counterexample_refs, "teaching_refs": d.teaching_refs,
    });
    append_audit_entry(db, "ts", "knowledge_distill", &details)
        .context("failed to append audit log")?;
    Ok(DistillOutcome {
        drawer_id: prepared.drawer_id,
        created: true,
        dry_run: false,
    })
}

fn non_empty(values: &[String]) -> Vec<String> {
    values
        .iter()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .collect()
}

fn distill_anchor(domain: &MemoryDomain, cwd: Option<&Path>) -> Result<anchor::DerivedAnchor> {
    if matches!(domain, MemoryDomain::Global) {
        return Ok(anchor::DerivedAnchor {
            anchor_kind: AnchorKind::Global,
            anchor_id: "global://default".into(),
            parent_anchor_id: None,
        });
    }
    let cwd = match cwd {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir().context("failed to read current directory")?,
    };
    anchor::derive_anchor_from_cwd(Some(&cwd)).context("failed to derive distill anchor")
}
