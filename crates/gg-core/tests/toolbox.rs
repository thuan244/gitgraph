//! Worktrees, bisect, patches, archives and repacking.

use std::path::PathBuf;

use gg_core::git::actions::{self, GitAction};
use gg_core::git::worktree;
use gg_core::repo::InProgress;
use gg_core::{Git, Repo};

struct Sandbox {
    dir: PathBuf,
    repo: Repo,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("nwgg-toolbox-tests")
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

    fn add(&self, name: &str, message: &str) -> String {
        std::fs::write(self.dir.join(name), format!("{message}\n")).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn git(&self, args: &[&str]) -> String {
        self.repo.git.text(args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    fn run(&self, action: GitAction) -> String {
        match actions::run(&self.repo.git, &action) {
            Ok(out) => out.text(),
            Err(e) => panic!("{}: {e}", action.describe()),
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_second_working_tree_can_be_added_and_removed() {
    let s = Sandbox::new("worktree");
    let extra = s.dir.with_extension("extra");
    let _ = std::fs::remove_dir_all(&extra);

    let before = worktree::list(&s.repo.git).expect("list");
    assert_eq!(before.len(), 1, "only the main tree to begin with");
    assert!(before[0].is_main);
    assert_eq!(before[0].branch.as_deref(), Some("main"));

    s.run(GitAction::WorktreeAdd {
        path: extra.to_string_lossy().into_owned(),
        at: "HEAD".into(),
        new_branch: Some("side".into()),
    });

    let after = worktree::list(&s.repo.git).expect("list");
    assert_eq!(after.len(), 2, "{after:?}");
    let added = after.iter().find(|w| !w.is_main).expect("the new one");
    assert_eq!(added.branch.as_deref(), Some("side"));
    assert!(added.oid.is_some());
    assert!(extra.join("base.txt").exists(), "it was actually checked out");

    s.run(GitAction::WorktreeRemove {
        path: extra.to_string_lossy().into_owned(),
        force: false,
    });
    assert_eq!(worktree::list(&s.repo.git).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&extra);
}

#[test]
fn bisect_walks_between_a_good_and_a_bad_commit() {
    let s = Sandbox::new("bisect");
    let good = s.add("a.txt", "good state");
    for n in 1..=5 {
        s.add(&format!("f{n}.txt"), &format!("commit {n}"));
    }
    let bad = s.git(&["rev-parse", "HEAD"]);

    s.run(GitAction::BisectStart { bad: bad.clone(), good: good.clone() });
    assert_eq!(
        s.repo.in_progress(),
        Some(InProgress::Bisect),
        "the window has to be able to tell it is bisecting"
    );

    // git has checked out something in the middle; answer until it concludes.
    for _ in 0..6 {
        let out = s.run(GitAction::BisectMark { good: true });
        if out.contains("is the first bad commit") {
            break;
        }
    }

    s.run(GitAction::BisectReset);
    assert!(s.repo.in_progress().is_none(), "reset clears the state");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), bad, "and puts HEAD back");
}

#[test]
fn patches_can_be_written_out_and_applied_to_another_repository() {
    let s = Sandbox::new("patches");
    let base = s.git(&["rev-parse", "HEAD"]);
    s.add("feature.txt", "a feature");
    s.add("more.txt", "and more");

    let out_dir = s.dir.join("patches");
    std::fs::create_dir_all(&out_dir).unwrap();
    s.run(GitAction::FormatPatch {
        range: format!("{base}..HEAD"),
        output_dir: out_dir.to_string_lossy().into_owned(),
    });

    let mut written: Vec<PathBuf> = std::fs::read_dir(&out_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "patch"))
        .collect();
    written.sort();
    assert_eq!(written.len(), 2, "one file per commit: {written:?}");

    // A fresh repository at the base commit takes them cleanly.
    let other_dir = s.dir.with_extension("other");
    let _ = std::fs::remove_dir_all(&other_dir);
    std::fs::create_dir_all(&other_dir).unwrap();
    let other = Git::new(&other_dir);
    other.text(&["init", "-q", "-b", "main"]).unwrap();
    other.text(&["config", "user.email", "t@example.invalid"]).unwrap();
    other.text(&["config", "user.name", "Test"]).unwrap();
    std::fs::write(other_dir.join("base.txt"), "base\n").unwrap();
    other.text(&["add", "-A"]).unwrap();
    other.text(&["commit", "-q", "-m", "base"]).unwrap();

    let other_repo = Repo::discover(&other_dir).unwrap();
    for patch in &written {
        actions::run(
            &other_repo.git,
            &GitAction::ApplyMailbox {
                file: patch.to_string_lossy().into_owned(),
                three_way: true,
            },
        )
        .unwrap_or_else(|e| panic!("applying {patch:?}: {e}"));
    }
    let subjects = other_repo.git.text(&["log", "--format=%s"]).unwrap();
    assert!(subjects.contains("a feature"), "{subjects}");
    assert!(subjects.contains("and more"), "{subjects}");
    let _ = std::fs::remove_dir_all(&other_dir);
}

#[test]
fn a_revision_can_be_exported_as_an_archive() {
    let s = Sandbox::new("archive");
    s.add("inside.txt", "content");
    let output = s.dir.join("export.tar");

    s.run(GitAction::Archive {
        rev: "HEAD".into(),
        output: output.to_string_lossy().into_owned(),
        format: "tar".into(),
    });

    assert!(output.exists(), "the archive was written");
    let size = std::fs::metadata(&output).unwrap().len();
    assert!(size > 0, "and is not empty");
    // tar puts the file names in plainly, so this is enough to prove content.
    let bytes = std::fs::read(&output).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("inside.txt"), "the tracked file is in it");
}

#[test]
fn repacking_leaves_the_history_intact() {
    let s = Sandbox::new("gc");
    for n in 1..=5 {
        s.add(&format!("f{n}.txt"), &format!("commit {n}"));
    }
    let before = s.git(&["rev-list", "--count", "HEAD"]);
    let head = s.git(&["rev-parse", "HEAD"]);

    s.run(GitAction::GarbageCollect { aggressive: false });

    assert_eq!(s.git(&["rev-list", "--count", "HEAD"]), before);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["fsck", "--no-progress"]).trim(), "", "no corruption");
}

#[test]
fn removing_a_dirty_worktree_asks_first_but_a_clean_one_does_not() {
    assert!(
        GitAction::WorktreeRemove { path: "/x".into(), force: true }.confirmation().is_some(),
        "forcing past uncommitted work must be confirmed"
    );
    assert!(
        GitAction::WorktreeRemove { path: "/x".into(), force: false }.confirmation().is_none(),
        "git already refuses a dirty tree without --force"
    );
    assert!(GitAction::GarbageCollect { aggressive: false }.confirmation().is_none());
}

#[test]
fn a_repository_can_be_created_and_cloned() {
    use gg_core::git::create;

    let s = Sandbox::new("create");
    s.add("seed.txt", "seed");

    // A fresh repository under a chosen name.
    let workspace = s.dir.with_extension("workspace");
    let _ = std::fs::remove_dir_all(&workspace);
    let made = create::init(&workspace, "fresh", false).expect("init");
    assert!(made.join(".git").is_dir(), "a working repository at {made:?}");
    assert!(Repo::discover(&made).is_ok());

    // And a clone of the sandbox into the same place.
    let cloned =
        create::clone(&workspace, &s.dir.to_string_lossy(), Some("copy")).expect("clone");
    assert!(cloned.join("seed.txt").exists(), "the content came across");
    let copy = Repo::discover(&cloned).expect("the clone is a repository");
    assert_eq!(
        copy.git.text(&["log", "--format=%s"]).unwrap().lines().next(),
        Some("seed"),
        "and so did the history"
    );

    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
fn a_clone_url_suggests_its_directory_name() {
    use gg_core::git::create::directory_from_url;
    assert_eq!(directory_from_url("https://host/team/project.git"), "project");
    assert_eq!(directory_from_url("https://host/team/project"), "project");
    assert_eq!(directory_from_url("git@host:team/project.git"), "project");
    assert_eq!(directory_from_url("ssh://host/team/project.git/"), "project");
    // A local path is a perfectly good clone source.
    assert_eq!(directory_from_url("/srv/git/thing.git"), "thing");
}
