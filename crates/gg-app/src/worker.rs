//! Doing git work off the main thread.
//!
//! Nothing here touches GTK. Results come back through a channel that the UI
//! awaits with `glib::spawn_future_local`, so the window never shares mutable
//! state with a worker and never holds a lock while drawing.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gg_core::git::actions::{self, ActionOutput, GitAction};
use gg_core::git::{diff, log, patch};

use crate::ui::DiffSide;
use gg_core::history::{LoadOptions, RowKind};
use gg_core::model::{FileChange, Oid};
use gg_core::{GitError, History, Repo};

/// Run `job` on its own thread; the returned channel yields its one result.
pub fn spawn<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> async_channel::Receiver<T> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(job());
    });
    rx
}

pub struct Loaded {
    pub repo: Repo,
    pub history: Arc<History>,
    pub elapsed: Duration,
}

pub enum Message {
    Loaded(Box<Loaded>),
    Failed(String),
}

/// Read a repository from scratch.
pub fn load(path: PathBuf, options: LoadOptions) -> async_channel::Receiver<Message> {
    spawn(move || {
        let started = Instant::now();
        let repo = match Repo::discover(&path) {
            Ok(r) => r,
            Err(e) => return Message::Failed(e.to_string()),
        };
        let mut history = History::new();
        if let Err(e) = history.read_state(&repo) {
            return Message::Failed(e.to_string());
        }
        if let Err(e) = history.walk(&repo, &options, 4096, |_| true) {
            return Message::Failed(e.to_string());
        }
        Message::Loaded(Box::new(Loaded {
            repo,
            history: Arc::new(history),
            elapsed: started.elapsed(),
        }))
    })
}

/// Everything the details pane shows about one row.
pub struct Details {
    /// Which row this was requested for, so a slow reply for a row the user has
    /// already scrolled past can be discarded.
    pub row: usize,
    pub message: String,
    pub files: Vec<FileChange>,
}

pub fn details(
    repo: Repo,
    history: Arc<History>,
    row: usize,
) -> async_channel::Receiver<Result<Details, String>> {
    spawn(move || {
        let meta = history.meta[row];
        let message = match meta.kind {
            RowKind::Uncommitted => String::new(),
            _ => log::message(&repo.git, history.store.oid(meta.id)).unwrap_or_default(),
        };
        history
            .changed_files(&repo, row)
            .map(|files| Details { row, message, files })
            .map_err(|e| e.to_string())
    })
}

/// The patch for one file of one row.
pub struct FileDiff {
    pub row: usize,
    pub path: String,
    pub files: Vec<patch::FilePatch>,
    /// Which comparison this is, which decides whether it can be staged.
    pub side: DiffSide,
}

pub fn file_diff(
    repo: Repo,
    history: Arc<History>,
    row: usize,
    path: String,
    side: DiffSide,
) -> async_channel::Receiver<Result<FileDiff, String>> {
    spawn(move || {
        let meta = history.meta[row];
        let text = match meta.kind {
            RowKind::Uncommitted => match side {
                // Two different comparisons, and staging means the opposite
                // thing in each, so the caller picks rather than the worker
                // guessing from what happens to be dirty.
                DiffSide::Staged => diff::staged_patch(&repo.git, &path),
                _ => working_tree_patch(&repo, &path),
            },
            _ => {
                let oid = history.store.oid(meta.id);
                let parents: Vec<Oid> =
                    history.store.parents(meta.id).iter().map(|p| history.store.oid(*p)).collect();
                let parents = match meta.kind {
                    // A stash is diffed against its base only; its index and
                    // untracked parents are not shown anywhere else either.
                    RowKind::Stash(_) => &parents[..parents.len().min(1)],
                    _ => &parents[..],
                };
                diff::file_diff(&repo.git, oid, parents, &path)
            }
        };
        text.map(|t| FileDiff { row, path, files: patch::parse(&t), side })
            .map_err(|e| e.to_string())
    })
}

/// The uncommitted row has no commit to diff, so staged and unstaged changes are
/// taken together against HEAD, and an untracked file is shown as wholly new.
fn working_tree_patch(repo: &Repo, path: &str) -> Result<String, GitError> {
    let tracked = repo.git.text(&["ls-files", "--error-unmatch", "--", path]).is_ok();
    if tracked {
        // Working tree against the *index*, not against HEAD: this is the diff
        // that staging a hunk moves, so it has to be the one on screen.
        return diff::unstaged_patch(&repo.git, path);
    }
    // `--no-index` against /dev/null renders a new file as one big addition.
    let full = repo.work_tree.join(path);
    let out = repo.git.command(&[
        "diff",
        "--no-index",
        "--",
        "/dev/null",
        &full.to_string_lossy(),
    ])
    .output()
    .map_err(|source| GitError::Spawn { command: "git diff --no-index".into(), source })?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Comparison between two commits the user picked.
pub fn compare(
    repo: Repo,
    from: Oid,
    to: Oid,
) -> async_channel::Receiver<Result<Vec<FileChange>, String>> {
    spawn(move || diff::compare(&repo.git, from, to).map_err(|e| e.to_string()))
}

/// The patch for one file between two arbitrary commits.
pub fn compare_file_diff(
    repo: Repo,
    from: Oid,
    to: Oid,
    path: String,
) -> async_channel::Receiver<Result<FileDiff, String>> {
    spawn(move || {
        let out = repo
            .git
            .output(&["diff", "-M", "--patch", &from.to_hex(), &to.to_hex(), "--", &path]);
        out.map(|bytes| FileDiff {
            // A comparison belongs to no row of the graph.
            row: usize::MAX,
            path,
            files: patch::parse(&String::from_utf8_lossy(&bytes)),
            side: DiffSide::Commit,
        })
        .map_err(|e| e.to_string())
    })
}

pub struct ActionResult {
    pub action: GitAction,
    pub outcome: Result<ActionOutput, GitError>,
}

/// Run one write operation.
pub fn run_action(repo: Repo, action: GitAction) -> async_channel::Receiver<ActionResult> {
    spawn(move || {
        let outcome = actions::run(&repo.git, &action);
        ActionResult { action, outcome }
    })
}
