use std::path::{Path, PathBuf};
use std::process::Command;

use super::types::{AnchorKind, MemoryDomain, Provenance, SourceType};
use thiserror::Error;

pub const LEGACY_REPO_ANCHOR_ID: &str = "repo://legacy";
pub const DEFAULT_FIELD: &str = "general";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedAnchor {
    pub anchor_kind: AnchorKind,
    pub anchor_id: String,
    pub parent_anchor_id: Option<String>,
}

#[derive(Debug, Error)]
pub enum AnchorError {
    #[error("cwd is required to derive anchor metadata")]
    MissingCwd,
    #[error("failed to canonicalize {path}: {source}")]
    Canonicalize {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("git rev-parse {arg} failed for {cwd}: {stderr}")]
    Git {
        cwd: PathBuf,
        arg: &'static str,
        stderr: String,
    },
    #[error(
        "invalid explicit anchor for kind={kind}: expected prefix {expected_prefix}, got {anchor_id}"
    )]
    InvalidExplicitAnchor {
        kind: &'static str,
        expected_prefix: &'static str,
        anchor_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapDefaults {
    pub field: String,
    pub anchor_kind: AnchorKind,
    pub anchor_id: String,
    pub parent_anchor_id: Option<String>,
    pub provenance: Provenance,
}

pub fn bootstrap_anchor() -> (AnchorKind, String, Option<String>) {
    (AnchorKind::Repo, LEGACY_REPO_ANCHOR_ID.to_string(), None)
}

pub fn bootstrap_provenance(source_type: &SourceType) -> Provenance {
    match source_type {
        SourceType::Project => Provenance::Research,
        SourceType::Conversation | SourceType::Manual => Provenance::Human,
    }
}

pub fn bootstrap_defaults(source_type: &SourceType) -> BootstrapDefaults {
    let (anchor_kind, anchor_id, parent_anchor_id) = bootstrap_anchor();
    BootstrapDefaults {
        field: DEFAULT_FIELD.to_string(),
        anchor_kind,
        anchor_id,
        parent_anchor_id,
        provenance: bootstrap_provenance(source_type),
    }
}

pub fn derive_anchor_from_cwd(cwd: Option<&Path>) -> Result<DerivedAnchor, AnchorError> {
    let canonical_cwd = canonicalize_path(cwd.ok_or(AnchorError::MissingCwd)?)?;

    let worktree_root = match git_rev_parse(&canonical_cwd, "--show-toplevel") {
        Ok(root) => canonicalize_path(Path::new(root.trim()))?,
        Err(AnchorError::Git { stderr, .. }) if is_not_git_repository_stderr(&stderr) => {
            return Ok(DerivedAnchor {
                anchor_kind: AnchorKind::Worktree,
                anchor_id: format!("worktree://{}", canonical_cwd.display()),
                parent_anchor_id: None,
            });
        }
        Err(error) => return Err(error),
    };

    let common_raw = git_rev_parse(&worktree_root, "--git-common-dir")?;
    let common_path = PathBuf::from(common_raw.trim());
    let common_dir = canonicalize_path(&if common_path.is_absolute() {
        common_path
    } else {
        worktree_root.join(common_path)
    })?;

    Ok(DerivedAnchor {
        anchor_kind: AnchorKind::Worktree,
        anchor_id: format!("worktree://{}", worktree_root.display()),
        parent_anchor_id: Some(format!("repo://{}", common_dir.display())),
    })
}

pub fn validate_anchor_domain(
    domain: &MemoryDomain,
    anchor_kind: &AnchorKind,
) -> Result<(), &'static str> {
    if matches!(anchor_kind, AnchorKind::Global) && !matches!(domain, MemoryDomain::Global) {
        return Err("global anchor requires domain=global");
    }
    Ok(())
}

pub fn validate_explicit_anchor(
    anchor_kind: &AnchorKind,
    anchor_id: &str,
) -> Result<(), AnchorError> {
    let (kind, expected_prefix) = match anchor_kind {
        AnchorKind::Global => ("global", "global://"),
        AnchorKind::Repo => ("repo", "repo://"),
        AnchorKind::Worktree => ("worktree", "worktree://"),
    };
    if anchor_id
        .strip_prefix(expected_prefix)
        .is_none_or(|rest| rest.trim().is_empty())
    {
        return Err(AnchorError::InvalidExplicitAnchor {
            kind,
            expected_prefix,
            anchor_id: anchor_id.to_string(),
        });
    }
    Ok(())
}

pub fn is_not_git_repository_stderr(stderr: &str) -> bool {
    stderr.to_ascii_lowercase().contains("not a git repository")
}

fn canonicalize_path(path: &Path) -> Result<PathBuf, AnchorError> {
    path.canonicalize()
        .map_err(|source| AnchorError::Canonicalize {
            path: path.to_path_buf(),
            source,
        })
}

fn git_rev_parse(cwd: &Path, arg: &'static str) -> Result<String, AnchorError> {
    let output = Command::new("git")
        .args(["rev-parse", arg])
        .current_dir(cwd)
        .output()
        .map_err(|source| AnchorError::Canonicalize {
            path: cwd.to_path_buf(),
            source,
        })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Err(AnchorError::Git {
            cwd: cwd.to_path_buf(),
            arg,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{AnchorKind, is_not_git_repository_stderr, validate_explicit_anchor};

    #[test]
    fn test_not_git_repository_classifier_is_narrow() {
        assert!(is_not_git_repository_stderr(
            "fatal: not a git repository (or any of the parent directories): .git"
        ));
        for msg in [
            "fatal: ambiguous argument '--git-common-dir'",
            "fatal: detected dubious ownership in repository",
        ] {
            assert!(!is_not_git_repository_stderr(msg));
        }
    }

    #[test]
    fn test_validate_explicit_anchor_rejects_mismatched_prefix() {
        let error = validate_explicit_anchor(&AnchorKind::Worktree, "/tmp/repo")
            .expect_err("raw path should be rejected");
        assert!(error.to_string().contains("worktree://"));
    }
}
