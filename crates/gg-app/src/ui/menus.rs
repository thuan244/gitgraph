//! The right-click menus.
//!
//! Every item routes through a single `win.git` action carrying `(verb, target)`,
//! rather than one action per operation. The menus are rebuilt on each click
//! because what they should offer depends on the row underneath — which commit,
//! which branch, whether the tree is dirty — and a static menu model cannot
//! express that.

use gg_core::History;
use gg_core::history::RowKind;
use gg_core::model::{GitRef, Head, RefKind};
use gtk::gio;
use gtk::prelude::*;

const ACTION: &str = "win.git";

fn item(label: &str, verb: &str, target: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(ACTION), Some(&(verb, target).to_variant()));
    item
}

/// The three ways to reset the current branch onto something, offered wherever
/// that something can be named: a commit, a local branch, a remote branch.
fn reset_options(prefix: &str, target: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append_item(&item("Keep Changes Staged (soft)", &format!("{prefix}-reset-soft"), target));
    menu.append_item(&item(
        "Keep Changes Unstaged (mixed)",
        &format!("{prefix}-reset-mixed"),
        target,
    ));
    menu.append_item(&item("Discard Changes (hard)", &format!("{prefix}-reset-hard"), target));
    menu
}

/// The three ways to merge, offered wherever a merge makes sense.
fn merge_options(prefix: &str, target: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append_item(&item("Merge", &format!("{prefix}-merge"), target));
    menu.append_item(&item("Merge Without Fast-forward", &format!("{prefix}-merge-noff"), target));
    menu.append_item(&item("Squash Merge", &format!("{prefix}-merge-squash"), target));
    menu
}

/// Menu for a row of the graph. `row` decides whether this is a commit, a stash,
/// or the uncommitted-changes entry.
pub fn for_row(history: &History, row: usize, marked: Option<&str>) -> gio::Menu {
    match history.meta[row].kind {
        RowKind::Uncommitted => for_uncommitted(history),
        RowKind::Stash(i) => for_stash(history, i as usize),
        RowKind::Commit => for_commit(history, row, marked),
    }
}

fn for_commit(history: &History, row: usize, marked: Option<&str>) -> gio::Menu {
    let oid = history.store.oid(history.meta[row].id).to_hex();
    let on_branch = history.head.as_ref().and_then(Head::branch_name).is_some();
    let menu = gio::Menu::new();

    let refs = gio::Menu::new();
    refs.append_item(&item("Create Branch Here\u{2026}", "ref-branch", &oid));
    refs.append_item(&item("Create Tag Here\u{2026}", "ref-tag", &oid));
    menu.append_section(None, &refs);

    let moves = gio::Menu::new();
    moves.append_item(&item("Checkout This Commit", "commit-checkout", &oid));
    if on_branch {
        // A submenu rather than a dialog with switches: the three ways to merge
        // are each one click, and the choice is visible before committing to it.
        moves.append_submenu(Some("Merge Into Current Branch"), &merge_options("commit", &oid));
        moves.append_item(&item("Rebase Current Branch Onto This", "commit-rebase", &oid));
    }
    menu.append_section(None, &moves);

    let apply = gio::Menu::new();
    apply.append_item(&item("Cherry-pick", "commit-cherry-pick", &oid));
    apply.append_item(&item("Revert", "commit-revert", &oid));
    menu.append_section(None, &apply);

    if on_branch {
        let rewrite = gio::Menu::new();
        rewrite.append_submenu(Some("Reset Current Branch To Here"), &reset_options("commit", &oid));
        rewrite.append_item(&item("Drop This Commit", "commit-drop", &oid));
        rewrite.append_item(&item("Rewrite From Here\u{2026}", "rebase-here", &oid));
        menu.append_section(None, &rewrite);
    }

    // Comparing two arbitrary commits is a two-step gesture: mark one, then pick
    // the other. A picker dialog would be worse — the graph is already the best
    // commit picker there is.
    let compare = gio::Menu::new();
    match marked {
        Some(marked) if marked != oid => {
            compare.append_item(&item(
                &format!("Compare With {} (marked)", &marked[..9.min(marked.len())]),
                "compare-with",
                &oid,
            ));
            compare.append_item(&item("Mark This Instead", "compare-mark", &oid));
        }
        _ => compare.append_item(&item("Mark For Comparison", "compare-mark", &oid)),
    }
    menu.append_section(None, &compare);

    let copy = gio::Menu::new();
    copy.append_item(&item("Copy Commit Hash", "copy-hash", &oid));
    copy.append_item(&item("Copy Subject", "copy-subject", &oid));
    menu.append_section(None, &copy);
    menu
}

fn for_uncommitted(history: &History) -> gio::Menu {
    let menu = gio::Menu::new();

    let stash = gio::Menu::new();
    stash.append_item(&item("Stash Changes\u{2026}", "wip-stash", ""));
    stash.append_item(&item("Stash Changes Including Untracked\u{2026}", "wip-stash-all", ""));
    menu.append_section(None, &stash);

    let reset = gio::Menu::new();
    reset.append_item(&item("Unstage Everything", "wip-reset-mixed", ""));
    reset.append_item(&item("Discard All Changes", "wip-reset-hard", ""));
    reset.append_item(&item("Delete Untracked Files", "wip-clean", ""));
    menu.append_section(None, &reset);

    if history.working.has_conflicts() {
        let conflict = gio::Menu::new();
        conflict.append_item(&item("Continue", "seq-continue", ""));
        conflict.append_item(&item("Abort", "seq-abort", ""));
        menu.append_section(Some("Conflicted"), &conflict);
    }
    menu
}

fn for_stash(history: &History, index: usize) -> gio::Menu {
    let Some(stash) = history.stashes.get(index) else { return gio::Menu::new() };
    let selector = stash.selector.clone();
    let menu = gio::Menu::new();

    let apply = gio::Menu::new();
    apply.append_item(&item("Apply", "stash-apply", &selector));
    apply.append_item(&item("Pop", "stash-pop", &selector));
    apply.append_item(&item("Branch From Stash\u{2026}", "stash-branch", &selector));
    menu.append_section(None, &apply);

    let remove = gio::Menu::new();
    remove.append_item(&item("Drop", "stash-drop", &selector));
    menu.append_section(None, &remove);

    let copy = gio::Menu::new();
    copy.append_item(&item("Copy Name", "copy-text", &selector));
    menu.append_section(None, &copy);
    menu
}

/// Menu for a branch, tag or stash label sitting on the graph.
pub fn for_ref(history: &History, git_ref: &GitRef) -> gio::Menu {
    let name = git_ref.short_name.clone();
    let current = history.head.as_ref().and_then(Head::branch_name).map(str::to_string);
    let on_branch = current.is_some();
    let is_current = current.as_deref() == Some(name.as_str());
    let menu = gio::Menu::new();

    match git_ref.kind {
        RefKind::LocalBranch => {
            let main = gio::Menu::new();
            if !is_current {
                main.append_item(&item("Checkout", "branch-checkout", &name));
                if on_branch {
                    main.append_submenu(
                        Some("Merge Into Current Branch"),
                        &merge_options("branch", &name),
                    );
                    main.append_item(&item("Rebase Current Branch Onto This", "branch-rebase", &name));
                    // Moving where you stand onto another branch. Named with
                    // the branch that moves, because on a remote chip there is
                    // a second reset right beside this one that moves a
                    // different branch.
                    if let Some(current) = &current {
                        main.append_submenu(
                            Some(&format!("Reset {current} To This")),
                            &reset_options("branch", &name),
                        );
                    }
                }
            }
            main.append_item(&item("Rename\u{2026}", "branch-rename", &name));
            menu.append_section(None, &main);

            let create = gio::Menu::new();
            create.append_item(&item("Create Branch From Here\u{2026}", "ref-branch", &name));
            create.append_item(&item("Create Tag Here\u{2026}", "ref-tag", &name));
            menu.append_section(None, &create);

            let remote = gio::Menu::new();
            remote.append_item(&item("Push", "branch-push", &name));
            remote.append_item(&item("Force Push (with lease)", "branch-push-force", &name));
            if is_current {
                remote.append_item(&item("Pull", "branch-pull", &name));
            }
            menu.append_section(None, &remote);

            if !is_current {
                let danger = gio::Menu::new();
                danger.append_item(&item("Delete", "branch-delete", &name));
                danger.append_item(&item("Delete (discard unmerged)", "branch-delete-force", &name));
                menu.append_section(None, &danger);
            }
        }
        RefKind::RemoteBranch => {
            // `git checkout -b X --track origin/X` always fails when a local X
            // already exists, so offering it in that case would be offering a
            // guaranteed error. What the user wants there is either the local
            // branch or to put it back onto the remote one.
            let local_name = name.split_once('/').map(|(_, rest)| rest).unwrap_or(&name).to_string();
            let local_exists = history
                .refs
                .iter()
                .any(|r| r.kind == RefKind::LocalBranch && r.short_name == local_name);
            let local_is_current = current.as_deref() == Some(local_name.as_str());

            let main = gio::Menu::new();
            if local_exists {
                if !local_is_current {
                    main.append_item(&item(
                        &format!("Checkout {local_name}"),
                        "branch-checkout",
                        &local_name,
                    ));
                }
                if !local_is_current {
                    main.append_item(&item(
                        &format!("Reset {local_name} To This"),
                        "remote-reset-local",
                        &name,
                    ));
                }
            } else {
                main.append_item(&item("Checkout As Local Branch", "remote-checkout", &name));
            }
            if let Some(current) = &current {
                if !local_is_current {
                    main.append_submenu(
                        Some("Merge Into Current Branch"),
                        &merge_options("branch", &name),
                    );
                }
                main.append_submenu(
                    Some(&format!("Reset {current} To This")),
                    &reset_options("branch", &name),
                );
            }
            menu.append_section(None, &main);

            let create = gio::Menu::new();
            create.append_item(&item("Create Branch From Here\u{2026}", "ref-branch", &name));
            menu.append_section(None, &create);

            let danger = gio::Menu::new();
            danger.append_item(&item("Delete On Remote", "remote-delete", &name));
            menu.append_section(None, &danger);
        }
        RefKind::Tag => {
            let main = gio::Menu::new();
            main.append_item(&item("Checkout This Tag", "tag-checkout", &name));
            main.append_item(&item("Create Branch From Here\u{2026}", "ref-branch", &name));
            main.append_item(&item("Push To Remote", "tag-push", &name));
            menu.append_section(None, &main);

            let danger = gio::Menu::new();
            danger.append_item(&item("Delete", "tag-delete", &name));
            menu.append_section(None, &danger);
        }
        RefKind::Stash => {}
    }

    let copy = gio::Menu::new();
    copy.append_item(&item("Copy Name", "copy-text", &name));
    menu.append_section(None, &copy);
    menu
}

/// Menu for one file. `can_stage` is true only in the working-tree listing,
/// where the index is something the user can move things into and out of.
pub fn for_file(path: &str, staged: bool, can_stage: bool) -> gio::Menu {
    let menu = gio::Menu::new();

    if can_stage {
        let staging = gio::Menu::new();
        if staged {
            staging.append_item(&item("Unstage", "file-unstage", path));
        } else {
            staging.append_item(&item("Stage", "file-stage", path));
        }
        menu.append_section(None, &staging);
    }

    let inspect = gio::Menu::new();
    inspect.append_item(&item("File History\u{2026}", "file-history", path));
    inspect.append_item(&item("Blame\u{2026}", "file-blame", path));
    menu.append_section(None, &inspect);

    if can_stage {
        let danger = gio::Menu::new();
        danger.append_item(&item("Discard Changes", "file-discard", path));
        menu.append_section(None, &danger);
    }

    let copy = gio::Menu::new();
    copy.append_item(&item("Copy Path", "copy-text", path));
    copy.append_item(&item("Open File", "file-open", path));
    menu.append_section(None, &copy);
    menu
}

/// The banner's buttons while a merge, rebase or cherry-pick is unfinished.
pub fn for_sequence() -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append_item(&item("Continue", "seq-continue", ""));
    menu.append_item(&item("Skip This Commit", "seq-skip", ""));
    menu.append_item(&item("Abort", "seq-abort", ""));
    menu
}

/// The banner's buttons during a bisect, where the question is about the commit
/// git has just checked out.
pub fn for_bisect() -> gio::Menu {
    let menu = gio::Menu::new();
    let verdict = gio::Menu::new();
    verdict.append_item(&item("This One Is Good", "bisect-good", ""));
    verdict.append_item(&item("This One Is Bad", "bisect-bad", ""));
    verdict.append_item(&item("Cannot Test This One", "bisect-skip", ""));
    menu.append_section(None, &verdict);
    let stop = gio::Menu::new();
    stop.append_item(&item("Stop Bisecting", "bisect-reset", ""));
    menu.append_section(None, &stop);
    menu
}
