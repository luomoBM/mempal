use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPathFilterOptions {
    pub respect_gitignore: bool,
    pub respect_mempalignore: bool,
    pub custom_ignore_files: Vec<PathBuf>,
}

impl Default for ProjectPathFilterOptions {
    fn default() -> Self {
        Self {
            respect_gitignore: true,
            respect_mempalignore: true,
            custom_ignore_files: Vec::new(),
        }
    }
}

#[derive(Debug, Error)]
pub enum ProjectPathFilterError {
    #[error("custom ignore file does not exist: {path}")]
    MissingCustomIgnoreFile { path: PathBuf },
    #[error("project traversal failed for {path}")]
    Walk {
        path: PathBuf,
        #[source]
        source: ignore::Error,
    },
}

pub fn project_walk(
    root: &Path,
    opts: &ProjectPathFilterOptions,
) -> Result<ignore::Walk, ProjectPathFilterError> {
    if let Some(missing) = opts.custom_ignore_files.iter().find(|p| !p.is_file()) {
        return Err(ProjectPathFilterError::MissingCustomIgnoreFile {
            path: missing.clone(),
        });
    }
    let mut b = WalkBuilder::new(root);
    b.hidden(false)
        .git_ignore(opts.respect_gitignore)
        .git_exclude(opts.respect_gitignore)
        .git_global(opts.respect_gitignore)
        .require_git(false)
        .parents(true);
    let mi = root.join(".mempalignore");
    if opts.respect_mempalignore && mi.is_file() {
        b.add_ignore(mi);
    }
    for p in &opts.custom_ignore_files {
        b.add_ignore(p);
    }
    b.filter_entry(|e| !is_hard_skipped_dir(e.path()));
    Ok(b.build())
}

pub fn is_hard_skipped_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| matches!(n, ".git" | "target" | "node_modules"))
}

pub fn collect_relative_paths(
    root: &Path,
    opts: &ProjectPathFilterOptions,
) -> Result<Vec<String>, ProjectPathFilterError> {
    let mut paths = Vec::new();
    for entry in project_walk(root, opts)? {
        let entry = entry.map_err(|source| ProjectPathFilterError::Walk {
            path: root.to_path_buf(),
            source,
        })?;
        if entry.path() != root
            && let Ok(rel) = entry.path().strip_prefix(root)
        {
            paths.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn project_path_filter_rules_and_errors() {
        let tmp = TempDir::new().unwrap();
        let p = tmp.path();
        for d in [
            "src/auth",
            "dist/build-room",
            "generated/gen-room",
            "target/release-room",
            "notes/api",
        ] {
            fs::create_dir_all(p.join(d)).unwrap();
        }
        for (f, b) in [
            (".gitignore", "dist/\n"),
            (".mempalignore", "generated/\n"),
            ("custom.ignore", "notes/\n"),
        ] {
            fs::write(p.join(f), b).unwrap();
        }
        let run = |opts| collect_relative_paths(p, &opts);
        let def = run(ProjectPathFilterOptions::default()).unwrap();
        assert!(def.iter().any(|x| x == "src/auth"));
        for skip in ["dist/", "generated/", "target/"] {
            assert!(!def.iter().any(|x| x.starts_with(skip)));
        }
        let no_git = run(ProjectPathFilterOptions {
            respect_gitignore: false,
            ..Default::default()
        })
        .unwrap();
        assert!(no_git.iter().any(|x| x.starts_with("dist/")));
        assert!(!no_git.iter().any(|x| x.starts_with("generated/")));

        let custom_opts = ProjectPathFilterOptions {
            custom_ignore_files: vec![p.join("custom.ignore")],
            ..Default::default()
        };
        assert!(
            !run(custom_opts)
                .unwrap()
                .iter()
                .any(|x| x.starts_with("notes/"))
        );

        let missing = p.join("missing.ignore");
        let err = run(ProjectPathFilterOptions {
            custom_ignore_files: vec![missing.clone()],
            ..Default::default()
        })
        .unwrap_err();
        assert!(err.to_string().contains(&missing.display().to_string()));
    }
}
