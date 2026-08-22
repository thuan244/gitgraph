//! Making a repository, rather than acting on one.
//!
//! These run before there is a repository to bind a [`crate::Git`] to, so they
//! take a working directory instead and return where the new repository landed.

use std::path::{Path, PathBuf};

use crate::git::{Git, GitError};

/// Create an empty repository in `parent/name`, or in `parent` itself when
/// `name` is empty.
pub fn init(parent: &Path, name: &str, bare: bool) -> Result<PathBuf, GitError> {
    let target = if name.trim().is_empty() {
        parent.to_path_buf()
    } else {
        parent.join(name.trim())
    };
    std::fs::create_dir_all(&target).map_err(GitError::Io)?;

    let git = Git::new(&target);
    let mut args = vec!["init"];
    if bare {
        args.push("--bare");
    }
    git.text(&args)?;
    Ok(target)
}

/// Clone `url` into `parent`, optionally under a chosen directory name.
///
/// The clone runs with `-C parent`, so a relative name lands where the user
/// picked rather than wherever the process happens to be.
pub fn clone(parent: &Path, url: &str, name: Option<&str>) -> Result<PathBuf, GitError> {
    std::fs::create_dir_all(parent).map_err(GitError::Io)?;
    let directory = match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_string(),
        None => directory_from_url(url),
    };

    let git = Git::new(parent);
    // `--progress` because git only reports progress when it thinks it has a
    // terminal, and here it does not.
    git.text(&["clone", "--progress", url, &directory])?;
    Ok(parent.join(directory))
}

/// The directory name git would pick for a URL.
///
/// `https://host/team/project.git` and `git@host:team/project.git` both become
/// `project`.
pub fn directory_from_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let last = trimmed
        .rsplit(['/', ':'])
        .find(|part| !part.is_empty())
        .unwrap_or(trimmed);
    last.strip_suffix(".git").unwrap_or(last).to_string()
}
