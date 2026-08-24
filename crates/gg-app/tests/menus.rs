//! What the right-click menus actually offer.
//!
//! Menus are built from the state of the repository, so the interesting part is
//! not that they contain items but that they contain the *right* ones: no
//! "Checkout" on the branch already checked out, no rewriting offered while
//! HEAD is detached, and every item wired to an action the window handles.

use std::path::PathBuf;

use gg_app::ui::menus;
use gg_core::history::{LoadOptions, RowKind};
use gg_core::model::RefKind;
use gg_core::{Git, History, Repo};
use gtk::gio;
use gtk::prelude::*;

struct Sandbox {
    dir: PathBuf,
    repo: Repo,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("nwgg-menu-tests")
            .join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let raw = Git::new(&dir);
        raw.text(&["init", "-q", "-b", "main"]).unwrap();
        raw.text(&["config", "user.email", "t@example.invalid"]).unwrap();
        raw.text(&["config", "user.name", "Test"]).unwrap();

        let sandbox = Sandbox { repo: Repo::discover(&dir).unwrap(), dir };
        sandbox.write("a.txt", "one\n");
        sandbox.git(&["add", "-A"]);
        sandbox.git(&["commit", "-q", "-m", "first"]);
        sandbox
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.dir.join(name), text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        self.repo.git.text(args).unwrap_or_default()
    }

    fn history(&self) -> History {
        let mut history = History::new();
        history.read_state(&self.repo).unwrap();
        history.walk(&self.repo, &LoadOptions::default(), 256, |_| true).unwrap();
        history
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Every item in a menu and its submenus, as (label, verb, target).
fn flatten(menu: &gio::Menu) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    collect(menu.upcast_ref::<gio::MenuModel>(), &mut out);
    out
}

fn collect(model: &gio::MenuModel, out: &mut Vec<(String, String, String)>) {
    for i in 0..model.n_items() {
        if let Some(section) = model.item_link(i, gio::MENU_LINK_SECTION) {
            collect(&section, out);
        }
        if let Some(submenu) = model.item_link(i, gio::MENU_LINK_SUBMENU) {
            collect(&submenu, out);
        }
        let label = model
            .item_attribute_value(i, "label", None)
            .and_then(|v| v.str().map(str::to_string));
        let target = model
            .item_attribute_value(i, "target", None)
            .and_then(|v| v.get::<(String, String)>());
        if let (Some(label), Some((verb, target))) = (label, target) {
            out.push((label, verb, target));
        }
    }
}

/// The labels of the submenus, which [`flatten`] drops: a submenu carries a
/// label but no action, and on a remote branch that label is the only thing
/// telling two neighbouring resets apart.
fn submenu_labels(menu: &gio::Menu) -> Vec<String> {
    let mut out = Vec::new();
    collect_submenus(menu.upcast_ref::<gio::MenuModel>(), &mut out);
    out
}

fn collect_submenus(model: &gio::MenuModel, out: &mut Vec<String>) {
    for i in 0..model.n_items() {
        if let Some(section) = model.item_link(i, gio::MENU_LINK_SECTION) {
            collect_submenus(&section, out);
        }
        if let Some(submenu) = model.item_link(i, gio::MENU_LINK_SUBMENU) {
            if let Some(label) =
                model.item_attribute_value(i, "label", None).and_then(|v| v.str().map(str::to_string))
            {
                out.push(label);
            }
            collect_submenus(&submenu, out);
        }
    }
}

fn verbs(menu: &gio::Menu) -> Vec<String> {
    flatten(menu).into_iter().map(|(_, verb, _)| verb).collect()
}

/// Same as [`verbs`], usable where a local binding has shadowed the name.
fn crate_verbs(menu: &gio::Menu) -> Vec<String> {
    verbs(menu)
}

#[test]
fn commit_menu_offers_the_whole_set() {
    let s = Sandbox::new("commit");
    let history = s.history();
    let row = history.meta.iter().position(|m| m.kind == RowKind::Commit).unwrap();
    let menu = menus::for_row(&history, row, None);
    let verbs = verbs(&menu);

    for expected in [
        "ref-branch",
        "ref-tag",
        "commit-checkout",
        "commit-merge",
        "commit-merge-noff",
        "commit-merge-squash",
        "commit-rebase",
        "commit-cherry-pick",
        "commit-revert",
        "commit-reset-soft",
        "commit-reset-mixed",
        "commit-reset-hard",
        "commit-drop",
        "copy-hash",
        "copy-subject",
    ] {
        assert!(verbs.contains(&expected.to_string()), "missing {expected} in {verbs:?}");
    }

    // Every item must carry the commit it acts on.
    for (label, verb, target) in flatten(&menu) {
        if verb.starts_with("commit-") || verb.starts_with("ref-") || verb == "copy-hash" {
            assert_eq!(target.len(), 40, "{label} should target a full hash, got {target:?}");
        }
    }
}

#[test]
fn a_detached_head_is_not_offered_branch_rewriting() {
    let s = Sandbox::new("detached");
    s.git(&["checkout", "-q", "--detach", "HEAD"]);
    let history = s.history();
    let row = history.meta.iter().position(|m| m.kind == RowKind::Commit).unwrap();
    let verbs = verbs(&menus::for_row(&history, row, None));

    // Nothing that says "current branch" makes sense without one.
    for absent in ["commit-merge", "commit-rebase", "commit-reset-hard", "commit-drop"] {
        assert!(!verbs.contains(&absent.to_string()), "{absent} offered while detached");
    }
    // The ones that still work are still there.
    assert!(verbs.contains(&"ref-branch".to_string()));
    assert!(verbs.contains(&"copy-hash".to_string()));
}

#[test]
fn the_current_branch_is_not_offered_checkout_or_delete() {
    let s = Sandbox::new("current");
    s.git(&["branch", "other"]);
    let history = s.history();

    let current = history.refs.iter().find(|r| r.is_head).expect("a checked-out branch");
    let current_verbs = verbs(&menus::for_ref(&history, current));
    let verbs = current_verbs;
    assert!(!verbs.contains(&"branch-checkout".to_string()), "cannot check out what is checked out");
    assert!(!verbs.contains(&"branch-delete".to_string()), "git refuses to delete it anyway");
    assert!(verbs.contains(&"branch-pull".to_string()), "pull belongs to the current branch");
    assert!(verbs.contains(&"branch-push".to_string()));

    let other = history
        .refs
        .iter()
        .find(|r| r.kind == RefKind::LocalBranch && !r.is_head)
        .expect("the other branch");
    let verbs = crate_verbs(&menus::for_ref(&history, other));
    assert!(verbs.contains(&"branch-checkout".to_string()));
    assert!(verbs.contains(&"branch-delete".to_string()));
    assert!(verbs.contains(&"branch-delete-force".to_string()));
    assert!(!verbs.contains(&"branch-pull".to_string()), "pull only applies to the current branch");
}

#[test]
fn tag_and_stash_menus_target_the_right_thing() {
    let s = Sandbox::new("tagstash");
    s.git(&["tag", "v1.0"]);
    s.write("a.txt", "changed\n");
    s.git(&["stash", "push", "-q", "-m", "wip"]);
    let history = s.history();

    let tag = history.refs.iter().find(|r| r.kind == RefKind::Tag).expect("the tag");
    let items = flatten(&menus::for_ref(&history, tag));
    assert!(items.iter().any(|(_, v, t)| v == "tag-delete" && t == "v1.0"));
    assert!(items.iter().any(|(_, v, t)| v == "tag-push" && t == "v1.0"));

    let stash_row = history
        .meta
        .iter()
        .position(|m| matches!(m.kind, RowKind::Stash(_)))
        .expect("the stash row");
    let items = flatten(&menus::for_row(&history, stash_row, None));
    assert!(items.iter().any(|(_, v, t)| v == "stash-pop" && t == "stash@{0}"));
    assert!(items.iter().any(|(_, v, t)| v == "stash-drop" && t == "stash@{0}"));
    assert!(items.iter().any(|(_, v, _)| v == "stash-branch"));
}

#[test]
fn the_uncommitted_row_offers_stashing_and_discarding() {
    let s = Sandbox::new("wip");
    s.write("a.txt", "dirty\n");
    let history = s.history();

    let row = history
        .meta
        .iter()
        .position(|m| m.kind == RowKind::Uncommitted)
        .expect("a dirty tree gets its own row");
    let verbs = verbs(&menus::for_row(&history, row, None));
    for expected in ["wip-stash", "wip-stash-all", "wip-reset-mixed", "wip-reset-hard", "wip-clean"] {
        assert!(verbs.contains(&expected.to_string()), "missing {expected}");
    }
    // No conflicts, so no resolution items.
    assert!(!verbs.contains(&"seq-continue".to_string()));
}

#[test]
fn a_conflicted_tree_offers_a_way_out() {
    let s = Sandbox::new("conflicted");
    s.git(&["checkout", "-q", "-b", "side"]);
    s.write("a.txt", "side\n");
    s.git(&["commit", "-qam", "side"]);
    s.git(&["checkout", "-q", "main"]);
    s.write("a.txt", "main\n");
    s.git(&["commit", "-qam", "main"]);
    // Expected to conflict.
    let _ = s.repo.git.text(&["merge", "side"]);

    let history = s.history();
    let row = history.meta.iter().position(|m| m.kind == RowKind::Uncommitted).unwrap();
    let verbs = verbs(&menus::for_row(&history, row, None));
    assert!(verbs.contains(&"seq-continue".to_string()));
    assert!(verbs.contains(&"seq-abort".to_string()));
}

/// The file menu offers the move that makes sense for where the file is.
#[test]
fn a_file_menu_offers_the_opposite_of_its_current_state() {
    let unstaged = flatten(&menus::for_file("src/main.rs", false, true));
    let verbs: Vec<&str> = unstaged.iter().map(|(_, v, _)| v.as_str()).collect();
    assert!(verbs.contains(&"file-stage"));
    assert!(!verbs.contains(&"file-unstage"), "it is not staged yet");

    let staged = flatten(&menus::for_file("src/main.rs", true, true));
    let verbs: Vec<&str> = staged.iter().map(|(_, v, _)| v.as_str()).collect();
    assert!(verbs.contains(&"file-unstage"));
    assert!(!verbs.contains(&"file-stage"), "it is already staged");

    // Whatever the state, the path travels with every item.
    for (label, _, target) in unstaged.iter().chain(staged.iter()) {
        assert_eq!(target, "src/main.rs", "{label} lost its path");
    }
    assert!(verbs.contains(&"file-discard"));
    assert!(verbs.contains(&"copy-text"));
    // Inspecting a file makes sense wherever it is listed.
    assert!(verbs.contains(&"file-history"));
    assert!(verbs.contains(&"file-blame"));
}

/// A file inside a commit is already where it is going to be, so the index
/// operations have no meaning there.
#[test]
fn a_file_inside_a_commit_is_not_offered_staging() {
    let items = flatten(&menus::for_file("src/main.rs", false, false));
    let verbs: Vec<&str> = items.iter().map(|(_, v, _)| v.as_str()).collect();
    for absent in ["file-stage", "file-unstage", "file-discard"] {
        assert!(!verbs.contains(&absent), "{absent} offered for a committed file: {verbs:?}");
    }
    assert!(verbs.contains(&"file-history"), "but history and blame still apply");
    assert!(verbs.contains(&"file-blame"));
}

/// Comparing is a two-step gesture, and the menu has to reflect which step the
/// user is on.
#[test]
fn comparison_offers_marking_first_and_comparing_second() {
    let s = Sandbox::new("compare");
    let history = s.history();
    let row = history.meta.iter().position(|m| m.kind == RowKind::Commit).unwrap();
    let oid = history.store.oid(history.meta[row].id).to_hex();

    let unmarked = verbs(&menus::for_row(&history, row, None));
    assert!(unmarked.contains(&"compare-mark".to_string()), "nothing marked yet: {unmarked:?}");
    assert!(!unmarked.contains(&"compare-with".to_string()));

    // With another commit marked, this one becomes the far end.
    let other = "0".repeat(40);
    let with_other = verbs(&menus::for_row(&history, row, Some(&other)));
    assert!(with_other.contains(&"compare-with".to_string()), "{with_other:?}");

    // Marking the commit that is already marked would compare it with itself.
    let with_self = verbs(&menus::for_row(&history, row, Some(&oid)));
    assert!(!with_self.contains(&"compare-with".to_string()), "cannot compare with itself");
}

/// Helper: a sandbox with a bare remote alongside it, `main` pushed and
/// fetched, so `origin/main` is a real remote-tracking ref.
fn with_remote(tag: &str) -> (Sandbox, PathBuf) {
    let s = Sandbox::new(tag);
    let remote_dir = s.dir.with_extension("remote.git");
    let _ = std::fs::remove_dir_all(&remote_dir);
    Git::new(std::env::temp_dir())
        .text(&["init", "-q", "--bare", "-b", "main", &remote_dir.to_string_lossy()])
        .unwrap();
    s.git(&["remote", "add", "origin", &remote_dir.to_string_lossy()]);
    s.git(&["push", "-q", "-u", "origin", "main"]);
    s.git(&["fetch", "-q", "origin"]);
    (s, remote_dir)
}

/// With no local branch of that name, offering to create one is right.
#[test]
fn a_remote_branch_with_no_local_counterpart_offers_checkout() {
    let (s, remote_dir) = with_remote("remotenew");
    // Push a second branch, then get rid of the local copy so only the
    // remote-tracking ref remains.
    s.git(&["checkout", "-q", "-b", "spare"]);
    s.git(&["push", "-q", "origin", "spare"]);
    s.git(&["checkout", "-q", "main"]);
    s.git(&["branch", "-D", "spare"]);
    s.git(&["fetch", "-q", "origin"]);

    let history = s.history();
    let remote = history
        .refs
        .iter()
        .find(|r| r.kind == RefKind::RemoteBranch && r.short_name == "origin/spare")
        .expect("origin/spare");
    let items = flatten(&menus::for_ref(&history, remote));
    let verbs: Vec<&str> = items.iter().map(|(_, v, _)| v.as_str()).collect();

    assert!(verbs.contains(&"remote-checkout"), "got {verbs:?}");
    assert!(items.iter().any(|(_, v, t)| v == "remote-checkout" && t == "origin/spare"));
    assert!(verbs.contains(&"remote-delete"));
    assert!(!verbs.contains(&"branch-delete"), "deleting it locally is meaningless");

    let _ = std::fs::remove_dir_all(&remote_dir);
}

/// When the local branch already exists, `git checkout -b` is guaranteed to
/// fail. The menu must offer what the user actually wants instead: the local
/// branch, or putting it back onto the remote one.
#[test]
fn a_remote_branch_whose_local_exists_never_offers_a_doomed_checkout() {
    let (s, remote_dir) = with_remote("remoteexists");
    // main is checked out and origin/main exists.
    let history = s.history();
    let remote = history
        .refs
        .iter()
        .find(|r| r.kind == RefKind::RemoteBranch && r.short_name == "origin/main")
        .expect("origin/main");
    let items = flatten(&menus::for_ref(&history, remote));
    let verbs: Vec<&str> = items.iter().map(|(_, v, _)| v.as_str()).collect();

    assert!(
        !verbs.contains(&"remote-checkout"),
        "`git checkout -b main` would fail; menu offered it anyway: {verbs:?}"
    );
    // Putting main back onto origin/main must be offered. main is the branch we
    // are on, so that is a reset of the current branch, and it comes with the
    // three modes rather than only the destructive one.
    for mode in ["branch-reset-soft", "branch-reset-mixed", "branch-reset-hard"] {
        assert!(
            items.iter().any(|(_, v, t)| v == mode && t == "origin/main"),
            "should offer {mode} onto origin/main: {items:?}"
        );
    }
    // And not twice: the entry that moves a branch we are *not* standing on has
    // no meaning here, and two resets side by side would only be confusing.
    assert!(
        !verbs.contains(&"remote-reset-local"),
        "main is the current branch, so this is the same action twice: {verbs:?}"
    );
    // main is the branch we are on, so checking it out again is not offered.
    assert!(!verbs.contains(&"branch-checkout"));

    // With the local branch present but not checked out, checking it out is.
    s.git(&["checkout", "-q", "-b", "elsewhere"]);
    let history = s.history();
    let remote = history
        .refs
        .iter()
        .find(|r| r.kind == RefKind::RemoteBranch && r.short_name == "origin/main")
        .unwrap();
    let items = flatten(&menus::for_ref(&history, remote));
    assert!(
        items.iter().any(|(_, v, t)| v == "branch-checkout" && t == "main"),
        "should offer the existing local branch: {items:?}"
    );
    // Now main is not where we stand, so both resets make sense and must be
    // told apart: one moves main, the other moves the branch we are on.
    assert!(
        items.iter().any(|(_, v, t)| v == "remote-reset-local" && t == "origin/main"),
        "should offer to move main itself onto origin/main: {items:?}"
    );
    assert!(
        items.iter().any(|(_, v, t)| v == "branch-reset-hard" && t == "origin/main"),
        "should also offer to move elsewhere onto origin/main: {items:?}"
    );
    assert!(
        items.iter().any(|(l, v, _)| v == "remote-reset-local" && l == "Reset main To This"),
        "the flat entry says main moves: {items:?}"
    );
    let labels = submenu_labels(&menus::for_ref(&history, remote));
    assert!(
        labels.iter().any(|l| l == "Reset elsewhere To This"),
        "and the submenu says elsewhere moves: {labels:?}"
    );

    let _ = std::fs::remove_dir_all(&remote_dir);
}

/// A branch is as good a starting point for a new branch as a commit is.
#[test]
fn every_ref_can_start_a_new_branch() {
    let (s, remote_dir) = with_remote("refbranch");
    s.git(&["tag", "v1.0"]);
    let history = s.history();

    for kind in [RefKind::LocalBranch, RefKind::RemoteBranch, RefKind::Tag] {
        let git_ref = history
            .refs
            .iter()
            .find(|r| r.kind == kind)
            .unwrap_or_else(|| panic!("a ref of kind {kind:?}"));
        let items = flatten(&menus::for_ref(&history, git_ref));
        let expected = git_ref.short_name.clone();
        assert!(
            items.iter().any(|(_, v, t)| v == "ref-branch" && *t == expected),
            "{kind:?} {expected} cannot start a branch: {items:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&remote_dir);
}

/// Moving where you stand onto another branch: the thing Git Extensions calls
/// "reset current branch to here", offered from the branch itself rather than
/// only from a commit.
#[test]
fn a_local_branch_offers_to_reset_the_current_branch_onto_it() {
    let s = Sandbox::new("resetontobranch");
    s.git(&["branch", "spare"]);
    s.git(&["checkout", "-q", "-b", "work"]);
    let history = s.history();

    let spare = history
        .refs
        .iter()
        .find(|r| r.kind == RefKind::LocalBranch && r.short_name == "spare")
        .expect("spare");
    let items = flatten(&menus::for_ref(&history, spare));

    for mode in ["branch-reset-soft", "branch-reset-mixed", "branch-reset-hard"] {
        assert!(
            items.iter().any(|(_, v, t)| v == mode && t == "spare"),
            "should offer {mode} onto spare: {items:?}"
        );
    }
    // The label names the branch that moves, not the one clicked: on a remote
    // chip there is a second reset beside this one that moves a different
    // branch, and "Reset To This" alone would not say which.
    let labels = submenu_labels(&menus::for_ref(&history, spare));
    assert!(
        labels.iter().any(|l| l == "Reset work To This"),
        "the submenu has to name the branch that moves: {labels:?}"
    );

    // On the branch you are already standing on there is nothing to move.
    let work = history
        .refs
        .iter()
        .find(|r| r.kind == RefKind::LocalBranch && r.short_name == "work")
        .expect("work");
    let verbs: Vec<String> =
        flatten(&menus::for_ref(&history, work)).into_iter().map(|(_, v, _)| v).collect();
    assert!(
        !verbs.iter().any(|v| v.starts_with("branch-reset")),
        "resetting a branch onto itself does nothing: {verbs:?}"
    );
}
