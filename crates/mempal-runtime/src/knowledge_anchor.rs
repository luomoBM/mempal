use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::core::{
    anchor::{self, DerivedAnchor},
    db::Database,
    slugs::anchor_kind_slug,
    types::{AnchorKind, Drawer, KnowledgeStatus, MemoryDomain},
};
use crate::knowledge_gate::{append_audit_entry, load_knowledge_drawer};

#[derive(Debug, Clone)]
pub struct PublishAnchorRequest {
    pub drawer_id: String,
    pub to: String,
    pub target_anchor_id: Option<String>,
    pub cwd: Option<PathBuf>,
    pub reason: String,
    pub reviewer: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublishAnchorOutcome {
    pub drawer_id: String,
    pub old_anchor_kind: String,
    pub old_anchor_id: String,
    pub old_parent_anchor_id: Option<String>,
    pub new_anchor_kind: String,
    pub new_anchor_id: String,
    pub new_parent_anchor_id: Option<String>,
}

pub fn publish_anchor(db: &Database, req: PublishAnchorRequest) -> Result<PublishAnchorOutcome> {
    let drawer = load_knowledge_drawer(db, &req.drawer_id, "knowledge anchor publication", false)?;
    if !matches!(
        drawer.status,
        Some(KnowledgeStatus::Promoted | KnowledgeStatus::Canonical)
    ) {
        bail!("publish-anchor requires promoted or canonical knowledge");
    }
    let target = resolve_target_anchor(&drawer, &req)?;
    if drawer.anchor_kind == target.anchor_kind && drawer.anchor_id == target.anchor_id {
        bail!("same-anchor publication is not allowed");
    }
    let err = match (&drawer.anchor_kind, &target.anchor_kind) {
        (AnchorKind::Worktree, AnchorKind::Repo) | (AnchorKind::Repo, AnchorKind::Global) => None,
        (AnchorKind::Worktree, AnchorKind::Global) => {
            Some("worktree -> global publication is not allowed")
        }
        (AnchorKind::Global, _) => Some("inward publication from global is not allowed"),
        (AnchorKind::Repo | AnchorKind::Worktree, AnchorKind::Worktree) => {
            Some("inward publication is not allowed")
        }
        (AnchorKind::Repo, AnchorKind::Repo) => Some("same-anchor publication is not allowed"),
    };
    if let Some(msg) = err {
        bail!("{msg}");
    }
    anchor::validate_anchor_domain(&drawer.domain, &target.anchor_kind).map_err(|m| anyhow!(m))?;
    anchor::validate_explicit_anchor(&target.anchor_kind, &target.anchor_id)?;

    db.update_knowledge_anchor(
        &req.drawer_id,
        &target.anchor_kind,
        &target.anchor_id,
        target.parent_anchor_id.as_deref(),
    )
    .context("failed to update knowledge anchor")?;
    let (old_kind, new_kind) = (
        anchor_kind_slug(&drawer.anchor_kind),
        anchor_kind_slug(&target.anchor_kind),
    );
    append_audit_entry(
        db,
        "timestamp",
        "knowledge_publish_anchor",
        &serde_json::json!({
            "drawer_id": req.drawer_id, "old_anchor_kind": old_kind, "old_anchor_id": drawer.anchor_id,
            "old_parent_anchor_id": drawer.parent_anchor_id, "new_anchor_kind": new_kind,
            "new_anchor_id": target.anchor_id, "new_parent_anchor_id": target.parent_anchor_id,
            "reason": req.reason, "reviewer": req.reviewer,
        }),
    )
    .context("failed to append audit log")?;

    Ok(PublishAnchorOutcome {
        drawer_id: drawer.id,
        old_anchor_kind: old_kind.into(),
        old_anchor_id: drawer.anchor_id,
        old_parent_anchor_id: drawer.parent_anchor_id,
        new_anchor_kind: new_kind.into(),
        new_anchor_id: target.anchor_id,
        new_parent_anchor_id: target.parent_anchor_id,
    })
}

fn resolve_target_anchor(drawer: &Drawer, req: &PublishAnchorRequest) -> Result<DerivedAnchor> {
    let (kind, anchor_id) = match req.to.trim() {
        "repo" => {
            let id = if let Some(id) = req
                .target_anchor_id
                .as_deref()
                .or(drawer.parent_anchor_id.as_deref())
            {
                anchor::validate_explicit_anchor(&AnchorKind::Repo, id)?;
                id.to_string()
            } else if let Some(cwd) = req.cwd.as_deref()
                && let Some(parent) = anchor::derive_anchor_from_cwd(Some(cwd))?.parent_anchor_id
            {
                parent
            } else {
                bail!(
                    "repo publication requires --target-anchor-id, parent_anchor_id, or --cwd with a repo"
                )
            };
            (AnchorKind::Repo, id)
        }
        "global" => {
            if drawer.domain != MemoryDomain::Global {
                bail!("global anchor requires domain=global");
            }
            let id = req
                .target_anchor_id
                .as_deref()
                .context("--target-anchor-id is required for global publication")?;
            anchor::validate_explicit_anchor(&AnchorKind::Global, id)?;
            (AnchorKind::Global, id.into())
        }
        other => bail!("unsupported publish target: {other}"),
    };
    Ok(DerivedAnchor {
        anchor_kind: kind,
        anchor_id,
        parent_anchor_id: None,
    })
}
