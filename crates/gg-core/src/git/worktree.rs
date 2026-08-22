//! Additional working trees of the same repository.

use crate::git::{Git, GitError};
use crate::model::Oid;

#[derive(Clone, Debug)]
pub struct Worktree {
    pub path: String,
    pub oid: Option<Oid>,
    /// The branch checked out there, or `None` when HEAD is detached.
    pub branch: Option<String>,
    /// The repository's own working tree, which cannot be removed.
    pub is_main: bool,
    pub bare: bool,
    /// Held against removal by `git worktree lock`.
    pub locked: bool,
    /// Its directory is gone; `git worktree prune` would clear the record.
    pub prunable: bool,
}

/// List the working trees. The first entry is always the main one.
pub fn list(git: &Git) -> Result<Vec<Worktree>, GitError> {
    let text = git.text(&["worktree", "list", "--porcelain"])?;
    Ok(parse(&text))
}

/// The porcelain format is a blank-line separated block per worktree, each
/// beginning with a `worktree <path>` line.
pub fn parse(text: &str) -> Vec<Worktree> {
    let mut out: Vec<Worktree> = Vec::new();
    for line in text.lines() {
        let (key, value) = match line.split_once(' ') {
            Some((key, value)) => (key, value),
            None => (line, ""),
        };
        match key {
            "worktree" => out.push(Worktree {
                path: value.to_string(),
                oid: None,
                branch: None,
                // The list always starts with the main working tree.
                is_main: out.is_empty(),
                bare: false,
                locked: false,
                prunable: false,
            }),
            _ => {
                let Some(current) = out.last_mut() else { continue };
                match key {
                    "HEAD" => current.oid = Oid::parse(value),
                    "branch" => {
                        current.branch =
                            Some(value.strip_prefix("refs/heads/").unwrap_or(value).to_string())
                    }
                    "bare" => current.bare = true,
                    "locked" => current.locked = true,
                    "prunable" => current.prunable = true,
                    _ => {}
                }
            }
        }
    }
    out
}
