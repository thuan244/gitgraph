//! Locating a repository and reading the state that is not a commit.

use std::path::{Path, PathBuf};

use crate::git::{Git, GitError};

/// A validated repository.
#[derive(Clone, Debug)]
pub struct Repo {
    pub git: Git,
    /// Absolute path to the working tree.
    pub work_tree: PathBuf,
    /// Absolute path to the `.git` directory (or the real directory a worktree
    /// or submodule points at).
    pub git_dir: PathBuf,
    /// No working tree: checkout, stash and anything touching files is out.
    pub bare: bool,
}

impl Repo {
    /// Accept any path inside a repository and resolve it to the top level.
    ///
    /// Bare repositories are accepted too: they have no working tree, so the
    /// graph is still shown but anything that would touch files is refused.
    pub fn discover(path: impl AsRef<Path>) -> Result<Repo, GitError> {
        let probe = Git::new(path.as_ref());
        // Asked for together because `--show-toplevel` is fatal in a bare
        // repository and would take the git dir down with it.
        let out = probe.text(&["rev-parse", "--is-bare-repository", "--absolute-git-dir"])?;
        let mut lines = out.lines();
        let bare = lines.next().unwrap_or("").trim() == "true";
        let git_dir = lines.next().unwrap_or("").trim().to_string();
        if git_dir.is_empty() {
            return Err(GitError::Parse { what: "repository path", detail: out.clone() });
        }
        let work_tree = if bare {
            PathBuf::from(&git_dir)
        } else {
            PathBuf::from(probe.text(&["rev-parse", "--show-toplevel"])?)
        };
        Ok(Repo { git: Git::new(&work_tree), work_tree, git_dir: PathBuf::from(git_dir), bare })
    }

    /// Operations that write to files are unavailable without a working tree.
    pub fn has_work_tree(&self) -> bool {
        !self.bare
    }

    /// Apply environment to every git command run through this repository.
    pub fn set_env(&mut self, vars: Vec<(String, String)>) {
        self.git.set_env(vars);
    }

    /// Short name for the window title and the repository switcher.
    pub fn name(&self) -> String {
        self.work_tree
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.work_tree.to_string_lossy().into_owned())
    }

    /// Which multi-step git operation, if any, the repository is halfway
    /// through. Detected from marker files exactly as git's own prompt does.
    pub fn in_progress(&self) -> Option<InProgress> {
        let d = &self.git_dir;
        if d.join("rebase-merge").is_dir() || d.join("rebase-apply").is_dir() {
            let dir = if d.join("rebase-merge").is_dir() { "rebase-merge" } else { "rebase-apply" };
            let read = |f: &str| {
                std::fs::read_to_string(d.join(dir).join(f))
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
            };
            return Some(InProgress::Rebase { step: read("msgnum"), total: read("end") });
        }
        if d.join("MERGE_HEAD").exists() {
            return Some(InProgress::Merge);
        }
        if d.join("CHERRY_PICK_HEAD").exists() {
            return Some(InProgress::CherryPick);
        }
        if d.join("REVERT_HEAD").exists() {
            return Some(InProgress::Revert);
        }
        if d.join("BISECT_LOG").exists() {
            return Some(InProgress::Bisect);
        }
        None
    }

    /// Paths worth watching to know the graph needs reloading.
    ///
    /// Watching these means a `git commit` typed in a terminal shows up in the
    /// window without the user asking for a refresh.
    pub fn watch_paths(&self) -> Vec<PathBuf> {
        let d = &self.git_dir;
        vec![
            d.join("HEAD"),
            d.join("refs"),
            d.join("packed-refs"),
            d.join("index"),
            d.clone(),
        ]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InProgress {
    Merge,
    Rebase { step: Option<u32>, total: Option<u32> },
    CherryPick,
    Revert,
    Bisect,
}

impl InProgress {
    /// Text for the banner above the graph.
    pub fn describe(&self) -> String {
        match self {
            InProgress::Merge => "Merge in progress".into(),
            InProgress::Rebase { step: Some(s), total: Some(t) } => {
                format!("Rebase in progress ({s}/{t})")
            }
            InProgress::Rebase { .. } => "Rebase in progress".into(),
            InProgress::CherryPick => "Cherry-pick in progress".into(),
            InProgress::Revert => "Revert in progress".into(),
            InProgress::Bisect => "Bisect in progress".into(),
        }
    }

    /// The `git <verb> --continue` family this operation responds to.
    pub fn verb(&self) -> &'static str {
        match self {
            InProgress::Merge => "merge",
            InProgress::Rebase { .. } => "rebase",
            InProgress::CherryPick => "cherry-pick",
            InProgress::Revert => "revert",
            InProgress::Bisect => "bisect",
        }
    }
}
