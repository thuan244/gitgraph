//! Interactive rebase, driven by a generated todo file.
//!
//! Every case runs a real rebase and reads the resulting history back, because
//! a mistake here does not throw — it silently rewrites the branch into
//! something else.

use std::path::PathBuf;

use gg_core::git::actions::{self, GitAction};
use gg_core::git::rebase::{Plan, Step};
use gg_core::{Git, Repo};

struct Sandbox {
    dir: PathBuf,
    repo: Repo,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("nwgg-rebase-tests")
            .join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let raw = Git::new(&dir);
        raw.text(&["init", "-q", "-b", "main"]).unwrap();
        raw.text(&["config", "user.email", "t@example.invalid"]).unwrap();
        raw.text(&["config", "user.name", "Test"]).unwrap();
        let s = Sandbox { repo: Repo::discover(&dir).unwrap(), dir };
        s.add("base.txt", "base");
        s
    }

    fn add(&self, name: &str, message: &str) {
        std::fs::write(self.dir.join(name), format!("{message}\n")).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn git(&self, args: &[&str]) -> String {
        self.repo.git.text(args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    /// Subjects, oldest last, as `git log` prints them.
    fn subjects(&self) -> Vec<String> {
        self.git(&["log", "--format=%s"]).lines().map(str::to_string).collect()
    }

    fn count(&self) -> usize {
        self.git(&["rev-list", "--count", "HEAD"]).parse().unwrap()
    }

    /// Run a plan and return git's own error if it refused.
    fn run(&self, plan: &Plan, onto: &str) -> Result<(), String> {
        let todo_path = gg_core::git::rebase::write_todo(&self.repo.git_dir, &plan.to_todo())
            .expect("write todo");
        actions::run(
            &self.repo.git,
            &GitAction::InteractiveRebase { onto: onto.to_string(), todo_path },
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Four commits on top of the base, so there is room to reorder and fold.
fn four(tag: &str) -> (Sandbox, String) {
    let s = Sandbox::new(tag);
    let base = s.git(&["rev-parse", "HEAD"]);
    for name in ["one", "two", "three", "four"] {
        s.add(&format!("{name}.txt"), name);
    }
    (s, base)
}

#[test]
fn a_plan_that_changes_nothing_is_recognised() {
    let (s, base) = four("noop");
    let plan = Plan::between(&s.repo.git, &base).expect("plan");
    assert_eq!(plan.entries.len(), 4);
    // Oldest first, which is git's todo order and the reverse of the graph.
    assert_eq!(plan.entries[0].subject, "one");
    assert_eq!(plan.entries[3].subject, "four");
    assert!(plan.is_noop());
    assert!(plan.problem().is_none());
}

#[test]
fn squash_folds_a_commit_into_the_one_before_it() {
    let (s, base) = four("squash");
    let mut plan = Plan::between(&s.repo.git, &base).unwrap();
    // Fold "two" into "one".
    plan.entries[1].step = Step::Squash;
    assert!(!plan.is_noop());

    s.run(&plan, &base).expect("rebase");

    let subjects = s.subjects();
    assert_eq!(s.count(), 4, "base plus three: {subjects:?}");
    assert!(!subjects.contains(&"two".to_string()), "folded away: {subjects:?}");
    assert!(subjects.contains(&"three".to_string()));
    // Its content survived the fold.
    assert!(s.dir.join("two.txt").exists(), "the change is still there");
}

#[test]
fn fixup_folds_without_keeping_the_message() {
    let (s, base) = four("fixup");
    let mut plan = Plan::between(&s.repo.git, &base).unwrap();
    plan.entries[1].step = Step::Fixup;
    s.run(&plan, &base).expect("rebase");

    let combined = s.git(&["log", "-1", "--format=%B", "--skip=2"]);
    assert!(!combined.contains("two"), "fixup discards the folded message: {combined}");
    assert!(s.dir.join("two.txt").exists());
}

#[test]
fn drop_removes_a_commit_and_its_change() {
    let (s, base) = four("drop");
    let mut plan = Plan::between(&s.repo.git, &base).unwrap();
    plan.entries[2].step = Step::Drop; // "three"
    s.run(&plan, &base).expect("rebase");

    let subjects = s.subjects();
    assert!(!subjects.contains(&"three".to_string()), "{subjects:?}");
    assert!(subjects.contains(&"four".to_string()), "later commits survive");
    assert!(!s.dir.join("three.txt").exists(), "its change went with it");
    assert!(s.dir.join("four.txt").exists());
}

#[test]
fn reordering_replays_the_commits_in_the_new_order() {
    let (s, base) = four("reorder");
    let mut plan = Plan::between(&s.repo.git, &base).unwrap();
    // Move "four" to the front of the replayed range.
    plan.move_up(3);
    plan.move_up(2);
    plan.move_up(1);
    assert_eq!(
        plan.entries.iter().map(|e| e.subject.as_str()).collect::<Vec<_>>(),
        ["four", "one", "two", "three"]
    );

    s.run(&plan, &base).expect("rebase");

    // `git log` is newest first, so the replay order reads back reversed.
    let subjects = s.subjects();
    assert_eq!(&subjects[..4], &["three", "two", "one", "four"], "{subjects:?}");
    assert_eq!(s.count(), 5, "nothing was lost");
}

#[test]
fn reword_replaces_the_message_without_opening_an_editor() {
    let (s, base) = four("reword");
    let mut plan = Plan::between(&s.repo.git, &base).unwrap();
    plan.entries[1].step = Step::Reword;
    plan.entries[1].new_message = Some("a better subject".into());

    // The todo must not contain the `reword` keyword, which would make git wait
    // for an editor that will never appear.
    let todo = plan.to_todo();
    assert!(!todo.contains("reword "), "{todo}");
    assert!(todo.contains("exec git commit --amend"), "{todo}");

    s.run(&plan, &base).expect("rebase");

    let subjects = s.subjects();
    assert!(subjects.contains(&"a better subject".to_string()), "{subjects:?}");
    assert!(!subjects.contains(&"two".to_string()));
    assert_eq!(s.count(), 5, "reword adds no commit and removes none");
}

#[test]
fn a_message_with_a_quote_in_it_survives_the_todo_file() {
    let (s, base) = four("quoting");
    let mut plan = Plan::between(&s.repo.git, &base).unwrap();
    plan.entries[0].step = Step::Reword;
    plan.entries[0].new_message = Some("fix: don't drop the user's data".into());

    s.run(&plan, &base).expect("rebase");
    assert!(
        s.subjects().contains(&"fix: don't drop the user's data".to_string()),
        "{:?}",
        s.subjects()
    );
}

#[test]
fn impossible_plans_are_refused_before_git_sees_them() {
    let (s, base) = four("invalid");

    let mut plan = Plan::between(&s.repo.git, &base).unwrap();
    plan.entries[0].step = Step::Squash;
    assert!(
        plan.problem().is_some_and(|p| p.contains("nothing before it")),
        "folding the first commit into thin air must be caught"
    );

    let mut plan = Plan::between(&s.repo.git, &base).unwrap();
    for entry in &mut plan.entries {
        entry.step = Step::Drop;
    }
    assert!(plan.problem().is_some(), "dropping everything is not a rebase");
}

#[test]
fn rewriting_history_asks_first() {
    let action = GitAction::InteractiveRebase {
        onto: "abc1234".into(),
        todo_path: "/tmp/todo".into(),
    };
    let confirmation = action.confirmation().expect("rewriting always confirms");
    assert!(confirmation.destructive);
    assert!(confirmation.body.contains("new identity"), "{}", confirmation.body);

    // And git must never be left waiting on an editor.
    let env = action.env();
    assert!(env.iter().any(|(k, v)| k == "GIT_SEQUENCE_EDITOR" && v.contains("cp ")));
    assert!(env.iter().any(|(k, v)| k == "GIT_EDITOR" && v == "true"));
}
