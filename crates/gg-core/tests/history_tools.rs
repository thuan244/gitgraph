//! Blame, file history, the reflog and submodules, against real repositories.

use std::path::PathBuf;

use gg_core::git::{blame, log, reflog, submodule};
use gg_core::model::Oid;
use gg_core::store::CommitStore;
use gg_core::{Git, Repo};

struct Sandbox {
    dir: PathBuf,
    repo: Repo,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("nwgg-history-tests")
            .join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let raw = Git::new(&dir);
        raw.text(&["init", "-q", "-b", "main"]).unwrap();
        raw.text(&["config", "user.email", "t@example.invalid"]).unwrap();
        raw.text(&["config", "user.name", "Test"]).unwrap();
        Sandbox { repo: Repo::discover(&dir).unwrap(), dir }
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.dir.join(name);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(path, text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        self.repo.git.text(args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    fn commit(&self, message: &str) -> Oid {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        Oid::parse(&self.git(&["rev-parse", "HEAD"])).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn blame_attributes_each_line_to_the_commit_that_introduced_it() {
    let s = Sandbox::new("blame");
    s.write("f.txt", "first\nsecond\n");
    let first = s.commit("add two lines");
    s.write("f.txt", "first\nsecond\nthird\n");
    let second = s.commit("add a third");

    let result = blame::blame(&s.repo.git, "HEAD", "f.txt").expect("blame");
    assert_eq!(result.lines.len(), 3, "one entry per line");

    assert_eq!(result.lines[0].oid, first, "line 1 came from the first commit");
    assert_eq!(result.lines[1].oid, first);
    assert_eq!(result.lines[2].oid, second, "line 3 came from the second");
    assert_eq!(result.lines[2].text, "third");
    assert_eq!(result.lines[2].line_no, 3);

    // The commit header is only repeated for the first line of a group, so the
    // parser has to remember it.
    let author = result.commit_of(&result.lines[0]).expect("author of line 1");
    assert_eq!(author.author, "Test");
    assert_eq!(author.summary, "add two lines");
    assert!(author.author_time > 0);
    assert_eq!(result.commit_of(&result.lines[2]).unwrap().summary, "add a third");
}

#[test]
fn blame_can_look_at_an_older_revision() {
    let s = Sandbox::new("blamerev");
    s.write("f.txt", "one\n");
    let first = s.commit("one");
    s.write("f.txt", "one\ntwo\n");
    s.commit("two");

    let result = blame::blame(&s.repo.git, &first.to_hex(), "f.txt").unwrap();
    assert_eq!(result.lines.len(), 1, "as it was at that commit, not now");
}

#[test]
fn file_history_follows_a_rename() {
    let s = Sandbox::new("filehistory");
    s.write("old-name.txt", "content\nmore\nlines\nhere\n");
    s.commit("create it");
    s.write("old-name.txt", "content\nmore\nlines\nhere\nand more\n");
    s.commit("edit it");
    s.git(&["mv", "old-name.txt", "new-name.txt"]);
    s.commit("rename it");

    let mut store = CommitStore::new();
    let found = log::file_history(&s.repo.git, "new-name.txt", 50, &mut store).expect("history");

    let subjects: Vec<&str> = found.iter().map(|id| store.subject(*id)).collect();
    assert!(subjects.contains(&"rename it"));
    assert!(
        subjects.contains(&"create it"),
        "--follow should reach past the rename: {subjects:?}"
    );
    assert!(subjects.contains(&"edit it"));

    // A path that never existed has no history, rather than erroring.
    let mut empty = CommitStore::new();
    let none = log::file_history(&s.repo.git, "never-existed.txt", 50, &mut empty).unwrap();
    assert!(none.is_empty());
}

#[test]
fn the_reflog_records_where_a_branch_has_been() {
    let s = Sandbox::new("reflog");
    s.write("f.txt", "one\n");
    let first = s.commit("first");
    s.write("f.txt", "two\n");
    let second = s.commit("second");
    // The move that people need the reflog to undo.
    s.git(&["reset", "--hard", &first.to_hex()]);

    assert!(reflog::is_available(&s.repo.git));
    let entries = reflog::read(&s.repo.git, "HEAD", 20).expect("reflog");
    assert!(entries.len() >= 3, "commit, commit, reset: {entries:?}");

    let newest = &entries[0];
    assert_eq!(newest.oid, first, "HEAD is back at the first commit");
    assert_eq!(newest.selector, "HEAD@{0}");
    assert_eq!(newest.action, "reset", "the operation is split off the message");
    assert!(newest.message.contains("moving to"), "and the rest kept: {newest:?}");
    assert!(newest.time > 0);

    // The commit that was reset away is still findable, which is the point.
    assert!(
        entries.iter().any(|e| e.oid == second),
        "the discarded commit is still in the reflog: {entries:?}"
    );
}

#[test]
fn submodules_are_listed_with_their_state() {
    let s = Sandbox::new("submodule");
    s.write("f.txt", "root\n");
    s.commit("root repository");

    // A second repository to embed.
    let inner_dir = s.dir.with_extension("inner");
    let _ = std::fs::remove_dir_all(&inner_dir);
    std::fs::create_dir_all(&inner_dir).unwrap();
    let inner = Git::new(&inner_dir);
    inner.text(&["init", "-q", "-b", "main"]).unwrap();
    inner.text(&["config", "user.email", "t@example.invalid"]).unwrap();
    inner.text(&["config", "user.name", "Test"]).unwrap();
    std::fs::write(inner_dir.join("lib.txt"), "library\n").unwrap();
    inner.text(&["add", "-A"]).unwrap();
    inner.text(&["commit", "-q", "-m", "library"]).unwrap();

    assert!(!submodule::has_any(&s.repo.git), "none before adding one");

    s.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        &inner_dir.to_string_lossy(),
        "vendor/lib",
    ]);
    s.commit("add the submodule");

    assert!(submodule::has_any(&s.repo.git));
    let list = submodule::list(&s.repo.git).expect("submodule status");
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].path, "vendor/lib");
    assert_eq!(list[0].state, submodule::SubmoduleState::UpToDate);
    assert!(!list[0].oid.is_none());

    let _ = std::fs::remove_dir_all(&inner_dir);
}

#[test]
fn a_repository_without_submodules_reports_none() {
    let s = Sandbox::new("nosubmodule");
    s.write("f.txt", "x\n");
    s.commit("only commit");
    assert!(!submodule::has_any(&s.repo.git));
    assert!(submodule::list(&s.repo.git).unwrap().is_empty());
}

/// Which rows belong to the line HEAD is on. Position in the list is not the
/// test: topological order interleaves branches.
#[test]
fn rows_are_marked_by_reachability_from_head_not_by_position() {
    use gg_core::history::{History, LoadOptions};

    let s = Sandbox::new("headline");
    s.write("base.txt", "base\n");
    s.commit("base");

    // A side branch that ends up newer than anything on main.
    s.git(&["checkout", "-q", "-b", "side"]);
    s.write("side.txt", "side\n");
    s.commit("side work");

    s.git(&["checkout", "-q", "main"]);
    s.write("main.txt", "main\n");
    s.commit("main work");
    // Put the side branch ahead in time, so it sorts above HEAD.
    s.git(&["checkout", "-q", "side"]);
    s.write("side2.txt", "later\n");
    s.commit("side later");
    s.git(&["checkout", "-q", "main"]);

    let mut history = History::new();
    history.read_state(&s.repo).unwrap();
    history.walk(&s.repo, &LoadOptions::default(), 256, |_| true).unwrap();

    let row_of = |subject: &str| {
        history
            .meta
            .iter()
            .position(|m| history.store.subject(m.id) == subject)
            .unwrap_or_else(|| panic!("{subject} missing"))
    };

    let head_row = history.head_row().expect("HEAD is loaded");
    assert_eq!(history.store.subject(history.meta[head_row].id), "main work");

    assert!(history.on_head_line(row_of("main work")), "HEAD itself");
    assert!(history.on_head_line(row_of("base")), "its ancestor");
    assert!(!history.on_head_line(row_of("side work")), "another branch");
    assert!(!history.on_head_line(row_of("side later")), "and its tip");

    // Wherever the side branch lands — `--topo-order` groups by branch rather
    // than sorting purely by date — the marking follows reachability, not the
    // row number. Both directions are worth stating explicitly.
    let side = row_of("side later");
    assert!(!history.on_head_line(side));
    let above_head_and_off_line = side < head_row;
    let below_head_and_off_line = side > head_row;
    assert!(
        above_head_and_off_line || below_head_and_off_line,
        "the side tip is somewhere, and either way it is off the line"
    );
    // And an ancestor stays marked no matter how far down it sits.
    assert!(row_of("base") > head_row, "the ancestor is below HEAD");
    assert!(history.on_head_line(row_of("base")));
}

#[test]
fn pending_changes_belong_to_the_line_head_is_on() {
    use gg_core::history::{History, LoadOptions, RowKind};

    let s = Sandbox::new("headline-dirty");
    s.write("f.txt", "one\n");
    s.commit("only commit");
    s.write("f.txt", "edited\n");

    let mut history = History::new();
    history.read_state(&s.repo).unwrap();
    history.walk(&s.repo, &LoadOptions::default(), 256, |_| true).unwrap();

    assert_eq!(history.meta[0].kind, RowKind::Uncommitted);
    assert!(history.on_head_line(0), "the work you are about to commit is where you are");
    assert!(history.on_head_line(1), "and so is the commit under it");
}

/// A repository with nothing committed yet must open, not fail.
///
/// `git init` leaves HEAD pointing at a branch that does not exist. Naming HEAD
/// as a revision there makes git reject the entire command, so the window would
/// show an error instead of an empty graph — which is what happens when someone
/// creates a repository and opens it before their first commit.
#[test]
fn a_repository_with_no_commits_opens_empty() {
    use gg_core::history::{History, LoadOptions, RowKind};

    let s = Sandbox::new("unborn");
    // Nothing committed, but a file waiting to be.
    s.write("file.txt", "hello\n");
    s.git(&["remote", "add", "origin", "git@example.invalid:x/y.git"]);

    let mut history = History::new();
    history.read_state(&s.repo).expect("state of an empty repository");
    assert!(!history.tips_default().iter().any(|t| t == "HEAD"), "HEAD is not a revision yet");

    history
        .walk(&s.repo, &LoadOptions::default(), 256, |_| true)
        .expect("walking an empty repository must not fail");

    // The pending file still gets its row, so there is something to commit from.
    assert_eq!(history.row_count(), 1, "{:?}", history.meta);
    assert_eq!(history.meta[0].kind, RowKind::Uncommitted);
    assert!(history.head_row().is_none(), "there is no commit to land on");

    // And once something is committed it behaves like any other repository.
    s.git(&["add", "-A"]);
    s.git(&["commit", "-q", "-m", "first"]);
    let mut history = History::new();
    history.read_state(&s.repo).unwrap();
    assert!(history.tips_default().iter().any(|t| t == "HEAD"));
    history.walk(&s.repo, &LoadOptions::default(), 256, |_| true).unwrap();
    assert_eq!(history.row_count(), 1);
    assert!(history.head_row().is_some());
}
