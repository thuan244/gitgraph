//! Write operations, run against a real repository and checked with real git.
//!
//! Anything that changes a repository is worth testing for real: a wrong flag
//! here loses somebody's work, and no amount of unit-testing the argument
//! vector proves that git does what the name of the action claims.

use std::path::PathBuf;
use std::process::Command;

use gg_core::git::actions::{self, GitAction, ResetMode, Step};
use gg_core::model::Oid;
use gg_core::{Git, Repo};

/// A throwaway repository that cleans up after itself.
struct Sandbox {
    dir: PathBuf,
    repo: Repo,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("nwgg-tests")
            .join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create sandbox");

        let raw = Git::new(&dir);
        raw.text(&["init", "-q", "-b", "main"]).expect("git init");
        raw.text(&["config", "user.email", "test@example.invalid"]).unwrap();
        raw.text(&["config", "user.name", "Test"]).unwrap();
        raw.text(&["config", "commit.gpgsign", "false"]).unwrap();

        let sandbox = Sandbox { repo: Repo::discover(&dir).expect("discover"), dir };
        sandbox.write("a.txt", "one\n");
        sandbox.commit_all("first");
        sandbox
    }

    fn write(&self, name: &str, contents: &str) {
        std::fs::write(self.dir.join(name), contents).expect("write file");
    }

    fn git(&self, args: &[&str]) -> String {
        self.repo.git.text(args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    fn commit_all(&self, message: &str) -> Oid {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.head()
    }

    fn head(&self) -> Oid {
        Oid::parse(&self.git(&["rev-parse", "HEAD"])).expect("head oid")
    }

    fn run(&self, action: GitAction) -> String {
        match actions::run(&self.repo.git, &action) {
            Ok(out) => out.text(),
            Err(e) => panic!("{}: {e}", action.describe()),
        }
    }

    fn subjects(&self) -> Vec<String> {
        self.git(&["log", "--format=%s"]).lines().map(str::to_string).collect()
    }

    fn branches(&self) -> Vec<String> {
        self.git(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn create_and_checkout_a_branch() {
    let s = Sandbox::new("branch");
    let at = s.head();

    s.run(GitAction::CreateBranch { name: "feature".into(), at: at.to_hex(), checkout: false });
    assert!(s.branches().contains(&"feature".to_string()));
    assert_eq!(s.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main", "creating must not switch");

    s.run(GitAction::Checkout { target: "feature".into() });
    assert_eq!(s.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "feature");

    s.run(GitAction::RenameBranch { from: "feature".into(), to: "topic".into() });
    assert!(s.branches().contains(&"topic".to_string()));
    assert!(!s.branches().contains(&"feature".to_string()));
}

#[test]
fn merge_brings_the_other_branch_in() {
    let s = Sandbox::new("merge");
    let base = s.head();
    s.run(GitAction::CreateBranch { name: "side".into(), at: base.to_hex(), checkout: true });
    s.write("b.txt", "side\n");
    s.commit_all("side work");

    s.run(GitAction::Checkout { target: "main".into() });
    s.run(GitAction::Merge { source: "side".into(), no_ff: true, squash: false });

    assert!(s.subjects().contains(&"side work".to_string()));
    assert_eq!(s.git(&["rev-list", "--merges", "--count", "HEAD"]), "1", "--no-ff must merge");
}

#[test]
fn cherry_pick_copies_one_commit() {
    let s = Sandbox::new("cherry");
    let base = s.head();
    s.run(GitAction::CreateBranch { name: "side".into(), at: base.to_hex(), checkout: true });
    s.write("b.txt", "side\n");
    let picked = s.commit_all("the interesting one");
    s.write("c.txt", "more\n");
    s.commit_all("not this one");

    s.run(GitAction::Checkout { target: "main".into() });
    s.run(GitAction::CherryPick { commit: picked, no_commit: false });

    let subjects = s.subjects();
    assert!(subjects.contains(&"the interesting one".to_string()));
    assert!(!subjects.contains(&"not this one".to_string()));
    assert!(s.dir.join("b.txt").exists());
}

#[test]
fn revert_undoes_a_commit_without_removing_it() {
    let s = Sandbox::new("revert");
    s.write("a.txt", "one\ntwo\n");
    let bad = s.commit_all("add a second line");

    s.run(GitAction::Revert { commit: bad, no_commit: false });

    assert_eq!(std::fs::read_to_string(s.dir.join("a.txt")).unwrap(), "one\n");
    // The original commit is still in history; that is the difference from drop.
    assert!(s.subjects().contains(&"add a second line".to_string()));
}

#[test]
fn reset_modes_differ_in_what_they_keep() {
    let s = Sandbox::new("reset");
    let first = s.head();
    s.write("a.txt", "one\ntwo\n");
    s.commit_all("second");

    s.run(GitAction::Reset { target: first.to_hex(), mode: ResetMode::Soft });
    assert_eq!(s.head(), first, "the branch moved back");
    // Soft keeps the change staged, so the file still has the new content.
    assert_eq!(std::fs::read_to_string(s.dir.join("a.txt")).unwrap(), "one\ntwo\n");
    assert!(!s.git(&["diff", "--cached", "--name-only"]).is_empty(), "still staged");

    s.run(GitAction::Reset { target: first.to_hex(), mode: ResetMode::Hard });
    assert_eq!(std::fs::read_to_string(s.dir.join("a.txt")).unwrap(), "one\n", "hard discards");
    assert!(s.git(&["status", "--porcelain"]).is_empty(), "tree is clean");
}

#[test]
fn drop_commit_removes_it_but_keeps_later_ones() {
    let s = Sandbox::new("drop");
    s.write("b.txt", "b\n");
    let unwanted = s.commit_all("unwanted");
    s.write("c.txt", "c\n");
    s.commit_all("wanted");

    s.run(GitAction::DropCommit { commit: unwanted });

    let subjects = s.subjects();
    assert!(!subjects.contains(&"unwanted".to_string()), "dropped: {subjects:?}");
    assert!(subjects.contains(&"wanted".to_string()), "later commit survived");
    assert!(!s.dir.join("b.txt").exists(), "its change is gone");
    assert!(s.dir.join("c.txt").exists(), "the later change is not");
}

#[test]
fn stash_round_trip() {
    let s = Sandbox::new("stash");
    s.write("a.txt", "modified\n");
    s.write("new.txt", "untracked\n");

    s.run(GitAction::StashPush { message: Some("wip".into()), include_untracked: true });
    assert!(s.git(&["status", "--porcelain"]).is_empty(), "stashing cleaned the tree");
    assert!(!s.dir.join("new.txt").exists(), "-u took the untracked file too");

    s.run(GitAction::StashPop { selector: "stash@{0}".into() });
    assert_eq!(std::fs::read_to_string(s.dir.join("a.txt")).unwrap(), "modified\n");
    assert!(s.dir.join("new.txt").exists());
    assert!(s.git(&["stash", "list"]).is_empty(), "pop removed the entry");
}

#[test]
fn tags_are_created_and_deleted() {
    let s = Sandbox::new("tag");
    let at = s.head();

    s.run(GitAction::CreateTag { name: "v1".into(), at: at.to_hex(), message: None });
    s.run(GitAction::CreateTag { name: "v2".into(), at: at.to_hex(), message: Some("annotated".into()) });
    let tags = s.git(&["tag"]);
    assert!(tags.contains("v1") && tags.contains("v2"));
    assert_eq!(s.git(&["cat-file", "-t", "v1"]), "commit", "lightweight");
    assert_eq!(s.git(&["cat-file", "-t", "v2"]), "tag", "annotated");

    s.run(GitAction::DeleteTag { name: "v1".into() });
    assert!(!s.git(&["tag"]).contains("v1"));
}

#[test]
fn clean_removes_only_untracked_files() {
    let s = Sandbox::new("clean");
    s.write("junk.txt", "junk\n");
    s.write("a.txt", "tracked but modified\n");

    s.run(GitAction::CleanUntracked { directories: true });

    assert!(!s.dir.join("junk.txt").exists(), "untracked file removed");
    assert_eq!(
        std::fs::read_to_string(s.dir.join("a.txt")).unwrap(),
        "tracked but modified\n",
        "a tracked file must not be touched by clean"
    );
}

#[test]
fn a_conflicting_merge_can_be_aborted() {
    let s = Sandbox::new("conflict");
    let base = s.head();

    s.run(GitAction::CreateBranch { name: "side".into(), at: base.to_hex(), checkout: true });
    s.write("a.txt", "side change\n");
    s.commit_all("side");

    s.run(GitAction::Checkout { target: "main".into() });
    s.write("a.txt", "main change\n");
    let before = s.commit_all("main");

    // The merge is expected to fail; that is the situation under test.
    let merge = actions::run(
        &s.repo.git,
        &GitAction::Merge { source: "side".into(), no_ff: false, squash: false },
    );
    assert!(merge.is_err(), "the merge should have conflicted");
    assert!(s.repo.in_progress().is_some(), "the repository reports the merge in progress");
    assert!(gg_core::git::status::read(&s.repo.git).unwrap().has_conflicts());

    s.run(GitAction::Sequence { verb: "merge".into(), step: Step::Abort });
    assert!(s.repo.in_progress().is_none(), "aborting cleared the state");
    assert_eq!(s.head(), before, "and put the branch back");
}

#[test]
fn a_failed_action_reports_what_git_said() {
    let s = Sandbox::new("error");
    let err = actions::run(
        &s.repo.git,
        &GitAction::Checkout { target: "no-such-branch".into() },
    )
    .expect_err("checking out a missing branch must fail");
    let text = err.to_string();
    // The message has to carry git's own words, because that is what the user
    // is shown and what they would search for.
    assert!(text.contains("no-such-branch"), "unhelpful error: {text}");
}

#[test]
fn destructive_actions_ask_first_and_safe_ones_do_not() {
    let at = Oid::parse("0123456789abcdef0123456789abcdef01234567").unwrap();

    for action in [
        GitAction::Reset { target: at.to_hex(), mode: ResetMode::Hard },
        GitAction::ForceBranch { name: "x".into(), to: "origin/x".into() },
        GitAction::CleanUntracked { directories: true },
        GitAction::DeleteBranch { name: "x".into(), force: true },
        GitAction::DropCommit { commit: at },
        GitAction::StashDrop { selector: "stash@{0}".into() },
        GitAction::DeleteRemoteBranch { remote: "origin".into(), branch: "x".into() },
    ] {
        assert!(action.confirmation().is_some(), "{} must confirm", action.describe());
    }

    for action in [
        GitAction::Checkout { target: "x".into() },
        GitAction::CreateBranch { name: "x".into(), at: at.to_hex(), checkout: false },
        GitAction::Reset { target: at.to_hex(), mode: ResetMode::Soft },
        GitAction::StashPush { message: None, include_untracked: false },
        GitAction::Fetch { remote: None, prune: true, prune_tags: false },
    ] {
        assert!(action.confirmation().is_none(), "{} must not nag", action.describe());
    }
}

#[test]
fn force_push_never_uses_plain_force() {
    let action = GitAction::Push {
        remote: "origin".into(),
        branch: "main".into(),
        remote_branch: None,
        set_upstream: false,
        force_with_lease: true,
        tags: false,
    };
    let args = action.args();
    assert!(args.contains(&"--force-with-lease".to_string()));
    assert!(!args.contains(&"--force".to_string()), "plain --force can erase a colleague's push");

    // A different name on the far end becomes a refspec, and the same name does
    // not — `git push origin main` reads better in an error than `main:main`.
    let renamed = GitAction::Push {
        remote: "origin".into(),
        branch: "topic".into(),
        remote_branch: Some("review/topic".into()),
        set_upstream: true,
        force_with_lease: false,
        tags: true,
    };
    let args = renamed.args();
    assert!(args.contains(&"topic:review/topic".to_string()), "{args:?}");
    assert!(args.contains(&"--set-upstream".to_string()));
    assert!(args.contains(&"--follow-tags".to_string()));

    let same = GitAction::Push {
        remote: "origin".into(),
        branch: "main".into(),
        remote_branch: Some("main".into()),
        set_upstream: false,
        force_with_lease: false,
        tags: false,
    };
    assert!(!same.args().iter().any(|a| a.contains(':')), "{:?}", same.args());

    // Pull offers three behaviours and they must not combine into nonsense.
    let rebase = GitAction::Pull {
        remote: "origin".into(),
        branch: "main".into(),
        rebase: true,
        ff_only: true,
    };
    let args = rebase.args();
    assert!(args.contains(&"--rebase".to_string()));
    assert!(!args.contains(&"--ff-only".to_string()), "--rebase already excludes it: {args:?}");
}

/// The situation that started this: a local branch already exists, and the user
/// wants it put back onto its remote counterpart.
#[test]
fn a_local_branch_can_be_reset_onto_its_remote() {
    let s = Sandbox::new("resetremote");
    let remote_dir = s.dir.with_extension("remote.git");
    let _ = std::fs::remove_dir_all(&remote_dir);
    Git::new(std::env::temp_dir())
        .text(&["init", "-q", "--bare", "-b", "main", &remote_dir.to_string_lossy()])
        .unwrap();
    s.git(&["remote", "add", "origin", &remote_dir.to_string_lossy()]);
    s.git(&["push", "-q", "-u", "origin", "main"]);

    // Diverge: one commit here that the remote does not have.
    s.write("local-only.txt", "mine
");
    s.commit_all("local only");
    s.git(&["fetch", "-q", "origin"]);
    let remote_tip = Oid::parse(&s.git(&["rev-parse", "origin/main"])).unwrap();
    assert_ne!(s.head(), remote_tip, "the branches really have diverged");

    // main is checked out, so this is the reset path.
    s.run(GitAction::Reset { target: "origin/main".into(), mode: ResetMode::Hard });

    assert_eq!(s.head(), remote_tip, "local main now matches the remote");
    assert!(!s.dir.join("local-only.txt").exists(), "the diverging change is gone");
    let _ = std::fs::remove_dir_all(&remote_dir);
}

/// The same intent, but for a branch that is not checked out: only the pointer
/// moves, and the working tree is left alone.
#[test]
fn force_branch_moves_a_pointer_without_touching_the_tree() {
    let s = Sandbox::new("forcebranch");
    let start = s.head();
    s.run(GitAction::CreateBranch { name: "topic".into(), at: start.to_hex(), checkout: false });

    s.write("on-main.txt", "main
");
    let ahead = s.commit_all("main moved on");
    s.write("dirty.txt", "uncommitted
");

    s.run(GitAction::ForceBranch { name: "topic".into(), to: "main".into() });

    let topic = Oid::parse(&s.git(&["rev-parse", "topic"])).unwrap();
    assert_eq!(topic, ahead, "topic now points where main does");
    assert_eq!(s.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main", "still on main");
    assert!(s.dir.join("dirty.txt").exists(), "an untracked file was left alone");
}

/// A revision keeps its name in the prompt; only a real hash is abbreviated.
#[test]
fn confirmations_name_the_revision_the_user_picked() {
    let by_ref = GitAction::Reset { target: "origin/develop".into(), mode: ResetMode::Hard };
    let body = by_ref.confirmation().expect("hard reset always confirms").body;
    assert!(body.contains("origin/develop"), "unhelpful: {body}");

    let hash = "0123456789abcdef0123456789abcdef01234567";
    let by_hash = GitAction::Reset { target: hash.into(), mode: ResetMode::Hard };
    let body = by_hash.confirmation().unwrap().body;
    assert!(body.contains("0123456"), "should show a short hash: {body}");
    assert!(!body.contains(hash), "should not show all forty characters: {body}");
}

#[test]
fn staging_moves_a_file_into_the_index_and_back() {
    let s = Sandbox::new("stage");
    s.write("a.txt", "changed\n");
    s.write("brand-new.txt", "new\n");

    // -A, not -u: a file git has never seen must be included too.
    s.run(GitAction::StageAll);
    let staged = s.git(&["diff", "--cached", "--name-only"]);
    assert!(staged.contains("a.txt"), "tracked change staged");
    assert!(staged.contains("brand-new.txt"), "untracked file staged as well");

    s.run(GitAction::UnstagePaths { paths: vec!["a.txt".into()] });
    assert!(!s.git(&["diff", "--cached", "--name-only"]).contains("a.txt"));
    // Unstaging must not touch the file on disk.
    assert_eq!(std::fs::read_to_string(s.dir.join("a.txt")).unwrap(), "changed\n");

    s.run(GitAction::StagePaths { paths: vec!["a.txt".into()] });
    assert!(s.git(&["diff", "--cached", "--name-only"]).contains("a.txt"));
}

#[test]
fn commit_records_only_what_is_staged() {
    let s = Sandbox::new("commit");
    s.write("staged.txt", "in\n");
    s.write("unstaged.txt", "out\n");
    s.run(GitAction::StagePaths { paths: vec!["staged.txt".into()] });

    s.run(GitAction::Commit { message: "only the staged one".into(), amend: false });

    assert_eq!(s.subjects().first().map(String::as_str), Some("only the staged one"));
    let files = s.git(&["show", "--name-only", "--format=", "HEAD"]);
    assert!(files.contains("staged.txt"));
    assert!(!files.contains("unstaged.txt"), "an unstaged file must stay out of the commit");
    assert!(s.git(&["status", "--porcelain"]).contains("unstaged.txt"), "and stay pending");
}

#[test]
fn amend_replaces_the_last_commit_rather_than_adding_one() {
    let s = Sandbox::new("amend");
    s.write("x.txt", "one\n");
    s.commit_all("first version");
    let before = s.git(&["rev-list", "--count", "HEAD"]);

    s.write("x.txt", "two\n");
    s.run(GitAction::StageAll);
    s.run(GitAction::Commit { message: "second version".into(), amend: true });

    assert_eq!(s.git(&["rev-list", "--count", "HEAD"]), before, "no new commit was added");
    assert_eq!(s.subjects().first().map(String::as_str), Some("second version"));
    assert!(!s.subjects().contains(&"first version".to_string()));
}

#[test]
fn committing_with_nothing_staged_fails_and_says_why() {
    let s = Sandbox::new("emptycommit");
    s.write("a.txt", "changed but not staged\n");

    let err = actions::run(
        &s.repo.git,
        &GitAction::Commit { message: "nothing here".into(), amend: false },
    )
    .expect_err("git refuses an empty commit");
    let text = err.to_string();
    assert!(
        text.contains("no changes added") || text.contains("nothing added") || text.contains("Changes not staged"),
        "the message should explain the refusal: {text}"
    );
}

#[test]
fn discarding_reverts_the_file_but_leaves_the_index() {
    let s = Sandbox::new("discard");
    s.write("a.txt", "committed\n");
    s.commit_all("baseline");
    s.write("a.txt", "unwanted edit\n");

    s.run(GitAction::DiscardPaths { paths: vec!["a.txt".into()] });

    assert_eq!(std::fs::read_to_string(s.dir.join("a.txt")).unwrap(), "committed\n");
    assert!(s.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn discarding_asks_first_but_staging_does_not() {
    assert!(
        GitAction::DiscardPaths { paths: vec!["a.txt".into()] }.confirmation().is_some(),
        "discarding destroys work"
    );
    assert!(GitAction::StageAll.confirmation().is_none());
    assert!(
        GitAction::Commit { message: "m".into(), amend: false }.confirmation().is_none(),
        "an ordinary commit is not destructive"
    );
    assert!(
        GitAction::Commit { message: "m".into(), amend: true }.confirmation().is_some(),
        "amending rewrites history that may already be shared"
    );
}

/// The working-tree listing has to say which side of the index each change is
/// on, or the commit dialog cannot show the user what is about to be committed.
#[test]
fn the_working_tree_listing_separates_staged_from_unstaged() {
    let s = Sandbox::new("stagedflags");
    s.write("tracked-staged.txt", "base\n");
    s.write("tracked-unstaged.txt", "base\n");
    s.write("both.txt", "base\n");
    s.commit_all("baseline");

    s.write("tracked-staged.txt", "staged edit\n");
    s.run(GitAction::StagePaths { paths: vec!["tracked-staged.txt".into()] });

    s.write("tracked-unstaged.txt", "working edit\n");

    // Staged once, then edited again: both sides are dirty.
    s.write("both.txt", "staged edit\n");
    s.run(GitAction::StagePaths { paths: vec!["both.txt".into()] });
    s.write("both.txt", "and edited again\n");

    s.write("brand-new.txt", "one\ntwo\n");

    let files = gg_core::git::diff::working_tree(&s.repo.git).expect("working tree listing");
    let find = |name: &str| {
        files
            .iter()
            .find(|f| f.path == name)
            .unwrap_or_else(|| panic!("{name} missing from {:?}", files.iter().map(|f| &f.path).collect::<Vec<_>>()))
    };

    let staged = find("tracked-staged.txt");
    assert!(staged.staged && !staged.unstaged, "staged only: {staged:?}");

    let unstaged = find("tracked-unstaged.txt");
    assert!(!unstaged.staged && unstaged.unstaged, "unstaged only: {unstaged:?}");

    let both = find("both.txt");
    assert!(both.staged && both.unstaged, "a file can be dirty on both sides: {both:?}");

    let new = find("brand-new.txt");
    assert!(!new.staged, "an untracked file is not staged");
    assert!(new.unstaged, "but it is pending");
    assert_eq!(new.kind, gg_core::model::ChangeKind::Added);
    // No HEAD to diff against, so it is counted as wholly new rather than binary.
    assert_eq!(new.insertions, Some(2), "line count for a new text file: {new:?}");
    assert_eq!(new.deletions, Some(0));
}

/// A file staged and then reverted on disk must not be reported as unstaged.
#[test]
fn staging_the_whole_tree_leaves_nothing_unstaged() {
    let s = Sandbox::new("stageall");
    s.write("a.txt", "edited\n");
    s.write("new.txt", "new\n");
    s.run(GitAction::StageAll);

    let files = gg_core::git::diff::working_tree(&s.repo.git).unwrap();
    assert_eq!(files.len(), 2, "{files:?}");
    for file in &files {
        assert!(file.staged, "{} should be staged: {file:?}", file.path);
        assert!(!file.unstaged, "{} should have nothing left pending", file.path);
    }
}

/// The fetch variants differ only in what they delete, so the flags matter.
#[test]
fn fetch_only_prunes_when_asked() {
    let plain = GitAction::Fetch { remote: None, prune: false, prune_tags: false };
    let args = plain.args();
    assert_eq!(args, ["fetch", "--all"], "a bare fetch must not delete anything");

    let pruned = GitAction::Fetch { remote: None, prune: true, prune_tags: false };
    assert_eq!(pruned.args(), ["fetch", "--all", "--prune"]);

    let tags = GitAction::Fetch { remote: None, prune: true, prune_tags: true };
    assert_eq!(tags.args(), ["fetch", "--all", "--prune", "--prune-tags"]);

    let one = GitAction::Fetch {
        remote: Some("upstream".into()),
        prune: true,
        prune_tags: false,
    };
    assert_eq!(one.args(), ["fetch", "upstream", "--prune"]);
    assert!(!one.args().contains(&"--all".to_string()), "naming a remote excludes the rest");

    // Pruning tags can delete a tag that exists only here, so it asks; the
    // others take nothing away that is not already gone upstream.
    assert!(tags.confirmation().is_some(), "pruning tags can delete local-only tags");
    assert!(plain.confirmation().is_none());
    assert!(pruned.confirmation().is_none());
}

/// Pruning really does remove a branch the remote has deleted.
#[test]
fn prune_removes_a_remote_tracking_branch_that_is_gone() {
    let s = Sandbox::new("prune");
    let remote_dir = s.dir.with_extension("remote.git");
    let _ = std::fs::remove_dir_all(&remote_dir);
    Git::new(std::env::temp_dir())
        .text(&["init", "-q", "--bare", "-b", "main", &remote_dir.to_string_lossy()])
        .unwrap();
    s.git(&["remote", "add", "origin", &remote_dir.to_string_lossy()]);
    s.git(&["push", "-q", "origin", "main"]);
    s.git(&["checkout", "-q", "-b", "doomed"]);
    s.git(&["push", "-q", "origin", "doomed"]);
    s.git(&["checkout", "-q", "main"]);
    s.git(&["fetch", "-q", "origin"]);
    assert!(s.git(&["branch", "-r"]).contains("origin/doomed"));

    // Somebody deletes it upstream.
    Git::new(&remote_dir).text(&["branch", "-D", "doomed"]).unwrap();

    // A plain fetch leaves the stale ref alone.
    s.run(GitAction::Fetch { remote: None, prune: false, prune_tags: false });
    assert!(
        s.git(&["branch", "-r"]).contains("origin/doomed"),
        "a bare fetch must not delete anything"
    );

    s.run(GitAction::Fetch { remote: None, prune: true, prune_tags: false });
    assert!(
        !s.git(&["branch", "-r"]).contains("origin/doomed"),
        "pruning clears the ref that is gone upstream"
    );
    assert!(s.git(&["branch", "-r"]).contains("origin/main"), "and leaves the rest");

    let _ = std::fs::remove_dir_all(&remote_dir);
}

// Keeps the unused-import lint quiet if the helper set changes.
#[allow(dead_code)]
fn _unused(_: Command) {}

#[test]
fn resets_the_current_branch_onto_another_branch() {
    // The gesture this covers: standing on one branch, right-clicking another,
    // and moving where you stand onto it. The target is a branch *name*, not a
    // hash, which is the part worth proving against real git.
    let s = Sandbox::new("reset-onto-branch");
    let start = s.head();

    s.git(&["checkout", "-q", "-b", "feature"]);
    s.write("a.txt", "from feature\n");
    s.write("only-on-feature.txt", "x\n");
    let feature = s.commit_all("feature work");

    s.git(&["checkout", "-q", "main"]);
    s.write("b.txt", "from main\n");
    s.commit_all("main work");
    assert_ne!(s.head(), feature, "the branches have diverged");

    // Soft: HEAD moves, the working tree does not, and what main had becomes a
    // staged change rather than being thrown away.
    s.run(GitAction::Reset { target: "feature".into(), mode: ResetMode::Soft });
    assert_eq!(s.head(), feature, "main now points at feature");
    assert_eq!(
        std::fs::read_to_string(s.dir.join("b.txt")).unwrap(),
        "from main\n",
        "a soft reset leaves the working tree alone"
    );
    assert!(
        s.git(&["diff", "--cached", "--name-only"]).contains("b.txt"),
        "the difference is staged, not lost"
    );

    // Hard onto the branch we started from: the file feature added must go.
    s.run(GitAction::Reset { target: start.to_hex(), mode: ResetMode::Hard });
    assert_eq!(s.head(), start);
    assert!(!s.dir.join("only-on-feature.txt").exists(), "a hard reset cleans up");
    assert_eq!(s.branches(), vec!["feature".to_string(), "main".to_string()]);
}

#[test]
fn a_reset_onto_a_remote_branch_names_that_remote_branch() {
    // Resetting onto `origin/main` is the everyday case, and the argv has to
    // carry the remote-tracking name through untouched.
    let action = GitAction::Reset { target: "origin/main".into(), mode: ResetMode::Hard };
    assert_eq!(action.args(), vec!["reset", "--hard", "origin/main"]);

    let soft = GitAction::Reset { target: "release/2.1".into(), mode: ResetMode::Soft };
    assert_eq!(soft.args(), vec!["reset", "--soft", "release/2.1"]);

    let mixed = GitAction::Reset { target: "main".into(), mode: ResetMode::Mixed };
    assert_eq!(mixed.args(), vec!["reset", "--mixed", "main"]);
}

#[test]
fn only_a_hard_reset_asks_before_it_runs() {
    // Soft and mixed keep your work; hard is the one that can lose it.
    assert!(
        GitAction::Reset { target: "main".into(), mode: ResetMode::Soft }.confirmation().is_none()
    );
    assert!(
        GitAction::Reset { target: "main".into(), mode: ResetMode::Mixed }.confirmation().is_none()
    );
    let hard = GitAction::Reset { target: "origin/main".into(), mode: ResetMode::Hard }
        .confirmation()
        .expect("a hard reset warns first");
    assert!(hard.destructive);
    assert!(hard.body.contains("origin/main"), "the warning names the target: {}", hard.body);
}
