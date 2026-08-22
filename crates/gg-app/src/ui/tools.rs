//! Blame, file history, the reflog and submodules.
//!
//! Each is a dialog over the shared table rather than a window of its own: the
//! application is meant to be one window, and a tool that steals focus into a
//! second one breaks that as surely as an extra top-level would.

use std::rc::Rc;

use adw::prelude::*;
use gg_core::Repo;
use gg_core::git::actions::{GitAction, ResetMode};
use gg_core::git::{blame, log, reflog, submodule, worktree};
use gg_core::store::CommitStore;
use gtk::glib;

use crate::model::TextRow;
use crate::ui::dialogs;
use crate::ui::tables::{Column, TableDialog};
use crate::worker;

/// Format a unix timestamp the way the rest of the window does.
fn when(unix: i64) -> String {
    glib::DateTime::from_unix_local(unix)
        .and_then(|d| d.format("%Y-%m-%d %H:%M"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// Who last touched each line of a file.
pub fn show_blame(
    parent: &impl IsA<gtk::Widget>,
    repo: Repo,
    rev: String,
    path: String,
    on_pick: impl Fn(String) + 'static,
) {
    let dialog = TableDialog::new(
        &format!("Blame \u{2014} {path}"),
        vec![
            Column::new("Commit", 90).monospace(),
            Column::new("Author", 150).dim(),
            Column::new("Date", 130).dim(),
            Column::new("Line", 60).monospace().dim(),
            Column::new("Text", 400).monospace().expand(),
        ],
    );
    dialog.set_status("Reading\u{2026}");
    dialog.add_action("Show Commit", false, on_pick);
    dialog.present(parent);

    let target = Rc::clone(&dialog);
    let rx = worker::spawn(move || blame::blame(&repo.git, &rev, &path).map_err(|e| e.to_string()));
    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Ok(result)) => {
                let rows = result
                    .lines
                    .iter()
                    .map(|line| {
                        let commit = result.commit_of(line);
                        TextRow::new(
                            line.oid.to_hex(),
                            vec![
                                line.oid.short(8),
                                commit.map(|c| c.author.clone()).unwrap_or_default(),
                                commit.map(|c| when(c.author_time)).unwrap_or_default(),
                                line.line_no.to_string(),
                                line.text.clone(),
                            ],
                        )
                    })
                    .collect::<Vec<_>>();
                let count = rows.len();
                target.table.fill(rows);
                target.set_status(&format!(
                    "{count} lines \u{00b7} {} commits",
                    result.commits.len()
                ));
            }
            Ok(Err(error)) => target.set_status(&error),
            Err(_) => {}
        }
    });
}

/// Every commit that touched one path, renames followed.
pub fn show_file_history(
    parent: &impl IsA<gtk::Widget>,
    repo: Repo,
    path: String,
    on_pick: impl Fn(String) + 'static,
) {
    let dialog = TableDialog::new(
        &format!("History \u{2014} {path}"),
        vec![
            Column::new("Commit", 90).monospace(),
            Column::new("Date", 130).dim(),
            Column::new("Author", 150).dim(),
            Column::new("Subject", 420).expand(),
        ],
    );
    dialog.set_status("Reading\u{2026}");
    dialog.add_action("Show Commit", false, on_pick);
    dialog.present(parent);

    let target = Rc::clone(&dialog);
    let rx = worker::spawn(move || {
        let mut store = CommitStore::new();
        log::file_history(&repo.git, &path, 500, &mut store)
            .map(|ids| {
                ids.into_iter()
                    .map(|id| {
                        (
                            store.oid(id).to_hex(),
                            store.oid(id).short(8),
                            store.author_time(id),
                            store.author(id).map(|a| a.name.to_string()).unwrap_or_default(),
                            store.subject(id).to_string(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .map_err(|e| e.to_string())
    });
    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Ok(entries)) => {
                let count = entries.len();
                target.table.fill(
                    entries
                        .into_iter()
                        .map(|(full, short, time, author, subject)| {
                            TextRow::new(full, vec![short, when(time), author, subject])
                        })
                        .collect(),
                );
                target.set_status(&match count {
                    0 => "This path has no history".to_string(),
                    1 => "1 commit".to_string(),
                    n => format!("{n} commits"),
                });
            }
            Ok(Err(error)) => target.set_status(&error),
            Err(_) => {}
        }
    });
}

/// Where HEAD has been — the way back from a reset or a rebase.
pub fn show_reflog(
    parent: &(impl IsA<gtk::Widget> + Clone + 'static),
    repo: Repo,
    on_action: impl Fn(GitAction) + Clone + 'static,
    on_pick: impl Fn(String) + 'static,
) {
    let dialog = TableDialog::new(
        "Reflog",
        vec![
            Column::new("Position", 110).monospace().dim(),
            Column::new("Commit", 90).monospace(),
            Column::new("Operation", 130),
            Column::new("Date", 130).dim(),
            Column::new("Detail", 380).expand(),
        ],
    );
    dialog.set_status("Reading\u{2026}");

    dialog.add_action("Show Commit", false, on_pick);
    {
        let act = on_action.clone();
        dialog.add_action("Create Branch Here\u{2026}", false, {
            let parent = parent.clone();
            move |oid| {
                let act = act.clone();
                dialogs::ask_text(
                    &parent,
                    "Create Branch",
                    Some(&format!("At {}", &oid[..9.min(oid.len())])),
                    "branch name",
                    "",
                    "Create",
                    move |name| {
                        act(GitAction::CreateBranch { name, at: oid.clone(), checkout: true })
                    },
                );
            }
        });
    }
    {
        let act = on_action.clone();
        // The reason the reflog is worth a dialog at all.
        dialog.add_action("Reset Current Branch Here", true, move |oid| {
            act(GitAction::Reset { target: oid, mode: ResetMode::Hard })
        });
    }
    dialog.present(parent);

    let target = Rc::clone(&dialog);
    let rx = worker::spawn(move || reflog::read(&repo.git, "HEAD", 500).map_err(|e| e.to_string()));
    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Ok(entries)) => {
                let count = entries.len();
                target.table.fill(
                    entries
                        .into_iter()
                        .map(|e| {
                            TextRow::new(
                                e.oid.to_hex(),
                                vec![
                                    e.selector,
                                    e.oid.short(8),
                                    e.action,
                                    when(e.time),
                                    e.message,
                                ],
                            )
                        })
                        .collect(),
                );
                target.set_status(&format!("{count} entries \u{00b7} newest first"));
            }
            Ok(Err(error)) => target.set_status(&error),
            Err(_) => {}
        }
    });
}

/// The working trees attached to this repository.
pub fn show_worktrees(
    parent: &(impl IsA<gtk::Widget> + Clone + 'static),
    repo: Repo,
    on_action: impl Fn(GitAction) + Clone + 'static,
) {
    let dialog = TableDialog::new(
        "Working Trees",
        vec![
            Column::new("Path", 320).expand(),
            Column::new("Branch", 170),
            Column::new("Commit", 90).monospace(),
            Column::new("State", 140).dim(),
        ],
    );
    dialog.set_status("Reading\u{2026}");

    {
        let act = on_action.clone();
        let parent = parent.clone();
        dialog.add_action("Add\u{2026}", false, move |_| {
            let act = act.clone();
            let parent_for_chooser = parent.clone();
            dialogs::ask_text(
                &parent,
                "New Working Tree",
                Some("A branch to create there; leave empty to check out an existing one."),
                "branch name",
                "",
                "Choose Folder\u{2026}",
                move |branch| {
                    let act = act.clone();
                    let chooser =
                        gtk::FileDialog::builder().title("Where to put the working tree").build();
                    // A file chooser is parented to a window, not to any widget.
                    let window = parent_for_chooser.root().and_downcast::<gtk::Window>();
                    chooser.select_folder(
                        window.as_ref(),
                        gtk::gio::Cancellable::NONE,
                        move |result| {
                            if let Ok(folder) = result
                                && let Some(path) = folder.path()
                            {
                                act(GitAction::WorktreeAdd {
                                    path: path.to_string_lossy().into_owned(),
                                    at: "HEAD".into(),
                                    new_branch: (!branch.is_empty()).then(|| branch.clone()),
                                });
                            }
                        },
                    );
                },
            );
        });
    }
    {
        let act = on_action.clone();
        dialog.add_action("Remove", true, move |path| {
            act(GitAction::WorktreeRemove { path, force: false })
        });
    }
    {
        let act = on_action.clone();
        dialog.add_action("Prune Stale", false, move |_| act(GitAction::WorktreePrune));
    }
    dialog.present(parent);

    let target = Rc::clone(&dialog);
    let rx = worker::spawn(move || worktree::list(&repo.git).map_err(|e| e.to_string()));
    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Ok(list)) => {
                let count = list.len();
                target.table.fill(
                    list.into_iter()
                        .map(|w| {
                            let mut state = Vec::new();
                            if w.is_main {
                                state.push("main");
                            }
                            if w.bare {
                                state.push("bare");
                            }
                            if w.locked {
                                state.push("locked");
                            }
                            if w.prunable {
                                state.push("gone");
                            }
                            TextRow::new(
                                w.path.clone(),
                                vec![
                                    w.path,
                                    w.branch.unwrap_or_else(|| "(detached)".into()),
                                    w.oid.map(|o| o.short(8)).unwrap_or_default(),
                                    state.join(", "),
                                ],
                            )
                        })
                        .collect(),
                );
                target.set_status(&match count {
                    1 => "1 working tree".to_string(),
                    n => format!("{n} working trees"),
                });
            }
            Ok(Err(error)) => target.set_status(&error),
            Err(_) => {}
        }
    });
}

/// The submodules of this repository, and the state each is in.
pub fn show_submodules(
    parent: &impl IsA<gtk::Widget>,
    repo: Repo,
    on_action: impl Fn(GitAction) + Clone + 'static,
) {
    let dialog = TableDialog::new(
        "Submodules",
        vec![
            Column::new("State", 130),
            Column::new("Path", 260).expand(),
            Column::new("Commit", 90).monospace(),
            Column::new("Describes", 180).dim(),
        ],
    );
    dialog.set_status("Reading\u{2026}");
    {
        let act = on_action.clone();
        dialog.add_action("Update", false, move |path| {
            act(GitAction::SubmoduleUpdate { path: Some(path), init: false })
        });
    }
    {
        let act = on_action.clone();
        dialog.add_action("Initialise and Update", false, move |path| {
            act(GitAction::SubmoduleUpdate { path: Some(path), init: true })
        });
    }
    {
        let act = on_action.clone();
        dialog.add_action("Update All", false, move |_| {
            act(GitAction::SubmoduleUpdate { path: None, init: true })
        });
    }
    dialog.present(parent);

    let target = Rc::clone(&dialog);
    let rx = worker::spawn(move || submodule::list(&repo.git).map_err(|e| e.to_string()));
    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Ok(list)) => {
                let count = list.len();
                target.table.fill(
                    list.into_iter()
                        .map(|s| {
                            let state = match s.state {
                                submodule::SubmoduleState::NotInitialised => "Not initialised",
                                submodule::SubmoduleState::UpToDate => "Up to date",
                                submodule::SubmoduleState::Modified => "Different commit",
                                submodule::SubmoduleState::Conflicted => "Conflicted",
                            };
                            TextRow::new(
                                s.path.clone(),
                                vec![
                                    state.to_string(),
                                    s.path,
                                    s.oid.short(8),
                                    s.describe.unwrap_or_default(),
                                ],
                            )
                        })
                        .collect(),
                );
                target.set_status(&match count {
                    0 => "This repository has no submodules".to_string(),
                    1 => "1 submodule".to_string(),
                    n => format!("{n} submodules"),
                });
            }
            Ok(Err(error)) => target.set_status(&error),
            Err(_) => {}
        }
    });
}
