//! Everything that writes to the repository.
//!
//! Each variant knows three things: the git command it becomes, how to describe
//! itself to the user, and whether it can lose work. Keeping all of that in one
//! place — and out of the UI — means the confirmation prompts cannot drift away
//! from what is actually about to run, and the whole set is testable against a
//! real repository without a display server.

use crate::git::{Git, GitError};
use crate::model::Oid;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResetMode {
    /// Move the branch; keep the index and working tree.
    Soft,
    /// Move the branch and reset the index; keep the working tree.
    Mixed,
    /// Move the branch and throw away everything not committed.
    Hard,
}

impl ResetMode {
    fn flag(self) -> &'static str {
        match self {
            ResetMode::Soft => "--soft",
            ResetMode::Mixed => "--mixed",
            ResetMode::Hard => "--hard",
        }
    }
}

/// A multi-step operation the repository can be in the middle of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Continue,
    Skip,
    Abort,
}

impl Step {
    fn flag(self) -> &'static str {
        match self {
            Step::Continue => "--continue",
            Step::Skip => "--skip",
            Step::Abort => "--abort",
        }
    }
}

#[derive(Clone, Debug)]
pub enum GitAction {
    Checkout { target: String },
    CheckoutDetached { commit: Oid },
    /// Create a local branch tracking a remote one, then check it out.
    CheckoutRemote { remote_branch: String, local: String },
    /// `at` is any revision: an object id, or a ref such as `develop`.
    CreateBranch { name: String, at: String, checkout: bool },
    RenameBranch { from: String, to: String },
    /// `force` uses `-D`, which discards commits that are not merged anywhere.
    DeleteBranch { name: String, force: bool },
    DeleteRemoteBranch { remote: String, branch: String },

    Merge { source: String, no_ff: bool, squash: bool },
    Rebase { onto: String },
    CherryPick { commit: Oid, no_commit: bool },
    Revert { commit: Oid, no_commit: bool },
    /// `target` is any revision: an object id, or a ref such as
    /// `origin/develop`. Keeping it textual lets the confirmation name what the
    /// user actually picked.
    Reset { target: String, mode: ResetMode },
    /// Move a branch that is *not* checked out onto another revision, without
    /// touching the working tree.
    ForceBranch { name: String, to: String },
    /// Replay the current branch without one commit.
    DropCommit { commit: Oid },

    CreateTag { name: String, at: String, message: Option<String> },
    DeleteTag { name: String },
    PushTag { remote: String, name: String },

    StashPush { message: Option<String>, include_untracked: bool },
    StashApply { selector: String },
    StashPop { selector: String },
    StashDrop { selector: String },
    StashBranch { selector: String, name: String },

    /// Stage specific paths.
    StagePaths { paths: Vec<String> },
    /// Stage everything, including files git is not tracking yet.
    StageAll,
    /// Take paths back out of the index, leaving the working tree alone.
    UnstagePaths { paths: Vec<String> },
    /// Throw away working-tree changes to paths.
    DiscardPaths { paths: Vec<String> },
    Commit { message: String, amend: bool },

    ResetUncommitted { mode: ResetMode },
    CleanUntracked { directories: bool },

    Fetch {
        /// `None` fetches from every remote.
        remote: Option<String>,
        /// Delete remote-tracking branches whose upstream is gone.
        prune: bool,
        /// Delete local tags that are gone from the remote as well.
        prune_tags: bool,
    },
    Pull { remote: String, branch: String, rebase: bool, ff_only: bool },
    Push {
        remote: String,
        /// The local branch being sent.
        branch: String,
        /// The branch to write on the remote. `None` means the same name.
        remote_branch: Option<String>,
        set_upstream: bool,
        force_with_lease: bool,
        /// Send tags along with the branch.
        tags: bool,
    },

    /// Check out a revision into a second working directory.
    WorktreeAdd { path: String, at: String, new_branch: Option<String> },
    WorktreeRemove { path: String, force: bool },
    /// Forget worktrees whose directories are gone.
    WorktreePrune,

    /// Begin a bisect between a known-bad and a known-good revision.
    BisectStart { bad: String, good: String },
    /// Mark the commit currently checked out.
    BisectMark { good: bool },
    /// This commit cannot be tested; try another.
    BisectSkip,
    /// Stop bisecting and go back where we started.
    BisectReset,

    /// Write one patch file per commit in a range.
    FormatPatch { range: String, output_dir: String },
    /// Apply a mailbox of patches produced by format-patch.
    ApplyMailbox { file: String, three_way: bool },
    /// Export a revision as an archive.
    Archive { rev: String, output: String, format: String },

    /// Repack and prune. Slow, and worth doing rarely.
    GarbageCollect { aggressive: bool },

    /// Replay commits with a hand-written todo list.
    ///
    /// `todo_path` is a file the caller has already written. git is pointed at
    /// it through `GIT_SEQUENCE_EDITOR`, which is how a graphical tool drives
    /// an interactive rebase without ever opening an editor.
    InteractiveRebase { onto: String, todo_path: String },

    /// Check out a submodule at the commit the superproject records.
    /// `path` of `None` means every submodule.
    SubmoduleUpdate { path: Option<String>, init: bool },

    /// `git <verb> --continue|--skip|--abort`
    Sequence { verb: String, step: Step },
}

/// Shown before anything that can lose work.
#[derive(Clone, Debug)]
pub struct Confirmation {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    /// Styles the button as destructive and makes the user reach for it.
    pub destructive: bool,
}

impl GitAction {
    /// The exact command line this becomes. Also what the error dialog shows,
    /// so the user can rerun it in a terminal.
    pub fn args(&self) -> Vec<String> {
        let s = |v: &str| v.to_string();
        match self {
            GitAction::Checkout { target } => vec![s("checkout"), target.clone()],
            GitAction::CheckoutDetached { commit } => {
                vec![s("checkout"), s("--detach"), commit.to_hex()]
            }
            GitAction::CheckoutRemote { remote_branch, local } => {
                vec![s("checkout"), s("-b"), local.clone(), s("--track"), remote_branch.clone()]
            }
            GitAction::CreateBranch { name, at, checkout } => {
                if *checkout {
                    vec![s("checkout"), s("-b"), name.clone(), at.clone()]
                } else {
                    vec![s("branch"), name.clone(), at.clone()]
                }
            }
            GitAction::RenameBranch { from, to } => {
                vec![s("branch"), s("-m"), from.clone(), to.clone()]
            }
            GitAction::DeleteBranch { name, force } => {
                vec![s("branch"), s(if *force { "-D" } else { "-d" }), name.clone()]
            }
            GitAction::DeleteRemoteBranch { remote, branch } => {
                vec![s("push"), remote.clone(), s("--delete"), branch.clone()]
            }

            GitAction::Merge { source, no_ff, squash } => {
                let mut a = vec![s("merge")];
                if *squash {
                    a.push(s("--squash"));
                } else if *no_ff {
                    a.push(s("--no-ff"));
                }
                a.push(source.clone());
                a
            }
            GitAction::Rebase { onto } => vec![s("rebase"), onto.clone()],
            GitAction::CherryPick { commit, no_commit } => {
                let mut a = vec![s("cherry-pick")];
                if *no_commit {
                    a.push(s("--no-commit"));
                }
                a.push(commit.to_hex());
                a
            }
            GitAction::Revert { commit, no_commit } => {
                let mut a = vec![s("revert")];
                if *no_commit {
                    a.push(s("--no-commit"));
                }
                a.push(commit.to_hex());
                a
            }
            GitAction::Reset { target, mode } => {
                vec![s("reset"), s(mode.flag()), target.clone()]
            }
            GitAction::ForceBranch { name, to } => {
                vec![s("branch"), s("--force"), name.clone(), to.clone()]
            }
            // Replaying everything after the commit onto its parent is what
            // removes it while keeping its descendants.
            GitAction::DropCommit { commit } => vec![
                s("rebase"),
                s("--onto"),
                format!("{}^", commit.to_hex()),
                commit.to_hex(),
            ],

            GitAction::CreateTag { name, at, message } => match message {
                Some(m) => vec![s("tag"), s("-a"), name.clone(), s("-m"), m.clone(), at.clone()],
                None => vec![s("tag"), name.clone(), at.clone()],
            },
            GitAction::DeleteTag { name } => vec![s("tag"), s("-d"), name.clone()],
            GitAction::PushTag { remote, name } => {
                vec![s("push"), remote.clone(), format!("refs/tags/{name}")]
            }

            GitAction::StashPush { message, include_untracked } => {
                let mut a = vec![s("stash"), s("push")];
                if *include_untracked {
                    a.push(s("--include-untracked"));
                }
                if let Some(m) = message {
                    a.push(s("-m"));
                    a.push(m.clone());
                }
                a
            }
            GitAction::StashApply { selector } => vec![s("stash"), s("apply"), selector.clone()],
            GitAction::StashPop { selector } => vec![s("stash"), s("pop"), selector.clone()],
            GitAction::StashDrop { selector } => vec![s("stash"), s("drop"), selector.clone()],
            GitAction::StashBranch { selector, name } => {
                vec![s("stash"), s("branch"), name.clone(), selector.clone()]
            }

            GitAction::StagePaths { paths } => {
                let mut a = vec![s("add"), s("--")];
                a.extend(paths.iter().cloned());
                a
            }
            // `-A` rather than `-u`, so a file that has never been committed is
            // included; that is what "stage everything" means to anybody who is
            // not thinking about git's index.
            GitAction::StageAll => vec![s("add"), s("-A")],
            GitAction::UnstagePaths { paths } => {
                let mut a = vec![s("restore"), s("--staged"), s("--")];
                a.extend(paths.iter().cloned());
                a
            }
            GitAction::DiscardPaths { paths } => {
                let mut a = vec![s("restore"), s("--worktree"), s("--")];
                a.extend(paths.iter().cloned());
                a
            }
            GitAction::Commit { message, amend } => {
                let mut a = vec![s("commit")];
                if *amend {
                    a.push(s("--amend"));
                }
                a.push(s("-m"));
                a.push(message.clone());
                a
            }

            GitAction::ResetUncommitted { mode } => vec![s("reset"), s(mode.flag()), s("HEAD")],
            GitAction::CleanUntracked { directories } => {
                vec![s("clean"), s(if *directories { "-fd" } else { "-f" })]
            }

            GitAction::Fetch { remote, prune, prune_tags } => {
                let mut a = vec![s("fetch")];
                match remote {
                    Some(r) => a.push(r.clone()),
                    None => a.push(s("--all")),
                }
                if *prune {
                    a.push(s("--prune"));
                }
                if *prune_tags {
                    // Implies --prune, but stating both keeps the command
                    // readable in the error dialog.
                    a.push(s("--prune-tags"));
                }
                a
            }
            GitAction::Pull { remote, branch, rebase, ff_only } => {
                let mut a = vec![s("pull")];
                if *rebase {
                    a.push(s("--rebase"));
                } else if *ff_only {
                    // Refuse rather than create a merge the user did not ask for.
                    a.push(s("--ff-only"));
                }
                a.push(remote.clone());
                a.push(branch.clone());
                a
            }
            GitAction::Push { remote, branch, remote_branch, set_upstream, force_with_lease, tags } => {
                let mut a = vec![s("push")];
                if *set_upstream {
                    a.push(s("--set-upstream"));
                }
                if *force_with_lease {
                    // Never plain --force: this refuses if someone else pushed
                    // in the meantime, which is the whole difference between a
                    // force push and losing a colleague's work.
                    a.push(s("--force-with-lease"));
                }
                if *tags {
                    a.push(s("--follow-tags"));
                }
                a.push(remote.clone());
                // An explicit refspec only when the names differ; `branch` alone
                // reads better in the error dialog and does the same thing.
                match remote_branch {
                    Some(target) if target != branch => {
                        a.push(format!("{branch}:{target}"))
                    }
                    _ => a.push(branch.clone()),
                }
                a
            }

            GitAction::WorktreeAdd { path, at, new_branch } => {
                let mut a = vec![s("worktree"), s("add")];
                if let Some(branch) = new_branch {
                    a.push(s("-b"));
                    a.push(branch.clone());
                }
                a.push(path.clone());
                a.push(at.clone());
                a
            }
            GitAction::WorktreeRemove { path, force } => {
                let mut a = vec![s("worktree"), s("remove")];
                if *force {
                    a.push(s("--force"));
                }
                a.push(path.clone());
                a
            }
            GitAction::WorktreePrune => vec![s("worktree"), s("prune")],

            GitAction::BisectStart { bad, good } => {
                vec![s("bisect"), s("start"), bad.clone(), good.clone()]
            }
            GitAction::BisectMark { good } => {
                vec![s("bisect"), s(if *good { "good" } else { "bad" })]
            }
            GitAction::BisectSkip => vec![s("bisect"), s("skip")],
            GitAction::BisectReset => vec![s("bisect"), s("reset")],

            GitAction::FormatPatch { range, output_dir } => {
                vec![s("format-patch"), s("-o"), output_dir.clone(), range.clone()]
            }
            GitAction::ApplyMailbox { file, three_way } => {
                let mut a = vec![s("am")];
                if *three_way {
                    // Falls back to a three-way merge when the patch does not
                    // apply cleanly, which is usually what is wanted.
                    a.push(s("--3way"));
                }
                a.push(file.clone());
                a
            }
            GitAction::Archive { rev, output, format } => vec![
                s("archive"),
                format!("--format={format}"),
                s("-o"),
                output.clone(),
                rev.clone(),
            ],

            GitAction::GarbageCollect { aggressive } => {
                let mut a = vec![s("gc")];
                if *aggressive {
                    a.push(s("--aggressive"));
                }
                a.push(s("--prune=now"));
                a
            }

            GitAction::InteractiveRebase { onto, .. } => {
                vec![s("rebase"), s("--interactive"), onto.clone()]
            }
            GitAction::SubmoduleUpdate { path, init } => {
                let mut a = vec![s("submodule"), s("update")];
                if *init {
                    a.push(s("--init"));
                }
                if let Some(path) = path {
                    a.push(s("--"));
                    a.push(path.clone());
                }
                a
            }

            GitAction::Sequence { verb, step } => vec![verb.clone(), s(step.flag())],
        }
    }

    /// Short present-tense description for the progress line.
    pub fn describe(&self) -> String {
        match self {
            GitAction::Checkout { target } => format!("Checking out {target}"),
            GitAction::CheckoutDetached { commit } => {
                format!("Checking out {}", commit.short(7))
            }
            GitAction::CheckoutRemote { local, .. } => format!("Checking out {local}"),
            GitAction::CreateBranch { name, .. } => format!("Creating branch {name}"),
            GitAction::RenameBranch { from, to } => format!("Renaming {from} to {to}"),
            GitAction::DeleteBranch { name, .. } => format!("Deleting branch {name}"),
            GitAction::DeleteRemoteBranch { remote, branch } => {
                format!("Deleting {remote}/{branch}")
            }
            GitAction::Merge { source, .. } => format!("Merging {source}"),
            GitAction::Rebase { onto } => format!("Rebasing onto {onto}"),
            GitAction::CherryPick { commit, .. } => {
                format!("Cherry-picking {}", commit.short(7))
            }
            GitAction::Revert { commit, .. } => format!("Reverting {}", commit.short(7)),
            GitAction::Reset { target, mode } => {
                format!(
                    "Resetting ({}) to {}",
                    mode.flag().trim_start_matches("--"),
                    short_rev(target)
                )
            }
            GitAction::ForceBranch { name, to } => format!("Moving {name} to {to}"),
            GitAction::DropCommit { commit } => format!("Dropping {}", commit.short(7)),
            GitAction::CreateTag { name, .. } => format!("Creating tag {name}"),
            GitAction::DeleteTag { name } => format!("Deleting tag {name}"),
            GitAction::PushTag { name, remote } => format!("Pushing tag {name} to {remote}"),
            GitAction::StashPush { .. } => "Stashing changes".into(),
            GitAction::StashApply { selector } => format!("Applying {selector}"),
            GitAction::StashPop { selector } => format!("Popping {selector}"),
            GitAction::StashDrop { selector } => format!("Dropping {selector}"),
            GitAction::StashBranch { name, .. } => format!("Creating branch {name} from stash"),
            GitAction::StagePaths { paths } => format!("Staging {}", count_files(paths.len())),
            GitAction::StageAll => "Staging everything".into(),
            GitAction::UnstagePaths { paths } => {
                format!("Unstaging {}", count_files(paths.len()))
            }
            GitAction::DiscardPaths { paths } => {
                format!("Discarding {}", count_files(paths.len()))
            }
            GitAction::Commit { amend: true, .. } => "Amending the last commit".into(),
            GitAction::Commit { .. } => "Committing".into(),

            GitAction::ResetUncommitted { .. } => "Resetting uncommitted changes".into(),
            GitAction::CleanUntracked { .. } => "Removing untracked files".into(),
            GitAction::Fetch { remote: Some(remote), prune: false, .. } => {
                format!("Fetching from {remote}")
            }
            GitAction::Fetch { remote: Some(remote), .. } => {
                format!("Fetching from {remote} and pruning")
            }
            GitAction::Fetch { prune: false, .. } => "Fetching from all remotes".into(),
            GitAction::Fetch { prune_tags: true, .. } => {
                "Fetching and pruning branches and tags".into()
            }
            GitAction::Fetch { .. } => "Fetching and pruning".into(),
            GitAction::Pull { .. } => "Pulling".into(),
            GitAction::Push { .. } => "Pushing".into(),
            GitAction::WorktreeAdd { path, .. } => format!("Creating a working tree at {path}"),
            GitAction::WorktreeRemove { path, .. } => format!("Removing the working tree {path}"),
            GitAction::WorktreePrune => "Pruning stale working trees".into(),
            GitAction::BisectStart { .. } => "Starting a bisect".into(),
            GitAction::BisectMark { good: true } => "Marking this commit good".into(),
            GitAction::BisectMark { good: false } => "Marking this commit bad".into(),
            GitAction::BisectSkip => "Skipping this commit".into(),
            GitAction::BisectReset => "Ending the bisect".into(),
            GitAction::FormatPatch { range, .. } => format!("Writing patches for {range}"),
            GitAction::ApplyMailbox { file, .. } => format!("Applying {file}"),
            GitAction::Archive { rev, .. } => format!("Archiving {rev}"),
            GitAction::GarbageCollect { .. } => "Repacking the repository".into(),
            GitAction::InteractiveRebase { onto, .. } => format!("Rewriting onto {onto}"),
            GitAction::SubmoduleUpdate { path: Some(path), .. } => {
                format!("Updating submodule {path}")
            }
            GitAction::SubmoduleUpdate { path: None, .. } => "Updating submodules".into(),
            GitAction::Sequence { verb, step } => {
                format!("{} {}", verb, step.flag().trim_start_matches("--"))
            }
        }
    }

    /// `Some` when the action can destroy work the user cannot get back from the
    /// UI. Anything reachable again through the reflog is deliberately *not*
    /// listed: prompting for everything trains people to click through prompts.
    pub fn confirmation(&self) -> Option<Confirmation> {
        match self {
            GitAction::Reset { target, mode: ResetMode::Hard } => Some(Confirmation {
                title: "Discard all uncommitted changes?".into(),
                body: format!(
                    "The current branch will be reset to {}, and every change in the \
                     working tree and the index will be thrown away. Commits that only \
                     existed on this branch will be left unreachable. This cannot be undone.",
                    short_rev(target)
                ),
                confirm_label: "Reset and Discard".into(),
                destructive: true,
            }),
            GitAction::ForceBranch { name, to } => Some(Confirmation {
                title: format!("Move {name} to {to}?"),
                body: format!(
                    "{name} will point at {to}. Any commit that was only on {name} \
                     becomes unreachable. Your working tree is not touched, because \
                     {name} is not the branch you have checked out."
                ),
                confirm_label: "Move Branch".into(),
                destructive: true,
            }),
            GitAction::ResetUncommitted { mode: ResetMode::Hard } => Some(Confirmation {
                title: "Discard all uncommitted changes?".into(),
                body: "Every change in the working tree and the index will be thrown away. \
                       This cannot be undone."
                    .into(),
                confirm_label: "Discard".into(),
                destructive: true,
            }),
            GitAction::CleanUntracked { .. } => Some(Confirmation {
                title: "Delete untracked files?".into(),
                body: "Files that git is not tracking will be deleted from disk. They are \
                       not in any commit, so this cannot be undone."
                    .into(),
                confirm_label: "Delete Files".into(),
                destructive: true,
            }),
            GitAction::DeleteBranch { name, force: true } => Some(Confirmation {
                title: format!("Delete branch {name}?"),
                body: "This branch has commits that are not merged anywhere else. Deleting \
                       it leaves them unreachable."
                    .into(),
                confirm_label: "Delete Branch".into(),
                destructive: true,
            }),
            GitAction::DeleteRemoteBranch { remote, branch } => Some(Confirmation {
                title: format!("Delete {branch} on {remote}?"),
                body: "The branch will be deleted on the remote, for everybody.".into(),
                confirm_label: "Delete on Remote".into(),
                destructive: true,
            }),
            GitAction::DropCommit { commit } => Some(Confirmation {
                title: format!("Drop commit {}?", commit.short(7)),
                body: "The current branch will be rebuilt without this commit. Later commits \
                       are rewritten, so anyone who already has them will need to reconcile."
                    .into(),
                confirm_label: "Drop Commit".into(),
                destructive: true,
            }),
            GitAction::DiscardPaths { paths } => Some(Confirmation {
                title: match paths.as_slice() {
                    [one] => format!("Discard changes to {one}?"),
                    many => format!("Discard changes to {} files?", many.len()),
                },
                body: "The working tree goes back to what is committed. Changes that were \
                       never committed cannot be recovered."
                    .into(),
                confirm_label: "Discard".into(),
                destructive: true,
            }),
            GitAction::Commit { amend: true, .. } => Some(Confirmation {
                title: "Amend the last commit?".into(),
                body: "The previous commit is replaced by a new one. If it has already been \
                       pushed, anyone who has it will need to reconcile."
                    .into(),
                confirm_label: "Amend".into(),
                destructive: false,
            }),
            GitAction::Fetch { prune_tags: true, .. } => Some(Confirmation {
                title: "Fetch and prune tags?".into(),
                body: "Remote-tracking branches and tags that no longer exist on the remote \
                       will be deleted locally. A tag that only ever existed here goes too."
                    .into(),
                confirm_label: "Fetch and Prune".into(),
                destructive: true,
            }),
            GitAction::StashDrop { selector } => Some(Confirmation {
                title: format!("Drop {selector}?"),
                body: "The stashed changes will be deleted.".into(),
                confirm_label: "Drop Stash".into(),
                destructive: true,
            }),
            GitAction::Push { force_with_lease: true, remote, branch, .. } => {
                Some(Confirmation {
                    title: format!("Force-push {branch} to {remote}?"),
                    body: "This overwrites the branch on the remote. It will be refused if \
                           somebody else has pushed since you last fetched."
                        .into(),
                    confirm_label: "Force Push".into(),
                    destructive: true,
                })
            }
            GitAction::WorktreeRemove { path, force: true } => Some(Confirmation {
                title: format!("Remove {path} anyway?"),
                body: "That working tree has changes that are not committed. Removing it \
                       deletes them."
                    .into(),
                confirm_label: "Remove".into(),
                destructive: true,
            }),
            GitAction::InteractiveRebase { onto, .. } => Some(Confirmation {
                title: "Rewrite these commits?".into(),
                body: format!(
                    "The branch will be rebuilt on {onto} following the plan you set. Every \
                     commit after that point gets a new identity, so anyone who already has \
                     them will need to reconcile."
                ),
                confirm_label: "Rewrite".into(),
                destructive: true,
            }),
            GitAction::Sequence { verb, step: Step::Abort } => Some(Confirmation {
                title: format!("Abort the {verb}?"),
                body: "The repository goes back to where it was before the operation \
                       started, and any conflict resolution done so far is lost."
                    .into(),
                confirm_label: "Abort".into(),
                destructive: true,
            }),
            _ => None,
        }
    }

    /// Extra environment for this action.
    ///
    /// Only the interactive rebase needs any: git would otherwise open the
    /// user's editor and wait, which in a graphical application means hanging
    /// with no explanation.
    pub fn env(&self) -> Vec<(String, String)> {
        match self {
            GitAction::InteractiveRebase { todo_path, .. } => vec![
                // git runs this as `<editor> <todo file>`, so `cp <ours>`
                // becomes `cp <ours> <todo file>` and overwrites the plan.
                ("GIT_SEQUENCE_EDITOR".into(), format!("cp {}", shell_quote(todo_path))),
                // Squashes ask for a combined message; accepting the default
                // keeps the rebase from stopping on something the dialog has
                // already decided.
                ("GIT_EDITOR".into(), "true".into()),
            ],
            _ => Vec::new(),
        }
    }

    /// True when the working tree must be clean first. Used to explain a refusal
    /// before git has to.
    pub fn needs_clean_tree(&self) -> bool {
        matches!(
            self,
            GitAction::Rebase { .. }
                | GitAction::InteractiveRebase { .. }
                | GitAction::DropCommit { .. }
                | GitAction::Merge { .. }
                | GitAction::CherryPick { no_commit: false, .. }
                | GitAction::Revert { no_commit: false, .. }
        )
    }
}

fn count_files(n: usize) -> String {
    if n == 1 { "1 file".to_string() } else { format!("{n} files") }
}

/// Abbreviate a revision for display, but only when it really is a hash. A ref
/// name is far more informative than the object it happens to point at.
fn short_rev(rev: &str) -> String {
    let looks_like_hash = rev.len() >= 40 && rev.bytes().all(|b| b.is_ascii_hexdigit());
    if looks_like_hash { rev[..7].to_string() } else { rev.to_string() }
}

/// What git said. Both streams are kept: git puts plenty of useful output on
/// stderr even when it succeeds.
#[derive(Clone, Debug)]
pub struct ActionOutput {
    pub stdout: String,
    pub stderr: String,
}

impl ActionOutput {
    /// Everything git printed, for the results dialog.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for part in [self.stderr.trim_end(), self.stdout.trim_end()] {
            if !part.is_empty() {
                if !s.is_empty() {
                    s.push('\n');
                }
                s.push_str(part);
            }
        }
        s
    }
}

/// Wrap a path so a shell will treat it as one word.
fn shell_quote(path: &str) -> String {
    if path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)) {
        return path.to_string();
    }
    format!("'{}'", path.replace('\'', r"'\''"))
}

/// Run an action. Errors carry git's own stderr verbatim.
pub fn run(git: &Git, action: &GitAction) -> Result<ActionOutput, GitError> {
    let args = action.args();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut command = git.command(&argv);
    for (key, value) in action.env() {
        command.env(key, value);
    }
    let out = command.output().map_err(|source| GitError::Spawn {
        command: format!("git {}", args.join(" ")),
        source,
    })?;

    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        return Err(GitError::Failed {
            command: format!("git {}", args.join(" ")),
            code: out.status.code(),
            stderr: if stderr.trim().is_empty() { stdout } else { stderr },
        });
    }
    Ok(ActionOutput { stdout, stderr })
}
