//! The one window.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gg_core::git::actions::{GitAction, ResetMode, Step};
use gg_core::ci::{Conclusion, Session};
use gg_core::history::{LoadOptions, RowKind};
use gg_core::model::{Head, Oid, RefKind};
use gg_core::{History, Repo};
use gtk::{gdk, gio, glib};

use crate::model::HistoryModel;
use crate::ui::{ActionsPane, DetailsPane, DiffSide, RunChoice, commit_list, dialogs, menus, tools};
use crate::{config, landing, theme, worker};

pub struct Window {
    pub window: adw::ApplicationWindow,
    model: HistoryModel,
    selection: gtk::SingleSelection,
    view: gtk::ColumnView,
    details: Rc<DetailsPane>,
    actions: Rc<ActionsPane>,
    /// Commit details and the Actions tab share the lower half.
    bottom_stack: gtk::Stack,
    /// Hidden unless this repository can actually be watched.
    switcher_row: gtk::Box,
    /// The run being followed, shared with the pane that draws it.
    ci_session: crate::ui::SharedSession,
    /// The poll, alive only while a run is unfinished.
    ci_timer: RefCell<Option<glib::SourceId>>,
    /// Whether the run list is narrowed to the branch in hand.
    ci_branch_only: Cell<bool>,
    title: adw::WindowTitle,
    status: gtk::Label,
    spinner: gtk::Spinner,
    banner: adw::Banner,
    repo_button: gtk::MenuButton,
    fetch_button: adw::SplitButton,
    branch_button: gtk::DropDown,
    /// The branch names behind the switcher, in the order it shows them.
    branch_names: RefCell<Vec<String>>,
    /// The branch actually checked out, shared with the switcher's row factory
    /// so it can mark it. `None` while HEAD is detached.
    current_branch_name: Rc<RefCell<Option<String>>>,
    /// Set while the switcher is being refilled, so rebuilding it does not read
    /// as the user asking to check something out.
    filling_branches: Cell<bool>,
    commit_button: gtk::Button,
    commit_push_button: gtk::Button,
    pull_button: adw::SplitButton,
    push_button: gtk::Button,
    pull_label: gtk::Label,
    push_label: gtk::Label,
    repo: RefCell<Option<Repo>>,
    history: RefCell<Option<Arc<History>>>,
    /// Guards against firing a second write operation while one is running.
    busy: Cell<bool>,
    /// Environment that points git at our password helper, applied to every
    /// repository as it is opened.
    askpass_env: RefCell<Vec<(String, String)>>,
    /// Kept alive for as long as the window is: dropping it removes the socket.
    askpass: RefCell<Option<crate::askpass::Askpass>>,
    /// One end of a comparison the user is building, set by "Mark For
    /// Comparison" and consumed by "Compare With".
    marked: RefCell<Option<String>>,
    /// The comparison currently on show, if any. While set, the details pane is
    /// showing a range rather than a row of the graph.
    comparison: RefCell<Option<(String, String)>>,
}

impl Window {
    pub fn new(app: &adw::Application) -> Rc<Self> {
        // The callbacks need the window, which does not exist yet, so they are
        // routed through a cell that is filled in once it does.
        let slot: Rc<RefCell<Option<Rc<Window>>>> = Rc::new(RefCell::new(None));

        let row_menu: commit_list::OnRowMenu = {
            let slot = Rc::clone(&slot);
            Rc::new(move |row, widget, x, y| {
                if let Some(window) = slot.borrow().as_ref() {
                    window.show_row_menu(row, widget, x, y);
                }
            })
        };
        let ref_menu: crate::ui::ref_chip::OnMenu = {
            let slot = Rc::clone(&slot);
            Rc::new(move |full_name, widget, x, y| {
                if let Some(window) = slot.borrow().as_ref() {
                    window.show_ref_menu(&full_name, widget, x, y);
                }
            })
        };

        let list = commit_list::build(row_menu, ref_menu);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .child(&list.view)
            .build();

        let title = adw::WindowTitle::new("nw-git-graph", "no repository");
        let repo_button = gtk::MenuButton::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("folder-open-symbolic")
                    .label("Open")
                    .build(),
            )
            .tooltip_text("Switch repository, or open, clone and create one")
            .menu_model(&repository_menu())
            .build();

        // Switching branch is the commonest thing after looking at the graph,
        // and hunting for the right label on the right row to right-click is a
        // poor way to do it.
        let branch_button = gtk::DropDown::from_strings(&[]);
        branch_button.set_tooltip_text(Some("Checked-out branch \u{2014} pick another to switch"));
        branch_button.set_enable_search(true);
        branch_button.set_expression(Some(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            None::<gtk::Expression>,
            "string",
        )));
        branch_button.set_visible(false);
        let (refresh, _) = tool_button("nwgg-reload-symbolic", "Reload", "Reload (Ctrl+R)", "");
        // The everyday operations sit in the header rather than behind the menu,
        // each captioned: six variations on an arrow are hard to tell apart from
        // the picture alone. The icons are drawn for this application — fetch
        // stops at a bare line, pull and push meet a commit dot — so they use
        // the same vocabulary as the graph.
        let (commit, _) =
            tool_button("nwgg-commit-symbolic", "Commit", "Commit the staged changes", "commit");
        let (commit_push, _) = tool_button(
            "nwgg-commit-push-symbolic",
            "Commit & Push",
            "Commit, then push the current branch",
            "commit-push",
        );
        let commit_group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        commit_group.add_css_class("linked");
        commit_group.append(&commit);
        commit_group.append(&commit_push);

        // A split button: the plain click only brings things in, while the
        // variants that *delete* refs sit behind the arrow where they have to be
        // chosen on purpose.
        let fetch = adw::SplitButton::builder()
            .child(&tool_content("nwgg-fetch-symbolic", "Fetch"))
            .tooltip_text("Fetch from all remotes")
            .dropdown_tooltip("More fetch options")
            .menu_model(&fetch_menu(&[]))
            .build();
        fetch.add_css_class("tool-button");
        // A split button in a header bar is flat by default, which left Fetch
        // looking unlike every other button beside it.
        fetch.add_css_class("raised");
        fetch.set_action_name(Some("win.git"));
        fetch.set_action_target_value(Some(&("fetch", "").to_variant()));
        // Pull carries the choice that decides what your history looks like
        // afterwards, so merge, rebase and fast-forward-only are one click from
        // the button rather than three clicks into a dialog.
        let pull_content = tool_content("nwgg-pull-symbolic", "Pull");
        let pull_label = pull_content
            .last_child()
            .and_downcast::<gtk::Label>()
            .expect("tool_content ends with its caption");
        let pull = adw::SplitButton::builder()
            .child(&pull_content)
            .tooltip_text("Pull into the current branch")
            .dropdown_tooltip("Merge, rebase, or fast-forward only")
            .menu_model(&pull_menu())
            .build();
        pull.add_css_class("tool-button");
        pull.add_css_class("raised");
        pull.set_action_name(Some("win.git"));
        pull.set_action_target_value(Some(&("pull", "").to_variant()));
        let (push, push_label) =
            tool_button("nwgg-push-symbolic", "Push", "Push the current branch", "push");
        // Push joins Commit and Commit & Push: the three of them are one
        // sequence of thought, and Pull is not part of it.
        commit_group.append(&push);

        let remote_group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        remote_group.add_css_class("linked");
        remote_group.append(&pull);

        // Fetch and Reload both answer "show me what is actually there now",
        // and neither writes anything, so they sit beside the repository and
        // branch pickers rather than among the actions that change the tree.
        let sync_group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sync_group.add_css_class("linked");
        sync_group.append(&refresh);
        sync_group.append(&fetch);

        let menu = gio::Menu::new();

        let tools = gio::Menu::new();
        tools.append_item(&menu_item("Reflog\u{2026}", "reflog"));
        tools.append_item(&menu_item("Submodules\u{2026}", "submodules"));
        tools.append_item(&menu_item("Working Trees\u{2026}", "worktrees"));
        tools.append_item(&menu_item("Bisect\u{2026}", "bisect-start"));
        menu.append_section(Some("Tools"), &tools);

        let repository = gio::Menu::new();
        repository.append_item(&menu_item("Repository Settings\u{2026}", "repo-settings"));
        repository.append_item(&menu_item("Create Patches\u{2026}", "patch-create"));
        repository.append_item(&menu_item("Apply Patch\u{2026}", "patch-apply"));
        repository.append_item(&menu_item("Export Archive\u{2026}", "archive"));
        repository.append_item(&menu_item("Repack Repository", "gc"));
        menu.append_section(Some("Repository"), &repository);

        let appearance = gio::Menu::new();
        appearance.append(Some("Follow System"), Some("win.color-scheme::system"));
        appearance.append(Some("Light"), Some("win.color-scheme::light"));
        appearance.append(Some("Dark"), Some("win.color-scheme::dark"));
        menu.append_section(Some("Appearance"), &appearance);

        let other = gio::Menu::new();
        other.append(Some("Reload"), Some("win.reload"));
        menu.append_section(None, &other);
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main menu")
            .menu_model(&menu)
            .build();

        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);

        let header = adw::HeaderBar::builder().title_widget(&title).build();
        header.pack_start(&repo_button);
        header.pack_start(&branch_button);
        header.pack_start(&sync_group);
        // pack_end fills from the right, so the first packed sits furthest over.
        header.pack_end(&menu_button);
        header.pack_end(&remote_group);
        header.pack_end(&commit_group);
        header.pack_end(&spinner);

        let banner = adw::Banner::new("");
        banner.set_revealed(false);

        let status = gtk::Label::builder().xalign(0.0).build();
        status.add_css_class("dim-label");
        status.add_css_class("caption");
        status.set_margin_start(8);
        status.set_margin_end(8);
        status.set_margin_top(3);
        status.set_margin_bottom(3);

        let details = DetailsPane::new();

        // The Actions tab shares the lower half with the commit details rather
        // than taking room from the graph, which is still what the window is
        // for.
        let ci_session: crate::ui::SharedSession = Rc::new(RefCell::new(None));
        let actions = {
            let slot = Rc::clone(&slot);
            let dispatching = Rc::clone(&slot);
            let picking = Rc::clone(&slot);
            let logging = Rc::clone(&slot);
            ActionsPane::new(
                Rc::clone(&ci_session),
                Rc::new(move || {
                    if let Some(window) = slot.borrow().as_ref() {
                        window.start_ci_session();
                    }
                }),
                Rc::new(move || {
                    if let Some(window) = dispatching.borrow().as_ref() {
                        window.open_run_workflow();
                    }
                }),
                Rc::new(move |choice| {
                    if let Some(window) = picking.borrow().as_ref() {
                        match choice {
                            RunChoice::Open(id) => window.open_ci_run(id),
                            RunChoice::Filter { branch_only } => {
                                window.ci_branch_only.set(branch_only);
                                window.start_ci_session();
                            }
                        }
                    }
                }),
                Rc::new(move |job_id| {
                    if let Some(window) = logging.borrow().as_ref() {
                        window.fetch_ci_log(job_id);
                    }
                }),
            )
        };

        let bottom_stack = gtk::Stack::new();
        bottom_stack.add_titled(&details.root, Some("commit"), "Commit");
        bottom_stack.add_titled(&actions.root, Some("actions"), "Actions");
        let switcher = gtk::StackSwitcher::builder()
            .stack(&bottom_stack)
            .halign(gtk::Align::Start)
            .build();
        // Hidden until a repository turns out to have gh available: one tab is
        // not a choice, and the switcher would only be clutter.
        let switcher_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        switcher_row.set_margin_start(6);
        switcher_row.set_margin_end(6);
        switcher_row.set_margin_top(4);
        switcher_row.set_margin_bottom(2);
        switcher_row.append(&switcher);
        // The Actions controls share this row instead of taking one of their
        // own; they show and hide with the tab they belong to.
        switcher_row.append(&actions.bar);
        switcher_row.set_visible(false);

        {
            let bar = actions.bar.clone();
            bottom_stack.connect_visible_child_name_notify(move |stack| {
                bar.set_visible(stack.visible_child_name().as_deref() == Some("actions"));
            });
        }

        let bottom = gtk::Box::new(gtk::Orientation::Vertical, 0);
        bottom.append(&switcher_row);
        bottom.append(&bottom_stack);

        let split = gtk::Paned::builder()
            .orientation(gtk::Orientation::Vertical)
            .position(config::get_i32("split-position").unwrap_or(360))
            .resize_start_child(true)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .start_child(&scroller)
            .end_child(&bottom)
            .build();

        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&banner);
        body.append(&split);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&status);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&body));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .default_width(config::get_i32("window-width").unwrap_or(1250))
            .default_height(config::get_i32("window-height").unwrap_or(820))
            .title("nw-git-graph")
            .content(&toolbar)
            .build();

        let this = Rc::new(Window {
            window,
            model: list.model,
            selection: list.selection,
            view: list.view,
            details,
            actions,
            bottom_stack,
            switcher_row,
            ci_session,
            ci_timer: RefCell::new(None),
            ci_branch_only: Cell::new(true),
            title,
            status,
            spinner,
            banner,
            repo_button,
            fetch_button: fetch,
            branch_button,
            branch_names: RefCell::new(Vec::new()),
            current_branch_name: Rc::new(RefCell::new(None)),
            filling_branches: Cell::new(false),
            commit_button: commit,
            commit_push_button: commit_push,
            pull_button: pull,
            push_button: push,
            pull_label,
            push_label,
            repo: RefCell::new(None),
            history: RefCell::new(None),
            busy: Cell::new(false),
            askpass_env: RefCell::new(Vec::new()),
            askpass: RefCell::new(None),
            marked: RefCell::new(None),
            comparison: RefCell::new(None),
        });
        slot.replace(Some(Rc::clone(&this)));

        this.install_askpass();
        this.connect_branch_switcher();
        this.connect_selection();
        this.connect_details();
        this.install_actions(app, refresh);
        this.install_theme_actions(app);
        this.remember_geometry(split);
        this
    }

    // ---- GitHub Actions ------------------------------------------------
    //
    // One run, followed from the moment the user asks until it ends. Nothing
    // polls unless a run is actually going, so a window left open all day costs
    // nothing.

    /// How often to ask, once a run is being followed.
    const CI_POLL_SECONDS: u32 = 30;
    /// How many recent runs the picker offers.
    const CI_RUN_LIMIT: usize = 5;
    /// How much of one job's log to keep. Its tail: a failure explains itself
    /// at the end, and a toolchain install can produce megabytes of prologue.
    const CI_LOG_LIMIT: usize = 512 * 1024;

    /// Show the Actions tab only where it can work.
    /// Pull from the tracked remote without asking anything.
    fn pull_now(self: &Rc<Self>, rebase: bool, ff_only: bool) {
        let Some(branch) = self.current_branch() else {
            dialogs::error(
                &self.window,
                "Not on a branch",
                "HEAD is detached, so there is nothing to pull into. Check out a branch \
                 first.",
                None,
            );
            return;
        };
        let remote = self.remote_for(&branch);
        if remote.is_empty() {
            dialogs::error(
                &self.window,
                "No remote",
                "This repository has no remote configured, so there is nowhere to pull from.",
                None,
            );
            return;
        }
        // Follow the upstream when there is one: a branch tracking
        // origin/main pulls main, whatever it is called locally.
        let remote_branch = self
            .upstream_of(&branch)
            .and_then(|u| u.split_once('/').map(|(_, b)| b.to_string()))
            .unwrap_or_else(|| branch.clone());
        self.run(GitAction::Pull { remote, branch: remote_branch, rebase, ff_only });
    }

    fn refresh_ci_availability(self: &Rc<Self>) {
        let Some(path) = self.repo.borrow().as_ref().map(|r| r.work_tree.clone()) else {
            self.switcher_row.set_visible(false);
            return;
        };
        let rx = worker::ci_ready(path);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let ready = rx.recv().await.unwrap_or(false);
            this.switcher_row.set_visible(ready);
            if !ready {
                this.bottom_stack.set_visible_child_name("commit");
            }
        });
    }

    /// Begin following whatever is running on the current branch.
    ///
    /// This is also where the previous session's log is thrown away. Not when
    /// the last run ended: the whole point is that the user is elsewhere when
    /// that happens, and coming back to an empty pane would lose exactly the
    /// output they were called back to read.
    fn start_ci_session(self: &Rc<Self>) {
        self.stop_ci_timer();
        self.ci_session.replace(None);
        self.actions.clear();

        let Some(path) = self.repo.borrow().as_ref().map(|r| r.work_tree.clone()) else { return };
        let branch = self.current_branch_name.borrow().clone();
        // Narrowed to the branch in hand by default, because that is where the
        // run you are waiting for is. A detached HEAD has no branch to narrow
        // to, so it sees everything.
        let filter = match (self.ci_branch_only.get(), &branch) {
            (true, Some(branch)) => Some(branch.clone()),
            _ => None,
        };

        self.actions.set_status("Looking for runs\u{2026}");
        let rx = worker::ci_recent_runs(path, filter.clone(), Self::CI_RUN_LIMIT);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let runs = match rx.recv().await {
                Ok(Ok(runs)) => runs,
                Ok(Err(error)) => {
                    this.actions.set_status(&error);
                    return;
                }
                Err(_) => return,
            };

            if runs.is_empty() {
                this.actions.set_runs(Vec::new(), filter.as_deref(), None);
                this.actions.set_status(&match &filter {
                    Some(branch) => format!("No workflow runs on {branch}."),
                    None => "This repository has no workflow runs.".to_string(),
                });
                return;
            }

            // Whatever is still going, else the newest — which after a failed
            // build is the failed build, and is what someone opening this tab
            // has come to read.
            let opening = runs
                .iter()
                .find(|r| r.phase != gg_core::ci::Phase::Done)
                .unwrap_or(&runs[0])
                .id;
            this.actions.set_runs(runs, filter.as_deref(), Some(opening));
            this.open_ci_run(opening);
        });
    }

    /// Show one run: follow it if it is still going, read it if it is over.
    fn open_ci_run(self: &Rc<Self>, run_id: u64) {
        self.stop_ci_timer();
        self.ci_session.replace(None);
        self.actions.clear();
        self.actions.mark_run(run_id);
        self.actions.set_status("Reading the run\u{2026}");

        let Some(path) = self.repo.borrow().as_ref().map(|r| r.work_tree.clone()) else { return };
        let rx = worker::ci_snapshot(path, run_id);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let snapshot = match rx.recv().await {
                Ok(Ok(snapshot)) => snapshot,
                Ok(Err(error)) => {
                    this.actions.set_status(&error);
                    return;
                }
                Err(_) => return,
            };

            let run = snapshot.run.clone();
            let mut session = Session::new(run.clone());
            session.apply(snapshot);
            let over = session.finished().is_some();
            this.ci_session.replace(Some(session));

            this.actions.set_subtitle(&run.title);
            this.actions.set_status(&match (over, run.conclusion.as_ref()) {
                (true, Some(c)) => format!("{} #{} {}", run.workflow, run.number, c.describe()),
                (true, None) => format!("{} #{} finished", run.workflow, run.number),
                (false, _) => format!("{} #{} \u{2014} following", run.workflow, run.number),
            });
            this.actions.refresh();

            // Only a run that is still going is worth asking GitHub about again.
            if !over {
                this.start_ci_timer();
            }
        });
    }

    /// Read one job's log, because somebody is looking at it.
    fn fetch_ci_log(self: &Rc<Self>, job_id: u64) {
        let Some(path) = self.repo.borrow().as_ref().map(|r| r.work_tree.clone()) else { return };
        let name = {
            let mut session = self.ci_session.borrow_mut();
            let Some(session) = session.as_mut() else { return };
            // Already held, already asked for, or not finished yet.
            if !session.request_log(job_id) {
                return;
            }
            session
                .jobs()
                .iter()
                .find(|j| j.id == job_id)
                .map(|j| j.name.clone())
                .unwrap_or_default()
        };

        let rx = worker::ci_job_log(path, job_id, name, Self::CI_LOG_LIMIT);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Ok((job_id, result)) = rx.recv().await else { return };
            let text =
                result.unwrap_or_else(|error| format!("Could not read this log.\n\n{error}"));
            if let Some(session) = this.ci_session.borrow_mut().as_mut() {
                session.store_log(job_id, text);
            }
            this.actions.refresh();
        });
    }

    fn poll_ci(self: &Rc<Self>) {
        let path = self.repo.borrow().as_ref().map(|r| r.work_tree.clone());
        let run_id = self.ci_session.borrow().as_ref().map(|s| s.run().id);
        let (Some(path), Some(run_id)) = (path, run_id) else { return };

        let rx = worker::ci_snapshot(path.clone(), run_id);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Ok(result) = rx.recv().await else { return };
            let snapshot = match result {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    // Stop rather than hammer an endpoint that is refusing us.
                    this.actions.set_status(&error);
                    this.stop_ci_timer();
                    return;
                }
            };

            let progress = match this.ci_session.borrow_mut().as_mut() {
                Some(session) => session.apply(snapshot),
                None => return,
            };
            this.actions.refresh();

            if let Some(outcome) = progress.finished {
                this.stop_ci_timer();
                this.announce_ci_result(&outcome);
            }
        });
    }

    /// The reason the tab exists: say so loudly enough to be noticed from
    /// another application.
    fn announce_ci_result(self: &Rc<Self>, outcome: &Conclusion) {
        let Some((workflow, number, title)) = self.ci_session.borrow().as_ref().map(|s| {
            (s.run().workflow.clone(), s.run().number, s.run().title.clone())
        }) else {
            return;
        };

        let heading = format!("{workflow} #{number} {}", outcome.describe());
        self.actions.set_status(&heading);

        let notification = gio::Notification::new(&heading);
        notification.set_body(Some(&title));
        notification.set_icon(&gio::ThemedIcon::new("dev.nwgg.GitGraph"));
        // A failure has to survive being missed for a minute; GNOME keeps an
        // urgent notification on screen instead of sliding it away.
        notification.set_priority(if outcome.is_good() {
            gio::NotificationPriority::Normal
        } else {
            gio::NotificationPriority::Urgent
        });
        if let Some(app) = self.window.application() {
            app.send_notification(Some("ci-run"), &notification);
        }
    }

    /// Which account this repository belongs to.
    fn open_repo_settings(self: &Rc<Self>) {
        let Some(repo) = self.repo.borrow().as_ref().map(|r| (r.work_tree.clone(), r.name()))
        else {
            return;
        };
        let (path, name) = repo;

        let rx = worker::repo_account(path.clone());
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Ok(account) = rx.recv().await else { return };
            let saving = Rc::clone(&this);
            let path = path.clone();
            crate::ui::RepoSettings::show(
                &this.window,
                &name,
                account.current,
                account.keys,
                account.accounts,
                Rc::new(move |wanted| {
                    let rx = worker::set_repo_account(path.clone(), wanted);
                    let this = Rc::clone(&saving);
                    glib::spawn_future_local(async move {
                        match rx.recv().await {
                            Ok(Ok(())) => {
                                // The Actions tab looks through whichever gh
                                // account was just chosen, so it has to be
                                // asked again.
                                this.refresh_ci_availability();
                                this.reload();
                            }
                            Ok(Err(error)) => dialogs::error(
                                &this.window,
                                "Could not save the settings",
                                &error,
                                None,
                            ),
                            Err(_) => {}
                        }
                    });
                }),
            );
        });
    }

    /// Offer to run a workflow: pick one, fill in what it declares, dispatch.
    fn open_run_workflow(self: &Rc<Self>) {
        let Some(path) = self.repo.borrow().as_ref().map(|r| r.work_tree.clone()) else { return };
        self.actions.set_status("Reading the workflow list\u{2026}");

        let rx = worker::ci_workflows(path.clone());
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let workflows = match rx.recv().await {
                Ok(Ok(list)) if !list.is_empty() => list,
                Ok(Ok(_)) => {
                    this.actions.set_status("This repository has no workflows.");
                    return;
                }
                Ok(Err(error)) => {
                    this.actions.set_status(&error);
                    return;
                }
                Err(_) => return,
            };
            this.actions.set_status("");

            let default_ref = this
                .current_branch_name
                .borrow()
                .clone()
                .unwrap_or_else(|| "main".to_string());
            // The commit under the cursor, offered as a one-click fill: asking
            // for an old build back means naming the commit it was built from.
            let selected = this.selected_commit_oid().map(|oid| oid.to_string());
            let suggested = this
                .tip_for_dispatch(&default_ref)
                .map(|(name, oid)| (name, oid.to_string()));

            let dialog: Rc<RefCell<Option<Rc<crate::ui::RunWorkflow>>>> =
                Rc::new(RefCell::new(None));

            let picked = {
                let this = Rc::clone(&this);
                let path = path.clone();
                let dialog = Rc::clone(&dialog);
                Rc::new(move |workflow_id: u64| {
                    let rx = worker::ci_dispatch_inputs(path.clone(), workflow_id);
                    let dialog = Rc::clone(&dialog);
                    let this = Rc::clone(&this);
                    glib::spawn_future_local(async move {
                        let Ok((_, result)) = rx.recv().await else { return };
                        match result {
                            Ok(dispatch) => {
                                if let Some(d) = dialog.borrow().as_ref() {
                                    d.set_dispatch(dispatch);
                                }
                            }
                            Err(error) => this.actions.set_status(&error),
                        }
                    });
                }) as Rc<dyn Fn(u64)>
            };

            let run = {
                let this = Rc::clone(&this);
                let path = path.clone();
                let dialog = Rc::clone(&dialog);
                Rc::new(
                    move |workflow_id: u64, git_ref: String, inputs: Vec<(String, String)>| {
                        if let Some(d) = dialog.borrow().as_ref() {
                            d.close();
                        }
                        this.dispatch_workflow(path.clone(), workflow_id, git_ref, inputs);
                    },
                ) as Rc<dyn Fn(u64, String, Vec<(String, String)>)>
            };

            let built = crate::ui::RunWorkflow::show(
                &this.window,
                workflows,
                &default_ref,
                selected,
                suggested,
                picked,
                run,
            );
            dialog.replace(Some(built));
        });
    }

    /// Send the dispatch, then follow whatever run it produced.
    fn dispatch_workflow(
        self: &Rc<Self>,
        path: PathBuf,
        workflow_id: u64,
        git_ref: String,
        inputs: Vec<(String, String)>,
    ) {
        self.stop_ci_timer();
        self.ci_session.replace(None);
        self.actions.clear();
        self.bottom_stack.set_visible_child_name("actions");
        self.actions.set_status("Asking GitHub to start it\u{2026}");

        let rx = worker::ci_dispatch(path, workflow_id, git_ref, inputs);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(Some(run))) => {
                    this.actions
                        .set_status(&format!("{} #{} \u{2014} following", run.workflow, run.number));
                    this.actions.set_subtitle(&run.title);
                    this.ci_session.replace(Some(Session::new(run)));
                    this.poll_ci();
                    this.start_ci_timer();
                }
                // The dispatch went through; only the hunt for its run did not.
                Ok(Ok(None)) => this.actions.set_status(
                    "Started, but the new run has not appeared yet. Press Check for a Run.",
                ),
                Ok(Err(error)) => this.actions.set_status(&error),
                Err(_) => {}
            }
        });
    }

    /// The commit at the tip of what a dispatch would run against.
    ///
    /// The upstream for preference — `origin/main` rather than the local
    /// `main` — because a workflow redeploys a build made from what GitHub
    /// has, and the local branch can be ahead of it.
    fn tip_for_dispatch(&self, branch: &str) -> Option<(String, Oid)> {
        let history = self.history.borrow();
        let history = history.as_ref()?;
        let upstream = history
            .refs
            .iter()
            .find(|r| r.kind == RefKind::LocalBranch && r.short_name == branch)
            .and_then(|r| r.tracking.upstream.clone());

        if let Some(name) = upstream
            && let Some(git_ref) = history
                .refs
                .iter()
                .find(|r| r.kind == RefKind::RemoteBranch && r.short_name == name)
        {
            return Some((git_ref.short_name.clone(), git_ref.target));
        }
        history
            .refs
            .iter()
            .find(|r| r.kind == RefKind::LocalBranch && r.short_name == branch)
            .map(|r| (r.short_name.clone(), r.target))
    }

    /// The commit currently selected in the graph, if a real one is.
    fn selected_commit_oid(&self) -> Option<Oid> {
        let history = self.history.borrow();
        let history = history.as_ref()?;
        let row = self.selection.selected();
        if row == gtk::INVALID_LIST_POSITION {
            return None;
        }
        commit_oid_at(history, row as usize)
    }

    fn start_ci_timer(self: &Rc<Self>) {
        let this = Rc::clone(self);
        let id = glib::timeout_add_seconds_local(Self::CI_POLL_SECONDS, move || {
            this.poll_ci();
            glib::ControlFlow::Continue
        });
        self.ci_timer.replace(Some(id));
    }

    /// Development hook: open the tab and start a session without a click.
    ///
    /// It deliberately cannot send a test notification. It used to, and that
    /// put a notification reading "Deploy failed" on a real desktop while its
    /// owner was working — a false alarm from the one feature whose whole job
    /// is to be trusted when it interrupts you. The notification path is
    /// covered by tests and by watching a real run instead.
    #[cfg(feature = "memprobe")]
    pub fn ci_demo(self: &Rc<Self>, what: &str) {
        match what {
            "settings" => self.open_repo_settings(),
            "dispatch" => {
                self.bottom_stack.set_visible_child_name("actions");
                self.open_run_workflow();
            }
            _ => {
                self.bottom_stack.set_visible_child_name("actions");
                self.start_ci_session();
            }
        }
    }

    fn stop_ci_timer(&self) {
        if let Some(id) = self.ci_timer.take() {
            id.remove();
        }
    }

    fn connect_branch_switcher(self: &Rc<Self>) {
        // The popup rows are drawn by hand so the branch already checked out can
        // be marked. A plain string list gives no way to say "this one".
        let current = Rc::clone(&self.current_branch_name);
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let tick = gtk::Image::from_icon_name("object-select-symbolic");
            tick.set_pixel_size(14);
            row.append(&tick);
            let label = gtk::Label::builder().xalign(0.0).hexpand(true).build();
            row.append(&label);
            item.set_child(Some(&row));
        });
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let row = item.child().and_downcast::<gtk::Box>().unwrap();
            let tick = row.first_child().and_downcast::<gtk::Image>().unwrap();
            let label = tick.next_sibling().and_downcast::<gtk::Label>().unwrap();

            let text = item
                .item()
                .and_downcast::<gtk::StringObject>()
                .map(|s| s.string().to_string())
                .unwrap_or_default();
            let is_current = current.borrow().as_deref() == Some(text.as_str());
            label.set_text(&text);
            // The tick keeps its space either way, so the names stay aligned.
            tick.set_opacity(if is_current { 1.0 } else { 0.0 });
            label.remove_css_class("branch-current");
            label.remove_css_class("dim-label");
            if is_current {
                label.add_css_class("branch-current");
            } else if text.starts_with('(') {
                // The detached placeholder is a state, not somewhere to go.
                label.add_css_class("dim-label");
            }
        });
        self.branch_button.set_list_factory(Some(&factory));

        let this = Rc::clone(self);
        self.branch_button.connect_selected_notify(move |chooser| {
            if this.filling_branches.get() {
                return;
            }
            let names = this.branch_names.borrow();
            let Some(name) = names.get(chooser.selected() as usize).cloned() else { return };
            drop(names);
            // `(detached at abc1234)` is a label, not a ref; checking it out
            // would just hand git a name it cannot resolve.
            if name.starts_with('(') {
                return;
            }
            if this.current_branch().as_deref() == Some(name.as_str()) {
                return;
            }
            this.run(GitAction::Checkout { target: name });
        });
    }

    /// Refill the switcher from the loaded repository.
    fn fill_branch_switcher(&self, history: &History) {
        let mut names: Vec<String> = history
            .refs
            .iter()
            .filter(|r| r.kind == RefKind::LocalBranch)
            .map(|r| r.short_name.clone())
            .collect();
        names.sort();

        let current = history.head.as_ref().and_then(Head::branch_name).map(str::to_string);
        // A branch with no commits yet has no ref, so it is missing from the
        // list above even though it is where we are.
        if let Some(current) = &current
            && !names.iter().any(|n| n == current)
        {
            names.insert(0, current.clone());
        }
        // A detached HEAD is not a branch, but the switcher still has to say
        // where we are rather than pointing at some branch we are not on.
        let detached = match (&current, &history.head) {
            (None, Some(Head::Detached { oid })) => Some(format!("(detached at {})", oid.short(7))),
            _ => None,
        };
        if let Some(label) = &detached {
            names.insert(0, label.clone());
        }

        self.current_branch_name.replace(current.clone());

        self.filling_branches.set(true);
        let model = gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
        self.branch_button.set_model(Some(&model));
        let selected = match (&detached, &current) {
            (Some(_), _) => 0,
            (None, Some(current)) => names.iter().position(|n| n == current).unwrap_or(0),
            _ => 0,
        };
        self.branch_button.set_selected(selected as u32);
        self.filling_branches.set(false);

        self.branch_button.set_visible(!names.is_empty());
        *self.branch_names.borrow_mut() = names;
    }

    /// Start answering git's password prompts in this window.
    ///
    /// ssh-agent and the user's credential helper handle almost everything;
    /// this is what stops an HTTPS remote on a machine with neither from failing
    /// with nothing but "could not read Username".
    fn install_askpass(self: &Rc<Self>) {
        let Some((server, requests)) = crate::askpass::start() else {
            // No helper binary next to us. git keeps its own behaviour, which is
            // to fail rather than hang, and that is an acceptable fallback.
            return;
        };
        self.askpass_env.replace(server.env());
        self.askpass.replace(Some(server));
        let this = Rc::clone(self);

        glib::spawn_future_local(async move {
            while let Ok(request) = requests.recv().await {
                let reply = request.reply.clone();
                dialogs::ask_password(&this.window, &request.prompt, move |answer| {
                    // The helper is blocked on this, so it must always be told
                    // something — including that the user said no.
                    let _ = reply.send_blocking(answer);
                });
            }
        });
    }

    // ---- loading -------------------------------------------------------

    pub fn open(self: &Rc<Self>, path: PathBuf) {
        self.set_busy(true, "Loading\u{2026}");
        let rx = worker::load(path, LoadOptions::default());
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            if let Ok(message) = rx.recv().await {
                this.set_busy(false, "");
                match message {
                    worker::Message::Loaded(loaded) => this.show(*loaded),
                    worker::Message::Failed(error) => {
                        this.status.set_text(&error);
                        dialogs::error(&this.window, "Could not open repository", &error, None);
                    }
                }
            }
        });
    }

    pub fn reload(self: &Rc<Self>) {
        let path = self.repo.borrow().as_ref().map(|r| r.work_tree.clone());
        match path {
            Some(path) => self.open(path),
            None => self.choose_repository(),
        }
    }

    /// Clone a URL into a folder the user picks, then open it.
    fn clone_repository(self: &Rc<Self>) {
        let this = Rc::clone(self);
        dialogs::ask_text(
            &self.window,
            "Clone a Repository",
            Some("You will be asked where to put it next."),
            "https://\u{2026} or git@\u{2026}",
            "",
            "Choose Folder\u{2026}",
            move |url| {
                let chooser =
                    gtk::FileDialog::builder().title("Where to clone it").build();
                let this = Rc::clone(&this);
                chooser.select_folder(
                    Some(&this.window.clone()),
                    gio::Cancellable::NONE,
                    move |result| {
                        let Ok(folder) = result else { return };
                        let Some(parent) = folder.path() else { return };
                        this.run_creation(
                            format!("Cloning {url}\u{2026}"),
                            {
                                let url = url.clone();
                                move || gg_core::git::create::clone(&parent, &url, None)
                            },
                        );
                    },
                );
            },
        );
    }

    /// Create an empty repository and open it.
    fn create_repository(self: &Rc<Self>) {
        let this = Rc::clone(self);
        dialogs::ask_text(
            &self.window,
            "New Repository",
            Some("A folder of this name is created where you choose next."),
            "project name",
            "",
            "Choose Folder\u{2026}",
            move |name| {
                let chooser =
                    gtk::FileDialog::builder().title("Where to create it").build();
                let this = Rc::clone(&this);
                chooser.select_folder(
                    Some(&this.window.clone()),
                    gio::Cancellable::NONE,
                    move |result| {
                        let Ok(folder) = result else { return };
                        let Some(parent) = folder.path() else { return };
                        this.run_creation(format!("Creating {name}\u{2026}"), {
                            let name = name.clone();
                            move || gg_core::git::create::init(&parent, &name, false)
                        });
                    },
                );
            },
        );
    }

    /// Run something that makes a repository, then open whatever it made.
    ///
    /// Cloning can take minutes, so it goes to a worker like everything else
    /// rather than freezing the window.
    fn run_creation(
        self: &Rc<Self>,
        message: String,
        job: impl FnOnce() -> Result<PathBuf, gg_core::GitError> + Send + 'static,
    ) {
        self.set_busy(true, &message);
        let rx = worker::spawn(move || job().map_err(|e| e.to_string()));
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            this.set_busy(false, "");
            match rx.recv().await {
                Ok(Ok(path)) => this.open(path),
                Ok(Err(error)) => {
                    this.status.set_text(&error);
                    dialogs::error(&this.window, "Could not create the repository", &error, None);
                }
                Err(_) => {}
            }
        });
    }

    fn choose_repository(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Open Repository").modal(true).build();
        let this = Rc::clone(self);
        dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let Ok(folder) = result
                && let Some(path) = folder.path()
            {
                this.open(path);
            }
        });
    }

    fn show(self: &Rc<Self>, loaded: worker::Loaded) {
        let worker::Loaded { mut repo, history, elapsed } = loaded;

        // Read the history about to be replaced, while it is still here.
        let (had_history, head_before, top_before, kept) = match self.history.borrow().as_ref()
        {
            None => (false, None, landing::Top::default(), None),
            Some(old) => {
                let selected = self.selection.selected();
                let kept = ((selected != gtk::INVALID_LIST_POSITION)
                    && (selected as usize) < old.row_count())
                    .then(|| commit_oid_at(old, selected as usize))
                    .flatten();
                (true, old.head.as_ref().and_then(Head::oid), top_of(old), kept)
            }
        };
        // Everything run against this repository from now on can ask for a
        // password through the window.
        repo.set_env(self.askpass_env.borrow().clone());

        self.title.set_title(&repo.name());
        self.title.set_subtitle(&describe_head(&history));
        self.window.set_title(Some(&format!("{} \u{2014} nw-git-graph", repo.name())));
        if let Some(content) = self.repo_button.child().and_downcast::<adw::ButtonContent>() {
            content.set_label(&repo.name());
        }

        match repo.in_progress() {
            Some(op) => {
                self.banner.set_title(&op.describe());
                self.banner.set_button_label(Some("Resolve\u{2026}"));
                self.banner.set_revealed(true);
            }
            None => self.banner.set_revealed(false),
        }

        // Memory is reported in the window on purpose: replacing an editor
        // extension with something heavier would defeat the point.
        self.status.set_text(&format!(
            "{} rows  \u{00b7}  {} refs  \u{00b7}  {} lanes  \u{00b7}  loaded in {} ms  \u{00b7}  {:.1} MB",
            history.row_count(),
            history.refs.len(),
            history.layout.max_width(),
            elapsed.as_millis(),
            history.heap_bytes() as f64 / 1_048_576.0,
        ));

        self.fetch_button.set_menu_model(Some(&fetch_menu(&self.remote_names_of(&history))));
        self.fill_branch_switcher(&history);
        self.update_remote_buttons(&history);
        self.details.clear();
        let landing = landing::choose(
            had_history,
            head_before,
            history.head.as_ref().and_then(Head::oid),
            top_before,
            top_of(&history),
        );
        let newest_row = history.meta.iter().position(|m| m.kind == RowKind::Commit);
        let landing_row = match landing {
            landing::Landing::Head => history.head_row().or(newest_row).unwrap_or(0),
            // The very top, whatever is there: a commit that arrived, or the
            // working tree row above it.
            landing::Landing::Top => 0,
            landing::Landing::Keep => kept
                .and_then(|oid| history.row_for_oid(&oid))
                .or_else(|| history.head_row())
                .unwrap_or(0),
        };

        #[cfg(feature = "memprobe")]
        eprintln!("landing {landing:?} row={landing_row}");

        self.model.set_history(Arc::clone(&history));
        self.history.replace(Some(history));
        config::remember_repository(&repo.work_tree.to_string_lossy());
        self.repo_button.set_menu_model(Some(&repository_menu()));
        self.repo.replace(Some(repo));
        self.refresh_ci_availability();

        if self.model.n_items() > 0 {
            // `SELECT` rather than a separate `set_selected`: selecting before
            // the view has bound its rows raced with the list settling, and
            // landed on whatever row happened to be under the anchor instead.
            self.view.scroll_to(
                landing_row as u32,
                None,
                gtk::ListScrollFlags::SELECT | gtk::ListScrollFlags::FOCUS,
                None,
            );
        }
    }

    // ---- details -------------------------------------------------------

    fn connect_selection(self: &Rc<Self>) {
        let this = Rc::clone(self);
        self.selection.connect_selection_changed(move |selection, _, _| {
            let position = selection.selected();
            if position == gtk::INVALID_LIST_POSITION {
                this.details.clear();
                return;
            }
            this.load_details(position as usize);
        });
    }

    fn load_details(self: &Rc<Self>, row: usize) {
        self.comparison.replace(None);
        let (Some(repo), Some(history)) =
            (self.repo.borrow().clone(), self.history.borrow().clone())
        else {
            return;
        };
        if row >= history.row_count() {
            return;
        }
        self.details.show_row(&history, row);

        let rx = worker::details(repo, history, row);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(details)) => {
                    this.details.set_files(details.row, &details.message, &details.files)
                }
                Ok(Err(error)) => this.details.set_error(row, &error),
                Err(_) => {}
            }
        });
    }

    fn connect_details(self: &Rc<Self>) {
        {
            let this = Rc::clone(self);
            self.details.connect_file_selected(move |row, path, staged, unstaged| {
                let Some(repo) = this.repo.borrow().clone() else { return };

                // A comparison is not a row, so it takes the other route.
                if let Some((from, to)) = this.comparison.borrow().clone() {
                    let (Some(from), Some(to)) = (Oid::parse(&from), Oid::parse(&to)) else {
                        return;
                    };
                    let rx = worker::compare_file_diff(repo, from, to, path.clone());
                    let this = Rc::clone(&this);
                    glib::spawn_future_local(async move {
                        match rx.recv().await {
                            Ok(Ok(diff)) => {
                                this.details.diff.set_patch(&diff.path, &diff.files, diff.side)
                            }
                            Ok(Err(error)) => this.details.diff.show_error(&path, &error),
                            Err(_) => {}
                        }
                    });
                    return;
                }

                let (Some(row), Some(history)) = (row, this.history.borrow().clone()) else {
                    return;
                };
                // A file with work outside the index opens on that side, because
                // staging it is the likely next step; one that is fully staged
                // opens on the side that can be taken back out.
                let side = match history.meta[row].kind {
                    RowKind::Uncommitted if unstaged => DiffSide::Unstaged,
                    RowKind::Uncommitted if staged => DiffSide::Staged,
                    RowKind::Uncommitted => DiffSide::Unstaged,
                    _ => DiffSide::Commit,
                };
                let rx = worker::file_diff(repo, history, row, path.clone(), side);
                let this = Rc::clone(&this);
                glib::spawn_future_local(async move {
                    match rx.recv().await {
                        Ok(Ok(diff)) => {
                            // The user may have moved on while git was working.
                            if *this.details.showing.borrow() == Some(diff.row) {
                                this.details.diff.set_patch(&diff.path, &diff.files, diff.side);
                            }
                        }
                        Ok(Err(error)) => this.details.diff.show_error(&path, &error),
                        Err(_) => {}
                    }
                });
            });
        }
        {
            let this = Rc::clone(self);
            self.details.connect_parent_clicked(move |short| this.jump_to(&short));
        }
        {
            let this = Rc::clone(self);
            self.details.diff.connect_apply(move |patch, reverse| {
                let Some(repo) = this.repo.borrow().clone() else { return };
                let this = Rc::clone(&this);
                glib::spawn_future_local(async move {
                    let result = worker::spawn(move || {
                        gg_core::git::diff::apply_to_index(&repo.git, &patch, reverse)
                            .map_err(|e| e.to_string())
                    })
                    .recv()
                    .await;
                    match result {
                        Ok(Err(error)) => dialogs::error(
                            &this.window,
                            if reverse { "Could not unstage" } else { "Could not stage" },
                            &error,
                            None,
                        ),
                        Ok(Ok(())) => {}
                        Err(_) => return,
                    }
                    this.reload();
                });
            });
        }
        {
            let this = Rc::clone(self);
            self.details.connect_stage(move |paths, stage| match (paths.is_empty(), stage) {
                // An empty list means the whole tree.
                (true, true) => this.run(GitAction::StageAll),
                (true, false) => this.run(GitAction::ResetUncommitted { mode: ResetMode::Mixed }),
                (false, true) => this.run(GitAction::StagePaths { paths }),
                (false, false) => this.run(GitAction::UnstagePaths { paths }),
            });
        }
        {
            let this = Rc::clone(self);
            self.details.connect_file_menu(move |path, staged, widget, x, y| {
                // Staging only means something for the working tree; a file
                // inside a commit is already where it is going to be.
                let can_stage = this.details.is_staging();
                let menu = menus::for_file(&path, staged, can_stage);
                popup(&menu, &widget, x, y);
            });
        }
    }

    /// Scroll to and select a commit given any prefix of its hash.
    fn jump_to(self: &Rc<Self>, prefix: &str) {
        let Some(history) = self.history.borrow().clone() else { return };
        let Some(repo) = self.repo.borrow().clone() else { return };
        // Ask git to expand the abbreviation rather than scanning every commit.
        let Ok(full) = repo.git.text(&["rev-parse", prefix]) else { return };
        let Some(oid) = Oid::parse(&full) else { return };
        let Some(row) = history.row_for_oid(&oid) else {
            self.status.set_text(&format!("{prefix} is not in the loaded history"));
            return;
        };
        self.selection.set_selected(row as u32);
        self.view.scroll_to(row as u32, None, gtk::ListScrollFlags::FOCUS, None);
    }

    // ---- menus ---------------------------------------------------------

    fn show_row_menu(self: &Rc<Self>, row: usize, at: &gtk::Widget, x: f64, y: f64) {
        let Some(history) = self.history.borrow().clone() else { return };
        if row >= history.row_count() {
            return;
        }
        // Acting on a row the user cannot see selected would be alarming.
        self.selection.set_selected(row as u32);
        let marked = self.marked.borrow().clone();
        let menu = menus::for_row(&history, row, marked.as_deref());
        popup(&menu, at, x, y);
    }

    fn show_ref_menu(self: &Rc<Self>, full_name: &str, at: &gtk::Widget, x: f64, y: f64) {
        let Some(history) = self.history.borrow().clone() else { return };
        let Some(git_ref) = history.refs.iter().find(|r| r.full_name == full_name) else {
            return;
        };
        let menu = menus::for_ref(&history, git_ref);
        popup(&menu, at, x, y);
    }

    // ---- actions -------------------------------------------------------

    fn install_actions(self: &Rc<Self>, app: &adw::Application, refresh: gtk::Button) {
        {
            let this = Rc::clone(self);
            refresh.connect_clicked(move |_| this.reload());
        }
        {
            let this = Rc::clone(self);
            let action = gio::SimpleAction::new("reload", None);
            action.connect_activate(move |_, _| this.reload());
            self.window.add_action(&action);
            app.set_accels_for_action("win.reload", &["<Primary>r", "F5"]);
        }
        {
            // One action for every git operation, carrying (verb, target).
            // Per-operation actions would mean registering fifty of them and
            // keeping the list in step with the menus by hand.
            let variant_type = glib::VariantTy::new("(ss)").expect("valid variant type");
            let action = gio::SimpleAction::new("git", Some(variant_type));
            let this = Rc::clone(self);
            action.connect_activate(move |_, parameter| {
                let Some((verb, target)) =
                    parameter.and_then(|p| p.get::<(String, String)>())
                else {
                    return;
                };
                this.dispatch(&verb, &target);
            });
            self.window.add_action(&action);
        }
        {
            let this = Rc::clone(self);
            self.banner.connect_button_clicked(move |banner| {
                let bisecting = matches!(
                    this.repo.borrow().as_ref().and_then(Repo::in_progress),
                    Some(gg_core::repo::InProgress::Bisect)
                );
                // A bisect asks a different question from a stalled merge: not
                // "continue or abort" but "was this one good".
                let menu =
                    if bisecting { menus::for_bisect() } else { menus::for_sequence() };
                popup(&menu, banner.upcast_ref::<gtk::Widget>(), 0.0, 0.0);
            });
        }
    }

    fn dispatch(self: &Rc<Self>, verb: &str, target: &str) {
        let this = Rc::clone(self);
        let oid = || Oid::parse(target);

        match verb {
            // -- clipboard, no git involved --------------------------------
            "copy-text" => dialogs::copy(&self.window, target),
            "copy-hash" => dialogs::copy(&self.window, target),
            "copy-subject" => {
                if let (Some(history), Some(oid)) = (self.history.borrow().clone(), oid())
                    && let Some(row) = history.row_for_oid(&oid)
                {
                    let subject = history.store.subject(history.meta[row].id).to_string();
                    dialogs::copy(&self.window, &subject);
                }
            }

            // -- creating refs, from a commit or from another ref -----------
            // The starting point is whatever was right-clicked: a hash, a branch
            // name or a tag. git resolves all three the same way.
            "ref-branch" => {
                let at = target.to_string();
                let subtitle = format!("Starting from {}", pretty_rev(&at));
                dialogs::ask_text(
                    &self.window,
                    "Create Branch",
                    Some(&subtitle),
                    "branch name",
                    "",
                    "Create",
                    move |name| {
                        this.run(GitAction::CreateBranch { name, at: at.clone(), checkout: true })
                    },
                );
            }
            "ref-tag" => {
                let at = target.to_string();
                let subtitle = format!("At {}", pretty_rev(&at));
                dialogs::ask_text(
                    &self.window,
                    "Create Tag",
                    Some(&subtitle),
                    "tag name",
                    "",
                    "Create",
                    move |name| {
                        this.run(GitAction::CreateTag { name, at: at.clone(), message: None })
                    },
                );
            }
            "commit-checkout" => {
                if let Some(commit) = oid() {
                    self.run(GitAction::CheckoutDetached { commit });
                }
            }
            "commit-merge" | "commit-merge-noff" | "commit-merge-squash" => {
                if let Some(commit) = oid() {
                    self.run(GitAction::Merge {
                        source: commit.to_hex(),
                        no_ff: verb.ends_with("noff"),
                        squash: verb.ends_with("squash"),
                    });
                }
            }
            "commit-rebase" => {
                if let Some(commit) = oid() {
                    self.run(GitAction::Rebase { onto: commit.to_hex() });
                }
            }
            "commit-cherry-pick" => {
                if let Some(commit) = oid() {
                    self.run(GitAction::CherryPick { commit, no_commit: false });
                }
            }
            "commit-revert" => {
                if let Some(commit) = oid() {
                    self.run(GitAction::Revert { commit, no_commit: false });
                }
            }
            "commit-reset-soft" | "commit-reset-mixed" | "commit-reset-hard" => {
                let mode = match verb {
                    "commit-reset-soft" => ResetMode::Soft,
                    "commit-reset-hard" => ResetMode::Hard,
                    _ => ResetMode::Mixed,
                };
                self.run(GitAction::Reset { target: target.to_string(), mode });
            }
            "commit-drop" => {
                if let Some(commit) = oid() {
                    self.run(GitAction::DropCommit { commit });
                }
            }

            // -- branches --------------------------------------------------
            "branch-checkout" => self.run(GitAction::Checkout { target: target.into() }),
            "branch-merge" | "branch-merge-noff" | "branch-merge-squash" => {
                self.run(GitAction::Merge {
                    source: target.into(),
                    no_ff: verb.ends_with("noff"),
                    squash: verb.ends_with("squash"),
                })
            }
            "branch-rebase" => self.run(GitAction::Rebase { onto: target.into() }),
            "branch-rename" => {
                let from = target.to_string();
                let subtitle = format!("Currently {from}");
                dialogs::ask_text(
                    &self.window,
                    "Rename Branch",
                    Some(&subtitle),
                    "new name",
                    &from.clone(),
                    "Rename",
                    move |to| this.run(GitAction::RenameBranch { from: from.clone(), to }),
                );
            }
            "branch-delete" => {
                self.run(GitAction::DeleteBranch { name: target.into(), force: false })
            }
            "branch-delete-force" => {
                self.run(GitAction::DeleteBranch { name: target.into(), force: true })
            }
            "branch-push" | "branch-push-force" => {
                let remote = self.remote_for(target);
                let has_upstream = self.upstream_of(target).is_some();
                self.run(GitAction::Push {
                    remote,
                    branch: target.into(),
                    remote_branch: None,
                    set_upstream: !has_upstream,
                    force_with_lease: verb.ends_with("force"),
                    tags: false,
                });
            }
            "branch-pull" => {
                let remote = self.remote_for(target);
                self.run(GitAction::Pull {
                    remote,
                    branch: target.into(),
                    rebase: false,
                    ff_only: false,
                });
            }

            // -- remote branches -------------------------------------------
            "remote-checkout" => {
                // `origin/topic` becomes local `topic`, tracking the remote one.
                let local = target.split_once('/').map(|(_, r)| r).unwrap_or(target);
                self.run(GitAction::CheckoutRemote {
                    remote_branch: target.into(),
                    local: local.into(),
                });
            }
            // Put the local branch back onto its remote counterpart. Which git
            // command that is depends on whether it is the branch checked out:
            // one moves the working tree, the other only moves a pointer.
            // Reset where you stand onto another branch, local or remote.
            "branch-reset-soft" => self.run(GitAction::Reset {
                target: target.to_string(),
                mode: ResetMode::Soft,
            }),
            "branch-reset-mixed" => self.run(GitAction::Reset {
                target: target.to_string(),
                mode: ResetMode::Mixed,
            }),
            "branch-reset-hard" => self.run(GitAction::Reset {
                target: target.to_string(),
                mode: ResetMode::Hard,
            }),
            "remote-reset-local" => {
                let local = target.split_once('/').map(|(_, r)| r).unwrap_or(target).to_string();
                if self.current_branch().as_deref() == Some(local.as_str()) {
                    self.run(GitAction::Reset {
                        target: target.to_string(),
                        mode: ResetMode::Hard,
                    });
                } else {
                    self.run(GitAction::ForceBranch { name: local, to: target.to_string() });
                }
            }
            "remote-delete" => {
                if let Some((remote, branch)) = target.split_once('/') {
                    self.run(GitAction::DeleteRemoteBranch {
                        remote: remote.into(),
                        branch: branch.into(),
                    });
                }
            }

            // -- tags ------------------------------------------------------
            "tag-checkout" => self.run(GitAction::Checkout { target: target.into() }),
            "tag-delete" => self.run(GitAction::DeleteTag { name: target.into() }),
            "tag-push" => {
                let remote = self.default_remote();
                self.run(GitAction::PushTag { remote, name: target.into() });
            }

            // -- stashes ---------------------------------------------------
            "stash-apply" => self.run(GitAction::StashApply { selector: target.into() }),
            "stash-pop" => self.run(GitAction::StashPop { selector: target.into() }),
            "stash-drop" => self.run(GitAction::StashDrop { selector: target.into() }),
            "stash-branch" => {
                let selector = target.to_string();
                let subtitle = selector.clone();
                dialogs::ask_text(
                    &self.window,
                    "Branch From Stash",
                    Some(&subtitle),
                    "branch name",
                    "",
                    "Create",
                    move |name| {
                        this.run(GitAction::StashBranch { selector: selector.clone(), name })
                    },
                );
            }

            // -- uncommitted changes ---------------------------------------
            "wip-stash" | "wip-stash-all" => {
                let include_untracked = verb.ends_with("all");
                dialogs::ask_text(
                    &self.window,
                    "Stash Changes",
                    Some("Leave the name empty for git's default message."),
                    "optional message",
                    "",
                    "Stash",
                    move |message| {
                        this.run(GitAction::StashPush {
                            message: Some(message).filter(|m| !m.is_empty()),
                            include_untracked,
                        })
                    },
                );
            }
            // -- inspecting a file -------------------------------------------
            "file-history" => {
                if let Some(repo) = self.repo.borrow().clone() {
                    let this = Rc::clone(self);
                    tools::show_file_history(&self.window, repo, target.to_string(), move |oid| {
                        this.jump_to(&oid)
                    });
                }
            }
            "file-blame" => {
                if let Some(repo) = self.repo.borrow().clone() {
                    // Blame the revision being looked at, not always HEAD: the
                    // point of blaming from inside a commit is to see the file
                    // as it was then.
                    let rev = self.revision_in_view();
                    let this = Rc::clone(self);
                    tools::show_blame(
                        &self.window,
                        repo,
                        rev,
                        target.to_string(),
                        move |oid| this.jump_to(&oid),
                    );
                }
            }

            // -- getting a repository at all ---------------------------------
            "repo-recent" => self.open(PathBuf::from(target)),
            "repo-forget" => {
                config::forget_repositories();
                self.repo_button.set_menu_model(Some(&repository_menu()));
            }
            "repo-open" => self.choose_repository(),
            "repo-clone" => self.clone_repository(),
            "repo-init" => self.create_repository(),

            // -- rewriting history -------------------------------------------
            "rebase-here" => self.plan_rebase(target),

            // -- repository-wide tools ---------------------------------------
            "reflog" => {
                if let Some(repo) = self.repo.borrow().clone() {
                    let runner = Rc::clone(self);
                    let jumper = Rc::clone(self);
                    tools::show_reflog(
                        &self.window.clone(),
                        repo,
                        move |action| runner.run(action),
                        move |oid| jumper.jump_to(&oid),
                    );
                }
            }
            "worktrees" => {
                if let Some(repo) = self.repo.borrow().clone() {
                    let this = Rc::clone(self);
                    tools::show_worktrees(&self.window.clone(), repo, move |action| {
                        this.run(action)
                    });
                }
            }
            "bisect-start" => self.start_bisect(),
            "bisect-good" => self.run(GitAction::BisectMark { good: true }),
            "bisect-bad" => self.run(GitAction::BisectMark { good: false }),
            "bisect-skip" => self.run(GitAction::BisectSkip),
            "bisect-reset" => self.run(GitAction::BisectReset),

            "patch-create" => self.create_patches(),
            "patch-apply" => self.apply_patch(),
            "archive" => self.export_archive(),
            "gc" => self.run(GitAction::GarbageCollect { aggressive: false }),

            "submodules" => {
                if let Some(repo) = self.repo.borrow().clone() {
                    let this = Rc::clone(self);
                    tools::show_submodules(&self.window, repo, move |action| this.run(action));
                }
            }

            // -- comparing two commits ---------------------------------------
            "compare-mark" => {
                self.marked.replace(Some(target.to_string()));
                self.status.set_text(&format!(
                    "{} marked \u{2014} right-click another commit to compare",
                    &target[..9.min(target.len())]
                ));
            }
            "compare-with" => {
                let Some(from) = self.marked.borrow().clone() else { return };
                self.show_comparison(from, target.to_string());
            }

            // -- one file at a time ----------------------------------------
            "file-stage" => self.run(GitAction::StagePaths { paths: vec![target.into()] }),
            "file-unstage" => self.run(GitAction::UnstagePaths { paths: vec![target.into()] }),
            "file-discard" => self.run(GitAction::DiscardPaths { paths: vec![target.into()] }),
            "file-open" => {
                if let Some(repo) = self.repo.borrow().as_ref() {
                    let full = repo.work_tree.join(target);
                    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&full)));
                    launcher.launch(Some(&self.window), gio::Cancellable::NONE, |_| {});
                }
            }

            // -- committing --------------------------------------------------
            "commit" | "commit-push" => self.ask_to_commit(verb == "commit-push"),

            "wip-reset-mixed" => self.run(GitAction::ResetUncommitted { mode: ResetMode::Mixed }),
            "wip-reset-hard" => self.run(GitAction::ResetUncommitted { mode: ResetMode::Hard }),
            "wip-clean" => self.run(GitAction::CleanUntracked { directories: true }),

            // -- remotes ---------------------------------------------------
            "fetch" => {
                self.run(GitAction::Fetch { remote: None, prune: false, prune_tags: false })
            }
            "fetch-prune" => {
                self.run(GitAction::Fetch { remote: None, prune: true, prune_tags: false })
            }
            "fetch-prune-tags" => {
                self.run(GitAction::Fetch { remote: None, prune: true, prune_tags: true })
            }
            "fetch-remote" => self.run(GitAction::Fetch {
                remote: Some(target.to_string()),
                prune: false,
                prune_tags: false,
            }),
            "fetch-remote-prune" => self.run(GitAction::Fetch {
                remote: Some(target.to_string()),
                prune: true,
                prune_tags: false,
            }),
            // Straight from the dropdown: the remote and branch are the ones the
            // dialog would have offered anyway, so asking again adds nothing.
            "repo-settings" => self.open_repo_settings(),
            "pull-merge" => self.pull_now(false, false),
            "pull-rebase" => self.pull_now(true, false),
            "pull-ff" => self.pull_now(false, true),
            "pull" | "push" => {
                let Some(branch) = self.current_branch() else {
                    dialogs::error(
                        &self.window,
                        "Not on a branch",
                        "HEAD is detached, so there is nothing to push or pull. Check out a \
                         branch first.",
                        None,
                    );
                    return;
                };
                let remotes = self.remote_names();
                if remotes.is_empty() {
                    dialogs::error(
                        &self.window,
                        "No remote",
                        "This repository has no remote configured, so there is nowhere to \
                         push to or pull from.",
                        None,
                    );
                    return;
                }
                let default = self.remote_for(&branch);
                let upstream = self.upstream_of(&branch);
                let this = Rc::clone(self);
                if verb == "pull" {
                    dialogs::ask_pull(
                        &self.window,
                        &remotes,
                        &branch,
                        &default,
                        upstream.as_deref(),
                        move |choice| {
                            this.run(GitAction::Pull {
                                remote: choice.remote,
                                branch: choice.branch,
                                rebase: choice.rebase,
                                ff_only: choice.ff_only,
                            })
                        },
                    );
                } else {
                    let local = branch.clone();
                    dialogs::ask_push(
                        &self.window,
                        &remotes,
                        &branch,
                        &default,
                        upstream.as_deref(),
                        move |choice| {
                            this.run(GitAction::Push {
                                remote: choice.remote,
                                branch: local.clone(),
                                remote_branch: Some(choice.remote_branch),
                                set_upstream: choice.set_upstream,
                                force_with_lease: choice.force_with_lease,
                                tags: choice.tags,
                            })
                        },
                    );
                }
            }

            // -- finishing a merge, rebase or cherry-pick --------------------
            "seq-continue" | "seq-skip" | "seq-abort" => {
                let Some(op) = self.repo.borrow().as_ref().and_then(Repo::in_progress) else {
                    return;
                };
                let step = match verb {
                    "seq-continue" => Step::Continue,
                    "seq-skip" => Step::Skip,
                    _ => Step::Abort,
                };
                self.run(GitAction::Sequence { verb: op.verb().into(), step });
            }

            _ => {}
        }
    }

    /// Open the rewrite planner for the commits after `oid`'s parent, so the
    /// commit that was right-clicked is itself editable.
    fn plan_rebase(self: &Rc<Self>, oid: &str) {
        let Some(repo) = self.repo.borrow().clone() else { return };
        if self.history.borrow().as_ref().is_some_and(|h| h.working.is_dirty()) {
            dialogs::error(
                &self.window,
                "The working tree has changes",
                "A rebase replays commits over the files on disk, so it needs a clean tree. \
                 Commit or stash first.",
                None,
            );
            return;
        }
        let onto = format!("{oid}^");
        let label = oid[..9.min(oid.len())].to_string();
        let this = Rc::clone(self);
        let rx = worker::spawn({
            let onto = onto.clone();
            move || {
                gg_core::git::rebase::Plan::between(&repo.git, &onto).map_err(|e| e.to_string())
            }
        });
        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(plan)) if plan.entries.is_empty() => dialogs::error(
                    &this.window,
                    "Nothing to rewrite",
                    "There are no commits after this one on the current branch.",
                    None,
                ),
                Ok(Ok(plan)) => {
                    let runner = Rc::clone(&this);
                    let onto = onto.clone();
                    crate::ui::rebase_dialog::show(
                        &this.window.clone(),
                        label,
                        plan,
                        move |plan| runner.run_rebase(&onto, &plan),
                    );
                }
                Ok(Err(error)) => dialogs::error(&this.window, "Could not read the plan", &error, None),
                Err(_) => {}
            }
        });
    }

    fn run_rebase(self: &Rc<Self>, onto: &str, plan: &gg_core::git::rebase::Plan) {
        let Some(repo) = self.repo.borrow().clone() else { return };
        match gg_core::git::rebase::write_todo(&repo.git_dir, &plan.to_todo()) {
            Ok(todo_path) => {
                self.run(GitAction::InteractiveRebase { onto: onto.to_string(), todo_path })
            }
            Err(error) => dialogs::error(
                &self.window,
                "Could not write the plan",
                &error.to_string(),
                None,
            ),
        }
    }

    /// Ask for the two ends of a bisect and start it.
    fn start_bisect(self: &Rc<Self>) {
        let this = Rc::clone(self);
        dialogs::ask_text(
            &self.window,
            "Start Bisect",
            Some(
                "Which revision is known good? The commit you have checked out is taken as \
                 the bad one.",
            ),
            "a tag, branch or commit that worked",
            "",
            "Start",
            move |good| {
                this.run(GitAction::BisectStart { bad: "HEAD".into(), good });
            },
        );
    }

    fn create_patches(self: &Rc<Self>) {
        let default_range = self
            .current_branch()
            .and_then(|b| self.upstream_of(&b))
            .map(|u| format!("{u}..HEAD"))
            .unwrap_or_else(|| "HEAD~1..HEAD".to_string());
        let this = Rc::clone(self);
        dialogs::ask_text(
            &self.window,
            "Create Patches",
            Some("One file per commit in the range, written to a folder you pick next."),
            "a..b",
            &default_range,
            "Choose Folder\u{2026}",
            move |range| {
                let dialog = gtk::FileDialog::builder().title("Where to put the patches").build();
                let this = Rc::clone(&this);
                dialog.select_folder(
                    Some(&this.window.clone()),
                    gio::Cancellable::NONE,
                    move |result| {
                        if let Ok(folder) = result
                            && let Some(path) = folder.path()
                        {
                            this.run(GitAction::FormatPatch {
                                range: range.clone(),
                                output_dir: path.to_string_lossy().into_owned(),
                            });
                        }
                    },
                );
            },
        );
    }

    fn apply_patch(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Patch to apply").build();
        let this = Rc::clone(self);
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let Ok(file) = result
                && let Some(path) = file.path()
            {
                this.run(GitAction::ApplyMailbox {
                    file: path.to_string_lossy().into_owned(),
                    three_way: true,
                });
            }
        });
    }

    fn export_archive(self: &Rc<Self>) {
        let rev = self.revision_in_view();
        let short = if rev == "HEAD" { rev.clone() } else { rev[..9.min(rev.len())].to_string() };
        let dialog = gtk::FileDialog::builder()
            .title(format!("Export {short}"))
            .initial_name(format!("{short}.tar.gz"))
            .build();
        let this = Rc::clone(self);
        dialog.save(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let Ok(file) = result
                && let Some(path) = file.path()
            {
                let name = path.to_string_lossy().into_owned();
                // git picks the format from the name it is given; being explicit
                // avoids a .zip that is secretly a tarball.
                let format = if name.ends_with(".zip") {
                    "zip"
                } else if name.ends_with(".tar") {
                    "tar"
                } else {
                    "tar.gz"
                };
                this.run(GitAction::Archive {
                    rev: rev.clone(),
                    output: name,
                    format: format.to_string(),
                });
            }
        });
    }

    /// The revision the details pane is looking at, for tools that need one.
    fn revision_in_view(&self) -> String {
        let history = self.history.borrow();
        let Some(history) = history.as_ref() else { return "HEAD".into() };
        let position = self.selection.selected();
        if position == gtk::INVALID_LIST_POSITION {
            return "HEAD".into();
        }
        let meta = history.meta[position as usize];
        match meta.kind {
            RowKind::Uncommitted => "HEAD".into(),
            _ => history.store.oid(meta.id).to_hex(),
        }
    }

    /// Show everything that differs between two commits.
    fn show_comparison(self: &Rc<Self>, from: String, to: String) {
        let Some(repo) = self.repo.borrow().clone() else { return };
        let Some(from_oid) = Oid::parse(&from) else { return };
        let Some(to_oid) = Oid::parse(&to) else { return };
        self.comparison.replace(Some((from.clone(), to.clone())));
        self.details.show_range(&from_oid.short(9), &to_oid.short(9));

        let rx = worker::compare(repo, from_oid, to_oid);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(files)) => this.details.set_range_files(&files),
                Ok(Err(error)) => {
                    dialogs::error(&this.window, "Could not compare", &error, None)
                }
                Err(_) => {}
            }
        });
    }

    /// Ask for a message, then commit — and push afterwards when asked.
    fn ask_to_commit(self: &Rc<Self>, and_push: bool) {
        let Some(history) = self.history.borrow().clone() else { return };
        let files = &history.working.entries;
        let staged = files
            .iter()
            .filter(|e| e.index != '.' && e.index != '?' && e.index != '!')
            .count();
        let pending = files.len() - staged;
        if files.is_empty() {
            dialogs::error(&self.window, "Nothing to commit", "The working tree is clean.", None);
            return;
        }
        if history.working.has_conflicts() {
            dialogs::error(
                &self.window,
                "Unresolved conflicts",
                "Some files still have conflict markers. Resolve them and stage the results \
                 before committing.",
                None,
            );
            return;
        }

        let summary = match (staged, pending) {
            (0, n) => format!("{n} changed, none staged yet"),
            (n, 0) => format!("{n} staged"),
            (s, p) => format!("{s} staged, {p} not staged"),
        };
        let branch = self.current_branch();
        if and_push && branch.is_none() {
            dialogs::error(
                &self.window,
                "Not on a branch",
                "HEAD is detached, so there is nothing to push to.",
                None,
            );
            return;
        }
        let title = if and_push { "Commit and Push" } else { "Commit" };
        let confirm = if and_push { "Commit and Push" } else { "Commit" };
        let can_amend = history.head.as_ref().and_then(Head::oid).is_some();

        let this = Rc::clone(self);
        dialogs::ask_commit(
            &self.window,
            title,
            &summary,
            confirm,
            can_amend,
            move |message, stage_all, amend| {
                let mut chain = Vec::new();
                if stage_all {
                    chain.push(GitAction::StageAll);
                }
                chain.push(GitAction::Commit { message, amend });
                if and_push
                    && let Some(branch) = this.current_branch()
                {
                    let remote = this.remote_for(&branch);
                    let set_upstream = this.upstream_of(&branch).is_none();
                    chain.push(GitAction::Push {
                        remote,
                        branch,
                        remote_branch: None,
                        set_upstream,
                        // Amending rewrites the tip, so a plain push would be
                        // rejected; the lease still protects a colleague's work.
                        force_with_lease: amend,
                        tags: false,
                    });
                }
                this.execute_chain(chain);
            },
        );
    }

    /// Confirm if the action can lose work, then run it.
    fn run(self: &Rc<Self>, action: GitAction) {
        if self.busy.get() {
            return;
        }
        match action.confirmation() {
            Some(confirmation) => {
                let this = Rc::clone(self);
                let action = action.clone();
                dialogs::confirm(&self.window, &confirmation, move || {
                    this.execute(action.clone())
                });
            }
            None => self.execute(action),
        }
    }

    /// Run several actions in order, stopping at the first failure.
    ///
    /// Nothing here prompts: a chain is only ever built after a dialog in which
    /// the user has already said what they want, and asking again per step would
    /// turn one decision into three.
    fn execute_chain(self: &Rc<Self>, actions: Vec<GitAction>) {
        let Some(repo) = self.repo.borrow().clone() else { return };
        if actions.is_empty() || self.busy.replace(true) {
            return;
        }
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let mut failure = None;
            let mut last_output = String::new();
            for action in actions {
                this.set_busy(true, &action.describe());
                let Ok(result) = worker::run_action(repo.clone(), action).recv().await else {
                    break;
                };
                match result.outcome {
                    Ok(output) => last_output = output.text(),
                    Err(error) => {
                        failure = Some((result.action, error));
                        break;
                    }
                }
            }
            this.busy.set(false);
            this.set_busy(false, "");
            match failure {
                Some((action, error)) => {
                    let command = format!("git {}", action.args().join(" "));
                    dialogs::error(
                        &this.window,
                        &format!("{} failed", action.describe()),
                        &error.to_string(),
                        Some(&command),
                    );
                }
                None if last_output.lines().count() > 3 => {
                    dialogs::report(&this.window, "Done", &last_output);
                }
                None => {
                    if let Some(line) = last_output.lines().next() {
                        this.status.set_text(line);
                    }
                }
            }
            this.reload();
        });
    }

    fn execute(self: &Rc<Self>, action: GitAction) {
        let Some(repo) = self.repo.borrow().clone() else { return };
        if self.busy.replace(true) {
            return;
        }
        self.set_busy(true, &action.describe());

        let rx = worker::run_action(repo, action);
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Ok(result) = rx.recv().await else { return };
            this.busy.set(false);
            this.set_busy(false, "");
            match result.outcome {
                Ok(output) => {
                    let text = output.text();
                    // Merges and pulls say useful things on success; a bare
                    // "Switched to branch" does not need a dialog.
                    if text.lines().count() > 3 {
                        dialogs::report(&this.window, &result.action.describe(), &text);
                    } else if !text.trim().is_empty() {
                        this.status.set_text(text.lines().next().unwrap_or_default());
                    }
                }
                Err(error) => {
                    let command = format!("git {}", result.action.args().join(" "));
                    dialogs::error(
                        &this.window,
                        &format!("{} failed", result.action.describe()),
                        &error.to_string(),
                        Some(&command),
                    );
                }
            }
            // Reload either way: a failed merge still leaves conflicts the
            // window has to show.
            this.reload();
        });
    }

    /// Show how far the current branch is from its upstream, and grey out what
    /// cannot be done: pulling with no upstream, pushing with no branch.
    fn update_remote_buttons(&self, history: &History) {
        let branch = history.head.as_ref().and_then(Head::branch_name);
        let tracking = branch.and_then(|name| {
            history
                .refs
                .iter()
                .find(|r| r.kind == RefKind::LocalBranch && r.short_name == name)
                .map(|r| r.tracking.clone())
        });

        let (ahead, behind, has_upstream) = match &tracking {
            Some(t) => (t.ahead, t.behind, t.upstream.is_some() && !t.gone),
            None => (0, 0, false),
        };

        self.push_button.set_sensitive(branch.is_some());
        // Pushing a branch that has no upstream yet is normal — it just needs
        // --set-upstream, which the dispatcher adds.
        self.pull_button.set_sensitive(branch.is_some() && has_upstream);

        set_caption(&self.push_label, "Push", ahead);
        set_caption(&self.pull_label, "Pull", behind);

        // Nothing to commit unless the working tree has something in it.
        let dirty = history.working.is_dirty();
        self.commit_button.set_sensitive(dirty);
        self.commit_push_button.set_sensitive(dirty && branch.is_some());

        let describe = |verb: &str, count: u32, upstream: &Option<String>| match (branch, upstream) {
            (None, _) => format!("Cannot {verb}: HEAD is detached"),
            (Some(name), Some(up)) if count > 0 => {
                format!("{} {name} \u{2194} {up} ({count} commit{})", capitalise(verb), plural(count))
            }
            (Some(name), Some(up)) => format!("{} {name} \u{2194} {up}", capitalise(verb)),
            (Some(name), None) => format!("{} {name} (no upstream set yet)", capitalise(verb)),
        };
        let upstream = tracking.as_ref().and_then(|t| t.upstream.clone());
        self.push_button.set_tooltip_text(Some(&describe("push", ahead, &upstream)));
        self.pull_button.set_tooltip_text(Some(&describe("pull", behind, &upstream)));
    }

    // ---- small lookups --------------------------------------------------

    fn current_branch(&self) -> Option<String> {
        self.history
            .borrow()
            .as_ref()
            .and_then(|h| h.head.as_ref().and_then(Head::branch_name).map(str::to_string))
    }

    fn upstream_of(&self, branch: &str) -> Option<String> {
        let history = self.history.borrow();
        let history = history.as_ref()?;
        history
            .refs
            .iter()
            .find(|r| r.kind == RefKind::LocalBranch && r.short_name == branch)
            .and_then(|r| r.tracking.upstream.clone())
    }

    /// Where a branch should be pushed: its upstream's remote, else the first
    /// remote configured, else the conventional name.
    fn remote_for(&self, branch: &str) -> String {
        if let Some(upstream) = self.upstream_of(branch)
            && let Some((remote, _)) = upstream.split_once('/')
        {
            return remote.to_string();
        }
        self.default_remote()
    }

    /// Every remote this repository has, in git's order.
    fn remote_names(&self) -> Vec<String> {
        let history = self.history.borrow();
        match history.as_ref() {
            Some(history) => self.remote_names_of(history),
            None => Vec::new(),
        }
    }

    fn remote_names_of(&self, history: &History) -> Vec<String> {
        let mut names: Vec<String> =
            history.refs.iter().filter_map(|r| r.remote.clone()).collect();
        names.sort();
        names.dedup();
        // A remote with no branches fetched yet has no ref to be found through,
        // so fall back to the conventional name rather than an empty list.
        if names.is_empty() {
            names.push("origin".to_string());
        }
        names
    }

    fn default_remote(&self) -> String {
        let history = self.history.borrow();
        history
            .as_ref()
            .and_then(|h| {
                h.refs
                    .iter()
                    .find_map(|r| r.remote.clone())
            })
            .unwrap_or_else(|| "origin".to_string())
    }

    // ---- chrome ---------------------------------------------------------

    fn set_busy(&self, busy: bool, message: &str) {
        self.spinner.set_visible(busy);
        if busy {
            self.spinner.start();
            if !message.is_empty() {
                self.status.set_text(message);
            }
        } else {
            self.spinner.stop();
        }
    }

    fn install_theme_actions(self: &Rc<Self>, app: &adw::Application) {
        let scheme = gio::SimpleAction::new_stateful(
            "color-scheme",
            Some(glib::VariantTy::STRING),
            &theme::saved().to_variant(),
        );
        scheme.connect_activate(|action, parameter| {
            let Some(value) = parameter.and_then(|p| p.str()) else { return };
            theme::apply(value);
            theme::store(value);
            action.set_state(&value.to_variant());
        });
        self.window.add_action(&scheme);

        let toggle = gio::SimpleAction::new("toggle-dark", None);
        let scheme_action = scheme.clone();
        toggle.connect_activate(move |_, _| {
            // Activating the stateful action keeps the menu's radio marks in
            // step with the shortcut.
            scheme_action.activate(Some(&theme::opposite_of_current().to_variant()));
        });
        self.window.add_action(&toggle);
        app.set_accels_for_action("win.toggle-dark", &["<Primary><Shift>d"]);

        // Lane colours are chosen at draw time from the current scheme, so a
        // change only needs the rows painted again. The class carries the scheme
        // into the stylesheet, which GTK CSS cannot query on its own.
        let view = self.view.clone();
        let window = self.window.clone();
        let sync = move |manager: &adw::StyleManager| {
            if manager.is_dark() {
                window.add_css_class("nwgg-dark");
            } else {
                window.remove_css_class("nwgg-dark");
            }
            view.queue_draw();
        };
        let manager = adw::StyleManager::default();
        sync(&manager);
        manager.connect_dark_notify(sync);
    }

    fn remember_geometry(self: &Rc<Self>, split: gtk::Paned) {
        let window = self.window.clone();
        self.window.connect_close_request(move |_| {
            config::set("window-width", &window.width().to_string());
            config::set("window-height", &window.height().to_string());
            config::set("split-position", &split.position().to_string());
            glib::Propagation::Proceed
        });
    }

    /// Drive the interaction that is suspected of growing the heap, then say
    /// what the allocator is holding.
    ///
    /// Selecting a row is what fans out into the details pane and a diff, so
    /// stepping through rows exercises the same path a person does, only
    /// without the pauses that hide a slow accumulation.
    #[cfg(feature = "memprobe")]
    pub fn soak(self: &Rc<Self>, mode: String, count: u32) {
        use crate::memprobe;
        let this = Rc::clone(self);
        let step = Cell::new(0u32);
        let waited = Cell::new(0u32);
        glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
            let rows = match this.history.borrow().as_ref() {
                Some(h) => h.row_count() as u32,
                None => {
                    waited.set(waited.get() + 1);
                    return if waited.get() > 200 {
                        eprintln!("memprobe: no repository loaded, giving up");
                        glib::ControlFlow::Break
                    } else {
                        glib::ControlFlow::Continue
                    };
                }
            };
            if rows == 0 {
                return glib::ControlFlow::Break;
            }
            let i = step.get();
            if i == 0 {
                memprobe::report("baseline");
            }
            if i >= count {
                memprobe::report("end");
                // The difference between these two lines is the part glibc was
                // holding but could have returned.
                memprobe::trim();
                memprobe::report("end+trim");
                if let Some(app) = this.window.application() {
                    app.quit();
                }
                return glib::ControlFlow::Break;
            }
            match mode.as_str() {
                // Every write operation ends in a reload, so this is the
                // operation a working session repeats most.
                "reload" => this.reload(),
                // Switching repositories has to drop the whole previous
                // history; if anything still holds it, this is where it shows.
                "switch" => {
                    let list = crate::config::recent_repositories();
                    if list.len() >= 2 {
                        this.open(std::path::PathBuf::from(&list[(i as usize) % 2]));
                    }
                }
                // Just the model swap, with no git and no other refresh, to
                // pin the leak on this one call.
                "model" => {
                    if let Some(h) = this.history.borrow().as_ref() {
                        this.model.set_history(std::sync::Arc::clone(h));
                    }
                }
                // The signal alone, without replacing the history behind it.
                "changed" => {
                    let n = this.model.n_items();
                    this.model.items_changed(0, n, n);
                }
                // The same signal with the view detached, to say whether the
                // memory is the model's or the widget's.
                "detached" => {
                    if i == 0 {
                        this.view.set_model(None::<&gtk::SingleSelection>);
                    }
                    let n = this.model.n_items();
                    this.model.items_changed(0, n, n);
                }
                _ => this.selection.set_selected(i % rows),
            }
            step.set(i + 1);
            if (i + 1) % 25 == 0 {
                memprobe::report(&format!("row{}", i + 1));
            }
            glib::ControlFlow::Continue
        });
    }

    /// Render the window to a PNG and quit.
    ///
    /// A development aid, driven by `NWGG_SCREENSHOT`: it renders the widget
    /// tree offscreen rather than capturing the screen, so verifying a change
    /// never means photographing whatever else the user has open.
    pub fn capture_to(self: &Rc<Self>, path: PathBuf) {
        let this = Rc::clone(self);
        // Polling rather than a fixed delay: a fixed wait is a guess about how
        // long the compositor and git will take, and it lost that race roughly
        // two runs in three whenever the machine was busy.
        // Some things worth photographing arrive over the network. A minimum
        // wait, in milliseconds, gives them time without turning the ordinary
        // case into a fixed delay.
        let least = std::env::var("NWGG_SCREENSHOT_AFTER")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .map_or(6, |ms| ms / 200);
        let attempts = Cell::new(0u32);
        glib::timeout_add_local(std::time::Duration::from_millis(200), move || {
            attempts.set(attempts.get() + 1);
            let ready = this.window.is_mapped()
                && this.history.borrow().is_some()
                // A few extra ticks so the list has bound its rows and the
                // details pane has come back from git.
                && attempts.get() >= least;
            let give_up = attempts.get() > least + 60;

            if !ready && !give_up {
                return glib::ControlFlow::Continue;
            }
            if !this.write_png(&path) && !give_up {
                return glib::ControlFlow::Continue;
            }
            if let Some(app) = this.window.application() {
                app.quit();
            }
            glib::ControlFlow::Break
        });
    }

    /// Render the widget tree offscreen. Returns false when there is nothing to
    /// render yet, so the caller can come back and try again.
    fn write_png(&self, path: &std::path::Path) -> bool {
        // A dialog is an overlay the window's own paintable does not draw, so
        // when one is up it is the thing to photograph.
        let subject: gtk::Widget = match self.window.visible_dialog() {
            Some(dialog) => dialog.upcast(),
            None => self.window.clone().upcast(),
        };
        let (w, h) = (subject.width(), subject.height());
        if w <= 0 || h <= 0 {
            return false;
        }
        let paintable = gtk::WidgetPaintable::new(Some(&subject));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, w as f64, h as f64);
        let (Some(node), Some(renderer)) =
            (snapshot.to_node(), self.window.native().and_then(|n| n.renderer()))
        else {
            return false;
        };
        match renderer.render_texture(&node, None).save_to_png(path) {
            Ok(()) => {
                eprintln!("wrote {}", path.display());
                true
            }
            Err(e) => {
                eprintln!("screenshot failed: {e}");
                false
            }
        }
    }
}

/// What is at the top of the list: the newest commit, and whether the working
/// tree row is sitting above it.
fn top_of(history: &History) -> landing::Top {
    landing::Top {
        uncommitted: history.meta.first().is_some_and(|m| m.kind == RowKind::Uncommitted),
        commit: history
            .meta
            .iter()
            .find(|m| m.kind == RowKind::Commit)
            .map(|m| history.store.oid(m.id)),
    }
}

/// The commit on a row, or `None` for the synthetic rows that are not commits.
fn commit_oid_at(history: &History, row: usize) -> Option<Oid> {
    history
        .meta
        .get(row)
        .filter(|m| m.kind == RowKind::Commit)
        .map(|m| history.store.oid(m.id))
}

/// The repository switcher's menu: what was open before, then the ways to get
/// something new.
fn repository_menu() -> gio::Menu {
    let menu = gio::Menu::new();

    // A path that has been moved or deleted is worse than useless in a switcher:
    // picking it only produces an error.
    let recent: Vec<String> = config::recent_repositories()
        .into_iter()
        .filter(|path| std::path::Path::new(path).is_dir())
        .collect();

    if !recent.is_empty() {
        let section = gio::Menu::new();
        for (label, path) in recent_labels(&recent) {
            let item = gio::MenuItem::new(Some(&label), None);
            item.set_action_and_target_value(
                Some("win.git"),
                Some(&("repo-recent", path.as_str()).to_variant()),
            );
            section.append_item(&item);
        }
        menu.append_section(Some("Recent"), &section);
    }

    let open = gio::Menu::new();
    open.append_item(&menu_item("Open Repository\u{2026}", "repo-open"));
    open.append_item(&menu_item("Clone\u{2026}", "repo-clone"));
    open.append_item(&menu_item("New Repository\u{2026}", "repo-init"));
    menu.append_section(None, &open);

    if !recent.is_empty() {
        let forget = gio::Menu::new();
        forget.append_item(&menu_item("Clear Recent", "repo-forget"));
        menu.append_section(None, &forget);
    }
    menu
}

/// Label each recent path by its folder name, adding the parent only where two
/// of them would otherwise read the same.
///
/// Showing full paths would make the menu unreadable; showing bare names would
/// make two checkouts of the same project indistinguishable.
pub fn recent_labels(paths: &[String]) -> Vec<(String, String)> {
    let name_of = |path: &str| {
        std::path::Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string())
    };
    let names: Vec<String> = paths.iter().map(|p| name_of(p)).collect();

    paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let name = &names[index];
            let ambiguous = names.iter().enumerate().any(|(other, n)| other != index && n == name);
            let label = if ambiguous {
                let parent = std::path::Path::new(path)
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned());
                match parent {
                    Some(parent) => format!("{parent}/{name}"),
                    None => name.clone(),
                }
            } else {
                name.clone()
            };
            (label, path.clone())
        })
        .collect()
}

/// A main-menu entry wired to one of the repository-wide verbs.
fn menu_item(label: &str, verb: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some("win.git"), Some(&(verb, "").to_variant()));
    item
}

/// The fetch button's dropdown. Naming the remotes individually matters once a
/// repository has more than one: fetching all of them can be slow, and often
/// only one is the point.
/// What Pull can mean. Each of these ends with your work in a different shape,
/// which is why they are named rather than hidden behind a checkbox.
fn pull_menu() -> gio::Menu {
    let menu = gio::Menu::new();

    let ways = gio::Menu::new();
    ways.append_item(&menu_item("Pull and Merge", "pull-merge"));
    ways.append_item(&menu_item("Pull and Rebase", "pull-rebase"));
    ways.append_item(&menu_item("Pull, Fast-Forward Only", "pull-ff"));
    menu.append_section(None, &ways);

    let more = gio::Menu::new();
    more.append_item(&menu_item("Pull\u{2026}", "pull"));
    menu.append_section(None, &more);
    menu
}

fn fetch_menu(remotes: &[String]) -> gio::Menu {
    let menu = gio::Menu::new();

    let all = gio::Menu::new();
    all.append_item(&menu_item("Fetch All Remotes", "fetch"));
    all.append_item(&menu_item("Fetch and Prune All", "fetch-prune"));
    all.append_item(&menu_item("Fetch and Prune Tags Too", "fetch-prune-tags"));
    menu.append_section(None, &all);

    if remotes.len() > 1 {
        let each = gio::Menu::new();
        for remote in remotes {
            let item = gio::MenuItem::new(Some(&format!("Fetch {remote}")), None);
            item.set_action_and_target_value(
                Some("win.git"),
                Some(&("fetch-remote", remote.as_str()).to_variant()),
            );
            each.append_item(&item);
            let pruned = gio::MenuItem::new(Some(&format!("Fetch and Prune {remote}")), None);
            pruned.set_action_and_target_value(
                Some("win.git"),
                Some(&("fetch-remote-prune", remote.as_str()).to_variant()),
            );
            each.append_item(&pruned);
        }
        menu.append_section(Some("Individually"), &each);
    }
    menu
}

/// The icon-above-caption content used by every header button.
fn tool_content(icon: &str, caption: &str) -> gtk::Box {
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(16);
    let label = gtk::Label::new(Some(caption));
    label.add_css_class("tool-caption");

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);
    content.append(&image);
    content.append(&label);
    content
}

/// A header button with its caption under the icon. The caption is returned so
/// callers that update it later do not have to dig it back out of the tree.
fn tool_button(icon: &str, caption: &str, tooltip: &str, verb: &str) -> (gtk::Button, gtk::Label) {
    let content = tool_content(icon, caption);
    let label = content
        .last_child()
        .and_downcast::<gtk::Label>()
        .expect("tool_content ends with its caption");

    let button = gtk::Button::builder().child(&content).tooltip_text(tooltip).build();
    button.add_css_class("tool-button");
    if !verb.is_empty() {
        button.set_action_name(Some("win.git"));
        button.set_action_target_value(Some(&(verb, "").to_variant()));
    }
    (button, label)
}

/// Append the commit count to a caption, or leave it bare. A zero would be
/// noise on every repository that is up to date.
fn set_caption(label: &gtk::Label, base: &str, count: u32) {
    if count == 0 {
        label.set_text(base);
    } else {
        label.set_text(&format!("{base} {count}"));
    }
}

fn capitalise(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn plural(count: u32) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn popup(menu: &gio::Menu, at: &gtk::Widget, x: f64, y: f64) {
    let popover = gtk::PopoverMenu::from_model(Some(menu));
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_parent(at);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.connect_closed(|popover| {
        // Unparenting during the signal would destroy the widget mid-emission.
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

/// A revision as the user should read it: a ref keeps its name, a hash is
/// abbreviated.
fn pretty_rev(rev: &str) -> String {
    let is_hash = rev.len() >= 40 && rev.bytes().all(|b| b.is_ascii_hexdigit());
    if is_hash { format!("commit {}", &rev[..9]) } else { rev.to_string() }
}

fn describe_head(history: &History) -> String {
    match &history.head {
        Some(Head::Branch { name, .. }) => name.clone(),
        Some(Head::Detached { oid }) => format!("detached at {}", oid.short(7)),
        None => "unborn".to_string(),
    }
}

// Referenced by the row-kind aware menus.
#[allow(dead_code)]
fn _unused(_: RowKind) {}
