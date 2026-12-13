use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::core::{
    anchor::{self, DerivedAnchor},
    db::Database,
    types::{AnchorKind, Drawer, KnowledgeStatus, MemoryDomain},
    utils::append_audit_entry,
};
use crate::dto;
use crate::knowledge_gate::load_knowledge_drawer;

dto! {
    struct PublishAnchorRequest {
        drawer_id: String, to: String, target_anchor_id: Option<String>,
        cwd: Option<PathBuf>, reason: String, reviewer: Option<String>,
    }
    #[derive(Serialize)]
    struct PublishAnchorOutcome {
        drawer_id: String, old_anchor_kind: String, old_anchor_id: String,
        old_parent_anchor_id: Option<String>, new_anchor_kind: String,
        new_anchor_id: String, new_parent_anchor_id: Option<String>,
    }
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
    match (&drawer.anchor_kind, &target.anchor_kind) {
        (AnchorKind::Worktree, AnchorKind::Repo) | (AnchorKind::Repo, AnchorKind::Global) => {}
        (AnchorKind::Worktree, AnchorKind::Global) => {
            bail!("worktree -> global publication is not allowed")
        }
        (AnchorKind::Global, _) => bail!("inward publication from global is not allowed"),
        (AnchorKind::Repo | AnchorKind::Worktree, AnchorKind::Worktree) => {
            bail!("inward publication is not allowed")
        }
        (AnchorKind::Repo, AnchorKind::Repo) => bail!("same-anchor publication is not allowed"),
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
    let (old_kind, new_kind) = (drawer.anchor_kind.as_str(), target.anchor_kind.as_str());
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
    let (anchor_kind, anchor_id) = match req.to.trim() {
        "repo" => {
            let id = if let Some(id) = req
                .target_anchor_id
                .as_deref()
                .or(drawer.parent_anchor_id.as_deref())
            {
                anchor::validate_explicit_anchor(&AnchorKind::Repo, id)?;
                id.to_string()
            } else {
                match req
                    .cwd
                    .as_deref()
                    .map(|cwd| anchor::derive_anchor_from_cwd(Some(cwd)))
                    .transpose()?
                    .and_then(|derived| derived.parent_anchor_id)
                {
                    Some(parent) => parent,
                    None => bail!(
                        "repo publication requires --target-anchor-id, parent_anchor_id, or --cwd with a repo"
                    ),
                }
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
        anchor_kind,
        anchor_id,
        parent_anchor_id: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{BootstrapEvidenceArgs, SourceType};

    fn worktree_drawer_without_parent() -> Drawer {
        let mut d = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
            id: "drawer_test_anchor".into(),
            content: "test".into(),
            wing: "w".into(),
            room: None,
            source_file: None,
            source_type: SourceType::Manual,
            added_at: "1700000000".into(),
            chunk_index: None,
            importance: 3,
        });
        d.anchor_kind = AnchorKind::Worktree;
        d.anchor_id = "worktree://wt".into();
        d.parent_anchor_id = None;
        d
    }

    fn repo_req(cwd: Option<PathBuf>) -> PublishAnchorRequest {
        PublishAnchorRequest {
            drawer_id: "drawer_test_anchor".into(),
            to: "repo".into(),
            target_anchor_id: None,
            cwd,
            reason: "test".into(),
            reviewer: None,
        }
    }

    #[test]
    fn resolve_target_anchor_cwd_non_git_bails_and_missing_path_propagates_anchor_error() {
        let drawer = worktree_drawer_without_parent();
        let non_git = tempfile::tempdir().unwrap();

        let err_non_git = resolve_target_anchor(&drawer, &repo_req(Some(non_git.path().into())))
            .expect_err("non-git cwd must bail");
        assert!(
            err_non_git
                .to_string()
                .contains("repo publication requires --target-anchor-id"),
            "unexpected error for non-git cwd: {err_non_git}"
        );

        let missing = non_git.path().join("does-not-exist");
        let err_missing = resolve_target_anchor(&drawer, &repo_req(Some(missing)))
            .expect_err("missing cwd must propagate AnchorError");
        assert!(
            err_missing.downcast_ref::<anchor::AnchorError>().is_some(),
            "expected AnchorError, got: {err_missing:#}"
        );

        // An actual git repository derives a parent repo anchor.
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(non_git.path())
            .status()
            .unwrap();
        assert!(status.success(), "git init failed");
        let resolved = resolve_target_anchor(&drawer, &repo_req(Some(non_git.path().into())))
            .expect("git repo cwd should derive repo anchor");
        assert_eq!(resolved.anchor_kind, AnchorKind::Repo);
        assert!(resolved.anchor_id.starts_with("repo://"));
    }
}
