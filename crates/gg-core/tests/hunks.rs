//! Staging and unstaging part of a file.
//!
//! Every assertion here goes through real git: the patch is handed to
//! `git apply --cached` and the result read back with `git diff`. Reasoning
//! about the transformation is not enough, because getting the direction wrong
//! does not fail — it stages the opposite of what was asked, quietly.

use std::path::PathBuf;

use gg_core::git::patch::{self, Selection};
use gg_core::git::{diff, patch as patch_mod};
use gg_core::{Git, Repo};

struct Sandbox {
    dir: PathBuf,
    repo: Repo,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("nwgg-hunk-tests")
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
        std::fs::write(self.dir.join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        self.repo.git.text(args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// What is currently staged for a path, as a plain diff.
    fn staged(&self, path: &str) -> String {
        diff::staged_patch(&self.repo.git, path).unwrap()
    }

    /// What is still only in the working tree.
    fn unstaged(&self, path: &str) -> String {
        diff::unstaged_patch(&self.repo.git, path).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn numbered(count: usize) -> String {
    (1..=count).map(|n| format!("line{n}\n")).collect()
}

/// Two changes far enough apart that git emits them as separate hunks.
fn two_hunk_sandbox(tag: &str) -> Sandbox {
    let s = Sandbox::new(tag);
    s.write("f.txt", &numbered(20));
    s.commit("baseline");
    let edited = numbered(20)
        .replace("line2\n", "line2 CHANGED\n")
        .replace("line18\n", "line18 CHANGED\n");
    s.write("f.txt", &edited);
    s
}

#[test]
fn a_single_hunk_can_be_staged_leaving_the_other_pending() {
    let s = two_hunk_sandbox("onehunk");
    let files = patch::parse(&s.unstaged("f.txt"));
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].hunks.len(), 2, "the fixture must produce two hunks");

    let built = patch::build_patch(&files[0], &files[0].hunks[0], Selection::WholeHunk, false)
        .expect("the hunk has a change in it");
    diff::apply_to_index(&s.repo.git, &built, false).expect("git apply --cached");

    let staged = s.staged("f.txt");
    assert!(staged.contains("line2 CHANGED"), "the first hunk went in: {staged}");
    assert!(!staged.contains("line18 CHANGED"), "the second did not: {staged}");

    let pending = s.unstaged("f.txt");
    assert!(pending.contains("line18 CHANGED"), "and is still pending: {pending}");
    assert!(!pending.contains("line2 CHANGED"));

    // The file on disk must not have moved.
    assert!(s.read("f.txt").contains("line2 CHANGED"));
    assert!(s.read("f.txt").contains("line18 CHANGED"));
}

#[test]
fn individual_lines_within_one_hunk_can_be_staged() {
    let s = Sandbox::new("lines");
    s.write("f.txt", &numbered(10));
    s.commit("baseline");
    // Three consecutive edits land in a single hunk.
    let edited = numbered(10)
        .replace("line4\n", "line4 A\n")
        .replace("line5\n", "line5 B\n")
        .replace("line6\n", "line6 C\n");
    s.write("f.txt", &edited);

    let files = patch::parse(&s.unstaged("f.txt"));
    let hunk = &files[0].hunks[0];
    assert_eq!(files[0].hunks.len(), 1, "one hunk expected");

    // Take only the pair belonging to line5.
    let chosen: Vec<usize> = hunk
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.text.contains("line5"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(chosen.len(), 2, "one removal and one addition: {chosen:?}");

    let built = patch::build_patch(&files[0], hunk, Selection::Lines(&chosen), false)
        .expect("a change was selected");
    diff::apply_to_index(&s.repo.git, &built, false).expect("git apply --cached");

    let staged = s.staged("f.txt");
    assert!(staged.contains("+line5 B"), "the chosen line was staged: {staged}");
    assert!(!staged.contains("line4 A"), "its neighbour was not: {staged}");
    assert!(!staged.contains("line6 C"), "nor the other: {staged}");

    let pending = s.unstaged("f.txt");
    let added: Vec<&str> = pending.lines().filter(|l| l.starts_with('+')).collect();
    assert!(added.iter().any(|l| l.contains("line4 A")), "still pending: {added:?}");
    assert!(added.iter().any(|l| l.contains("line6 C")), "still pending: {added:?}");
    // line5 does still appear in this diff — as a context line, because the
    // index now holds it. What must not appear is line5 as a *change*.
    assert!(
        !added.iter().any(|l| l.contains("line5 B")),
        "what was staged must no longer be pending: {added:?}"
    );
    assert!(
        pending.lines().any(|l| l == " line5 B"),
        "and it should be context in the remaining diff: {pending}"
    );
}

#[test]
fn a_staged_hunk_can_be_taken_back_out() {
    let s = two_hunk_sandbox("unstage");
    s.git(&["add", "f.txt"]);
    assert!(s.unstaged("f.txt").is_empty(), "everything starts staged");

    let files = patch::parse(&s.staged("f.txt"));
    assert_eq!(files[0].hunks.len(), 2);
    let built = patch::build_patch(&files[0], &files[0].hunks[1], Selection::WholeHunk, true)
        .expect("the hunk has a change in it");
    diff::apply_to_index(&s.repo.git, &built, true).expect("git apply --cached --reverse");

    let staged = s.staged("f.txt");
    assert!(staged.contains("line2 CHANGED"), "the first hunk stayed staged: {staged}");
    assert!(!staged.contains("line18 CHANGED"), "the second came back out: {staged}");
    assert!(s.unstaged("f.txt").contains("line18 CHANGED"), "and is pending again");
    // Unstaging must never touch the file on disk.
    assert!(s.read("f.txt").contains("line18 CHANGED"));
}

#[test]
fn individual_lines_can_be_taken_back_out() {
    let s = Sandbox::new("unstagelines");
    s.write("f.txt", &numbered(10));
    s.commit("baseline");
    let edited =
        numbered(10).replace("line4\n", "line4 A\n").replace("line5\n", "line5 B\n");
    s.write("f.txt", &edited);
    s.git(&["add", "f.txt"]);

    let files = patch::parse(&s.staged("f.txt"));
    let hunk = &files[0].hunks[0];
    let chosen: Vec<usize> = hunk
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.text.contains("line4"))
        .map(|(i, _)| i)
        .collect();

    let built = patch::build_patch(&files[0], hunk, Selection::Lines(&chosen), true).unwrap();
    diff::apply_to_index(&s.repo.git, &built, true).expect("reverse apply");

    let staged = s.staged("f.txt");
    assert!(staged.contains("line5 B"), "the other line is still staged: {staged}");
    assert!(!staged.contains("line4 A"), "the chosen one is not: {staged}");
    assert!(s.unstaged("f.txt").contains("line4 A"));
}

#[test]
fn staging_a_hunk_of_a_brand_new_file_works() {
    let s = Sandbox::new("newfile");
    s.write("seed.txt", "seed\n");
    s.commit("baseline");
    s.write("fresh.txt", "alpha\nbeta\n");
    // A file git has never seen has no diff until it is at least intent-added.
    s.git(&["add", "-N", "fresh.txt"]);

    let files = patch::parse(&s.unstaged("fresh.txt"));
    assert_eq!(files.len(), 1, "an intent-to-add file diffs as all additions");
    let built =
        patch::build_patch(&files[0], &files[0].hunks[0], Selection::WholeHunk, false).unwrap();
    diff::apply_to_index(&s.repo.git, &built, false).expect("apply");

    let staged = s.staged("fresh.txt");
    assert!(staged.contains("+alpha") && staged.contains("+beta"), "{staged}");
}

#[test]
fn a_file_without_a_trailing_newline_keeps_its_marker() {
    let s = Sandbox::new("nonewline");
    s.write("f.txt", "one\ntwo");
    s.commit("baseline");
    s.write("f.txt", "one\nTWO");

    let text = s.unstaged("f.txt");
    assert!(text.contains("No newline"), "the fixture must exercise the marker: {text}");
    let files = patch::parse(&text);
    let built =
        patch::build_patch(&files[0], &files[0].hunks[0], Selection::WholeHunk, false).unwrap();
    assert!(built.contains("\\ No newline at end of file"), "carried over: {built}");
    diff::apply_to_index(&s.repo.git, &built, false).expect("apply");
    assert!(s.staged("f.txt").contains("+TWO"));
}

#[test]
fn a_selection_with_no_change_in_it_produces_nothing() {
    let s = two_hunk_sandbox("empty");
    let files = patch::parse(&s.unstaged("f.txt"));
    let hunk = &files[0].hunks[0];
    // Pick only context lines.
    let context: Vec<usize> = hunk
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.kind == patch_mod::LineKind::Context)
        .map(|(i, _)| i)
        .collect();
    assert!(!context.is_empty());
    assert!(
        patch::build_patch(&files[0], hunk, Selection::Lines(&context), false).is_none(),
        "selecting only context is not a change and must not produce a patch"
    );
}

#[test]
fn the_rebuilt_hunk_header_counts_what_it_emits() {
    let s = Sandbox::new("counts");
    s.write("f.txt", &numbered(10));
    s.commit("baseline");
    s.write("f.txt", &numbered(10).replace("line4\n", "line4 A\nline4 extra\n"));

    let files = patch::parse(&s.unstaged("f.txt"));
    let hunk = &files[0].hunks[0];
    // Only the first addition, not the second.
    let chosen: Vec<usize> = hunk
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.text == "line4 A" || l.text == "line4")
        .map(|(i, _)| i)
        .collect();
    let built = patch::build_patch(&files[0], hunk, Selection::Lines(&chosen), false).unwrap();

    let header = built.lines().find(|l| l.starts_with("@@")).expect("a hunk header");
    let emitted = built.lines().skip_while(|l| !l.starts_with("@@")).skip(1);
    let old = emitted.clone().filter(|l| l.starts_with(' ') || l.starts_with('-')).count();
    let new = emitted.filter(|l| l.starts_with(' ') || l.starts_with('+')).count();
    assert!(header.contains(&format!(",{old} ")), "old count wrong in {header}");
    assert!(header.ends_with(&format!(",{new} @@")), "new count wrong in {header}");

    // And git accepts it, which is the assertion that actually matters.
    diff::apply_to_index(&s.repo.git, &built, false).expect("git accepts the rebuilt header");
}
