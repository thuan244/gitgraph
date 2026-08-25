//! Doing git work off the main thread.
//!
//! Nothing here touches GTK. Results come back through a channel that the UI
//! awaits with `glib::spawn_future_local`, so the window never shares mutable
//! state with a worker and never holds a lock while drawing.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gg_core::ci::{Dispatch, Gh, Run, RunSummary, Snapshot, Workflow};
use gg_core::git::actions::{self, ActionOutput, GitAction};
use gg_core::git::identity::{self, Effective, Identity, SshKey};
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
        // The arenas grew by doubling and were then shrunk to fit, which leaves
        // glibc holding pages it no longer needs. Handing them back costs a few
        // milliseconds once per load and returns a few megabytes on a large
        // history.
        release_free_pages();

        Message::Loaded(Box::new(Loaded {
            repo,
            history: Arc::new(history),
            elapsed: started.elapsed(),
        }))
    })
}

/// Ask the allocator to return free pages to the operating system.
///
/// glibc keeps freed memory mapped in case it is wanted again, which is the
/// right default for a program that allocates in a loop and the wrong one right
/// after a one-off load.
#[cfg(target_env = "gnu")]
fn release_free_pages() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    unsafe { malloc_trim(0) };
}

#[cfg(not(target_env = "gnu"))]
fn release_free_pages() {}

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

// ---- GitHub Actions ------------------------------------------------------
//
// Every one of these shells out to `gh`, which talks to the network, so none of
// them may happen on the main thread.

/// Whether this repository can be watched at all.
///
/// One process, not two: `gh auth status` fails the same way whether gh is
/// missing or nobody is logged in, and spawning gh costs about 46 MB while it
/// lives. The two cases are told apart only when there is something to explain.
pub fn ci_ready(path: PathBuf) -> async_channel::Receiver<bool> {
    spawn(move || Gh::new(path).authenticated())
}

/// The most recent runs, for the picker.
pub fn ci_recent_runs(
    path: PathBuf,
    branch: Option<String>,
    limit: usize,
) -> async_channel::Receiver<Result<Vec<RunSummary>, String>> {
    spawn(move || {
        Gh::new(path).recent_runs(branch.as_deref(), limit).map_err(|e| e.to_string())
    })
}

/// The newest unfinished run on `branch`, if there is one.
pub fn ci_active_run(
    path: PathBuf,
    branch: String,
) -> async_channel::Receiver<Result<Option<Run>, String>> {
    spawn(move || Gh::new(path).active_run(&branch).map_err(|e| e.to_string()))
}

/// Where the run has got to.
pub fn ci_snapshot(
    path: PathBuf,
    run_id: u64,
) -> async_channel::Receiver<Result<Snapshot, String>> {
    spawn(move || Gh::new(path).snapshot(run_id).map_err(|e| e.to_string()))
}

/// The log of one finished job, capped.
///
/// A job that installs a toolchain can produce megabytes, and a text view costs
/// several times what the text does. The tail is what is kept: when a deploy
/// breaks, the reason is at the end.
pub fn ci_job_log(
    path: PathBuf,
    job_id: u64,
    job_name: String,
    limit: usize,
) -> async_channel::Receiver<(u64, Result<String, String>)> {
    spawn(move || {
        let text = Gh::new(path).job_log(job_id).map_err(|e| e.to_string());
        (job_id, text.map(|t| tail(&strip_job_column(&t, &job_name), limit)))
    })
}

/// Drop the job name gh puts at the front of every line.
///
/// `gh run view --log` prefixes each line with the job it came from, which is
/// right when several jobs are printed together and pure noise here: the pane
/// shows one job at a time and names it in the sidebar. Only an exact match is
/// removed, so a line that merely happens to contain a tab is left alone.
fn strip_job_column(text: &str, job_name: &str) -> String {
    if job_name.is_empty() {
        return text.to_string();
    }
    let prefix = format!("{job_name}\t");
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        out.push_str(line.strip_prefix(&prefix).unwrap_or(line));
    }
    out
}

/// Keep the last `limit` bytes, starting at a line boundary, with a note saying
/// what was dropped.
fn tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let cut = text.len() - limit;
    let start = text[cut..].find('\n').map_or(text.len(), |i| cut + i + 1);
    format!(
        "[... {} earlier lines not shown, {:.1} MB in total ...]\n{}",
        text[..start].lines().count(),
        text.len() as f64 / 1_048_576.0,
        &text[start..]
    )
}



/// Every workflow the repository has, for the run-workflow picker.
pub fn ci_workflows(path: PathBuf) -> async_channel::Receiver<Result<Vec<Workflow>, String>> {
    spawn(move || Gh::new(path).workflows().map_err(|e| e.to_string()))
}

/// What one workflow says about being run by hand.
pub fn ci_dispatch_inputs(
    path: PathBuf,
    workflow_id: u64,
) -> async_channel::Receiver<(u64, Result<Dispatch, String>)> {
    spawn(move || {
        let result = Gh::new(path).workflow_dispatch(workflow_id).map_err(|e| e.to_string());
        (workflow_id, result)
    })
}

/// Ask GitHub to run a workflow, then wait for the run it created.
///
/// GitHub does not report which run a dispatch produced, so the newest run id
/// is noted first and the list is watched until a different one appears. Giving
/// up returns `None`: the dispatch still happened, and saying "started, but I
/// lost track of it" beats claiming it failed.
pub fn ci_dispatch(
    path: PathBuf,
    workflow_id: u64,
    git_ref: String,
    inputs: Vec<(String, String)>,
) -> async_channel::Receiver<Result<Option<Run>, String>> {
    spawn(move || {
        let gh = Gh::new(path);
        let before = gh.latest_run_id(workflow_id).unwrap_or(None);
        gh.dispatch(workflow_id, &git_ref, &inputs).map_err(|e| e.to_string())?;

        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(1500));
            let Ok(Some(id)) = gh.latest_run_id(workflow_id) else { continue };
            if Some(id) == before {
                continue;
            }
            if let Ok(snapshot) = gh.snapshot(id) {
                return Ok(Some(snapshot.run));
            }
        }
        Ok(None)
    })
}

// ---- which account a repository belongs to -------------------------------

/// Everything the settings dialog needs: what the repository is acting as now,
/// the keys on this machine, and the accounts gh knows.
pub struct RepoAccount {
    pub current: Effective,
    pub keys: Vec<SshKey>,
    pub accounts: Vec<String>,
}

pub fn repo_account(path: PathBuf) -> async_channel::Receiver<RepoAccount> {
    spawn(move || {
        let git = gg_core::Git::new(&path);
        RepoAccount {
            current: identity::read(&git),
            keys: identity::ssh_keys(),
            // Reading gh's accounts spawns gh, which is why this is off the
            // main thread with the rest.
            accounts: Gh::new(&path).accounts(),
        }
    })
}

pub fn set_repo_account(
    path: PathBuf,
    wanted: Identity,
) -> async_channel::Receiver<Result<(), String>> {
    spawn(move || {
        identity::apply(&gg_core::Git::new(&path), &wanted).map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::{strip_job_column, tail};

    #[test]
    fn the_job_name_column_is_removed() {
        let raw = "deploy\tSSH\t2026-08-22T15:57:48Z ok\ndeploy\tSSH\t2026-08-22T15:57:49Z done\n";
        assert_eq!(
            strip_job_column(raw, "deploy"),
            "SSH\t2026-08-22T15:57:48Z ok\nSSH\t2026-08-22T15:57:49Z done\n"
        );
    }

    #[test]
    fn a_line_that_is_not_prefixed_survives_untouched() {
        // Log text of its own that happens to contain tabs must not be eaten.
        let raw = "deploy\treal line\nnot the job\tkeep me\n";
        assert_eq!(strip_job_column(raw, "deploy"), "real line\nnot the job\tkeep me\n");
    }

    #[test]
    fn an_unnamed_job_leaves_the_log_alone() {
        assert_eq!(strip_job_column("a\tb\n", ""), "a\tb\n");
    }

    #[test]
    fn a_short_log_is_left_alone() {
        assert_eq!(tail("one\ntwo\n", 1024), "one\ntwo\n");
    }

    #[test]
    fn a_long_log_keeps_its_end_and_says_so() {
        let text: String = (0..2000).map(|i| format!("line {i}\n")).collect();
        let out = tail(&text, 200);

        assert!(out.len() < 400, "kept {} bytes", out.len());
        assert!(out.ends_with("line 1999\n"), "the end is what matters");
        assert!(out.starts_with("[..."), "and the reader is told what is missing");
        // Never split a line in half.
        assert!(out.lines().nth(1).is_some_and(|l| l.starts_with("line ")));
    }
}
