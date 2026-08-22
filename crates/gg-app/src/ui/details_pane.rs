//! What a commit contains: its message, the files it touched, and their diffs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gg_core::History;
use gg_core::history::RowKind;
use gg_core::model::{FileChange, Head};
use gtk::{gdk, gio, glib, pango};

use crate::model::FileObject;
use crate::ui::DiffView;

/// How tall the commit message may grow before it starts scrolling. Enough for
/// a substantial message, small enough that the file list is always in view.
const BODY_MAX_HEIGHT: i32 = 200;

/// Called with the path when a file is picked, plus the row it belongs to —
/// `None` while a comparison between two commits is on show, which belongs to
/// no row — and whether the file has staged and unstaged changes.
type OnFile = RefCell<Option<Box<dyn Fn(Option<usize>, String, bool, bool)>>>;
/// Called with an abbreviated hash when a parent link is clicked.
type OnParent = RefCell<Option<Box<dyn Fn(String)>>>;
/// Called with the paths to move and which way: `true` stages, `false` unstages.
type OnStage = RefCell<Option<Box<dyn Fn(Vec<String>, bool)>>>;
/// Called when a file row is right-clicked: the path, whether it is staged, and
/// where to put the menu.
type OnFileMenu = RefCell<Option<Box<dyn Fn(String, bool, gtk::Widget, f64, f64)>>>;

pub struct DetailsPane {
    pub root: gtk::Paned,
    pub diff: Rc<DiffView>,
    subject: gtk::Label,
    body: gtk::Label,
    body_scroller: gtk::ScrolledWindow,
    meta_grid: gtk::Grid,
    file_count: gtk::Label,
    staging_bar: gtk::Box,
    /// True while the uncommitted row is shown, where files can be staged.
    staging: Cell<bool>,
    files: gio::ListStore,
    selection: gtk::SingleSelection,
    /// Row the currently shown content belongs to, so a late reply for another
    /// row can be dropped.
    pub showing: RefCell<Option<usize>>,
    on_file: OnFile,
    on_parent: OnParent,
    on_stage: OnStage,
    on_file_menu: OnFileMenu,
}

impl DetailsPane {
    pub fn new() -> Rc<Self> {
        let subject = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .selectable(true)
            // A wrapping label with no bound reports a natural width smaller
            // than its own minimum, which GTK complains about and which makes
            // the pane refuse to shrink.
            .max_width_chars(40)
            .width_chars(20)
            .build();
        subject.add_css_class("title-4");

        let body = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .selectable(true)
            // Visibility is the scroller's job now. Leaving this false kept the
            // label hidden inside a scroller that was itself correctly shown,
            // so the message area rendered as an empty box.
            .max_width_chars(48)
            .width_chars(20)
            .build();
        body.add_css_class("commit-body");

        let meta_grid = gtk::Grid::builder().row_spacing(2).column_spacing(12).build();

        let files = gio::ListStore::new::<FileObject>();
        let selection = gtk::SingleSelection::new(Some(files.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);

        // The factory closures need the pane, which does not exist yet, so they
        // reach it through a slot filled in once it does.
        let slot: Rc<RefCell<Option<Rc<DetailsPane>>>> = Rc::new(RefCell::new(None));

        let factory = gtk::SignalListItemFactory::new();
        {
            let slot = Rc::clone(&slot);
            factory.connect_setup(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.set_margin_start(4);
                row.set_margin_end(4);

                // Stage/unstage lives on the row itself: reaching for a menu to
                // move one file is the commonest thing in this pane.
                let toggle = gtk::Button::builder()
                    .icon_name("list-add-symbolic")
                    .has_frame(false)
                    .valign(gtk::Align::Center)
                    .build();
                toggle.add_css_class("stage-toggle");
                row.append(&toggle);

                let badge = gtk::Label::new(None);
                badge.add_css_class("change-badge");
                badge.set_width_chars(1);
                row.append(&badge);

                let path = gtk::Label::builder()
                    .xalign(0.0)
                    .hexpand(true)
                    .ellipsize(pango::EllipsizeMode::Start)
                    .build();
                row.append(&path);

                let stats = gtk::Label::new(None);
                stats.add_css_class("dim-label");
                stats.add_css_class("caption");
                row.append(&stats);

                {
                    let slot = Rc::clone(&slot);
                    let item = item.clone();
                    toggle.connect_clicked(move |_| {
                        let Some(pane) = slot.borrow().clone() else { return };
                        let Some(file) = item.item().and_downcast::<FileObject>() else { return };
                        if let Some(callback) = pane.on_stage.borrow().as_ref() {
                            // A file dirty on both sides stages the rest of it.
                            callback(vec![file.path()], !file.staged() || file.unstaged());
                        }
                    });
                }
                {
                    let slot = Rc::clone(&slot);
                    let item = item.clone();
                    let gesture = gtk::GestureClick::new();
                    gesture.set_button(gdk::BUTTON_SECONDARY);
                    gesture.connect_pressed(move |gesture, _, x, y| {
                        let Some(pane) = slot.borrow().clone() else { return };
                        let Some(file) = item.item().and_downcast::<FileObject>() else { return };
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                        if let (Some(widget), Some(callback)) =
                            (gesture.widget(), pane.on_file_menu.borrow().as_ref())
                        {
                            callback(file.path(), file.staged(), widget, x, y);
                        }
                    });
                    row.add_controller(gesture);
                }

                item.set_child(Some(&row));
            });
        }
        {
            let slot = Rc::clone(&slot);
            factory.connect_bind(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                let row = item.child().and_downcast::<gtk::Box>().unwrap();
                let Some(file) = item.item().and_downcast::<FileObject>() else { return };
                let staging = slot.borrow().as_ref().is_some_and(|p| p.staging.get());

                let toggle = row.first_child().and_downcast::<gtk::Button>().unwrap();
                toggle.set_visible(staging);
                let fully_staged = file.staged() && !file.unstaged();
                toggle.set_icon_name(if fully_staged {
                    "list-remove-symbolic"
                } else {
                    "list-add-symbolic"
                });
                toggle.set_tooltip_text(Some(if fully_staged { "Unstage" } else { "Stage" }));

                let badge = toggle.next_sibling().and_downcast::<gtk::Label>().unwrap();
                badge.set_text(&file.kind().letter().to_string());
                for class in
                    ["change-added", "change-deleted", "change-renamed", "change-modified", "change-conflict"]
                {
                    badge.remove_css_class(class);
                }
                badge.add_css_class(file.badge_class());

                let path = badge.next_sibling().and_downcast::<gtk::Label>().unwrap();
                path.set_text(&file.path());
                path.remove_css_class("file-unstaged");
                if staging && !fully_staged {
                    path.add_css_class("file-unstaged");
                }
                path.set_tooltip_text(Some(&describe_file(&file, staging)));

                let stats = path.next_sibling().and_downcast::<gtk::Label>().unwrap();
                stats.set_text(&file.stats());
            });
        }

        let list = gtk::ListView::new(Some(selection.clone()), Some(factory));
        list.add_css_class("file-list");
        list.set_vexpand(true);

        let file_count = gtk::Label::builder().xalign(0.0).build();
        file_count.add_css_class("dim-label");
        file_count.add_css_class("caption-heading");
        file_count.set_margin_start(10);
        file_count.set_margin_top(6);
        file_count.set_margin_bottom(2);

        // Identity first and fixed: a long message must never push the author,
        // the date or the hash out of sight.
        let stage_all = gtk::Button::with_label("Stage All");
        stage_all.add_css_class("flat");
        let unstage_all = gtk::Button::with_label("Unstage All");
        unstage_all.add_css_class("flat");
        let staging_bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        staging_bar.set_margin_start(6);
        staging_bar.set_margin_end(6);
        staging_bar.set_margin_bottom(2);
        staging_bar.append(&stage_all);
        staging_bar.append(&unstage_all);
        staging_bar.set_visible(false);

        let header = gtk::Box::new(gtk::Orientation::Vertical, 6);
        header.set_margin_start(10);
        header.set_margin_end(10);
        header.set_margin_top(10);
        header.append(&subject);
        header.append(&meta_grid);

        // The body is the one part with no bound on its size. Left in the fixed
        // header it pushed the file list off the bottom of the window entirely,
        // which is exactly the thing this pane exists to show. It gets its own
        // scroller instead: short messages take only the room they need, long
        // ones stop growing and scroll.
        body.set_margin_start(10);
        body.set_margin_end(10);
        let body_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .propagate_natural_height(true)
            .max_content_height(BODY_MAX_HEIGHT)
            .visible(false)
            .child(&body)
            .build();
        body_scroller.add_css_class("commit-body-scroller");

        let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
        left.append(&header);
        left.append(&body_scroller);
        left.append(&file_count);
        left.append(&staging_bar);
        left.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        left.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&list)
                .build(),
        );

        let diff = DiffView::new();
        let root = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .position(380)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .start_child(&left)
            .end_child(&diff.root)
            .build();

        let this = Rc::new(DetailsPane {
            root,
            diff,
            subject,
            body,
            body_scroller,
            meta_grid,
            file_count,
            staging_bar,
            staging: Cell::new(false),
            files,
            selection,
            showing: RefCell::new(None),
            on_file: RefCell::new(None),
            on_parent: RefCell::new(None),
            on_stage: RefCell::new(None),
            on_file_menu: RefCell::new(None),
        });
        slot.replace(Some(Rc::clone(&this)));

        for (button, stage) in [(stage_all, true), (unstage_all, false)] {
            let that = Rc::clone(&this);
            button.connect_clicked(move |_| {
                if let Some(callback) = that.on_stage.borrow().as_ref() {
                    // An empty path list means "everything"; the caller turns
                    // that into `git add -A` or a reset of the whole index.
                    callback(Vec::new(), stage);
                }
            });
        }

        {
            let that = Rc::clone(&this);
            this.selection.connect_selection_changed(move |selection, _, _| {
                let Some(file) = selection.selected_item().and_downcast::<FileObject>() else {
                    return;
                };
                let row = *that.showing.borrow();
                if let Some(callback) = that.on_file.borrow().as_ref() {
                    callback(row, file.path(), file.staged(), file.unstaged());
                }
            });
        }
        this
    }

    pub fn connect_file_selected(&self, f: impl Fn(Option<usize>, String, bool, bool) + 'static) {
        self.on_file.replace(Some(Box::new(f)));
    }

    pub fn connect_parent_clicked(&self, f: impl Fn(String) + 'static) {
        self.on_parent.replace(Some(Box::new(f)));
    }

    pub fn connect_stage(&self, f: impl Fn(Vec<String>, bool) + 'static) {
        self.on_stage.replace(Some(Box::new(f)));
    }

    pub fn connect_file_menu(
        &self,
        f: impl Fn(String, bool, gtk::Widget, f64, f64) + 'static,
    ) {
        self.on_file_menu.replace(Some(Box::new(f)));
    }

    /// Whether the pane is showing the working tree, where files can be moved
    /// into and out of the index.
    pub fn is_staging(&self) -> bool {
        self.staging.get()
    }

    /// Switch the pane to showing a range between two commits rather than one
    /// row of the graph.
    pub fn show_range(self: &Rc<Self>, from: &str, to: &str) {
        self.showing.replace(None);
        self.staging.set(false);
        self.staging_bar.set_visible(false);
        self.files.remove_all();
        self.body.set_text("");
        self.body_scroller.set_visible(false);
        while let Some(child) = self.meta_grid.first_child() {
            self.meta_grid.remove(&child);
        }
        self.subject.set_text(&format!("{from} \u{2192} {to}"));
        self.add_meta(0, "Comparing", &format!("{from} with {to}"));
        self.file_count.set_text("Comparing\u{2026}");
        self.diff.clear("Select a file");
    }

    pub fn set_range_files(self: &Rc<Self>, files: &[FileChange]) {
        self.files.remove_all();
        for change in files {
            self.files.append(&FileObject::new(change));
        }
        self.file_count.set_text(&match files.len() {
            0 => "These commits have the same content".to_string(),
            1 => "1 file differs".to_string(),
            n => format!("{n} files differ"),
        });
        if !files.is_empty() {
            self.selection.set_selected(0);
        }
    }

    pub fn clear(&self) {
        self.showing.replace(None);
        self.staging.set(false);
        self.staging_bar.set_visible(false);
        self.subject.set_text("");
        self.body.set_text("");
        self.body_scroller.set_visible(false);
        self.files.remove_all();
        self.file_count.set_text("");
        while let Some(child) = self.meta_grid.first_child() {
            self.meta_grid.remove(&child);
        }
        self.diff.clear("No commit selected");
    }

    /// Fill in what is known immediately, before git has been asked anything.
    pub fn show_row(self: &Rc<Self>, history: &Arc<History>, row: usize) {
        self.showing.replace(Some(row));
        self.files.remove_all();
        self.file_count.set_text("Loading\u{2026}");
        self.diff.clear("Select a file");

        let meta = history.meta[row];
        // Files can only be staged on the working-tree row; everywhere else the
        // list is a record of what a commit already contains.
        let staging = meta.kind == RowKind::Uncommitted;
        self.staging.set(staging);
        self.staging_bar.set_visible(staging);

        while let Some(child) = self.meta_grid.first_child() {
            self.meta_grid.remove(&child);
        }
        self.body.set_text("");
        self.body_scroller.set_visible(false);

        match meta.kind {
            RowKind::Uncommitted => {
                self.subject.set_text("Uncommitted changes");
                if let Some(branch) = history.head.as_ref().and_then(Head::branch_name) {
                    self.add_meta(0, "On branch", branch);
                }
                // The count belongs on the line above the list, where it can
                // distinguish staged from pending; repeating a different tally
                // here only invited the two to disagree.
            }
            RowKind::Stash(i) => {
                let stash = history.stashes.get(i as usize);
                self.subject
                    .set_text(stash.map(|s| s.message.as_str()).unwrap_or("Stash"));
                if let Some(stash) = stash {
                    self.add_meta(0, "Stash", &stash.selector);
                    self.add_meta(1, "Commit", &history.store.oid(meta.id).to_hex());
                }
            }
            RowKind::Commit => {
                self.subject.set_text(history.store.subject(meta.id));
                let mut line = 0;
                if let Some(author) = history.store.author(meta.id) {
                    self.add_meta(
                        line,
                        "Author",
                        &format!("{} <{}>", author.name, author.email),
                    );
                    line += 1;
                }
                self.add_meta(line, "Date", &format_time(history.store.author_time(meta.id)));
                line += 1;
                let committer = history.store.committer(meta.id);
                if let Some(committer) = committer {
                    let author = history.store.author(meta.id);
                    // Only worth a line when it differs; on most commits it does not.
                    if author.map(|a| (&a.name, &a.email)) != Some((&committer.name, &committer.email)) {
                        self.add_meta(
                            line,
                            "Committer",
                            &format!("{} <{}>", committer.name, committer.email),
                        );
                        line += 1;
                    }
                }
                self.add_meta(line, "Commit", &history.store.oid(meta.id).to_hex());
                line += 1;

                let parents: Vec<String> = history
                    .store
                    .parents(meta.id)
                    .iter()
                    .map(|p| history.store.oid(*p).short(9))
                    .collect();
                if !parents.is_empty() {
                    self.add_parents(line, &parents);
                }
            }
        }
    }

    /// Fill in what needed git.
    pub fn set_files(self: &Rc<Self>, row: usize, message: &str, files: &[FileChange]) {
        if *self.showing.borrow() != Some(row) {
            return;
        }
        // The subject is already shown on its own line; the rest is the body.
        let body = message.split_once('\n').map(|(_, rest)| rest.trim()).unwrap_or("");
        self.body.set_text(body);
        self.body_scroller.set_visible(!body.is_empty());
        // A message the user has just switched to should start at the top, not
        // wherever the previous one happened to be scrolled.
        self.body_scroller.vadjustment().set_value(0.0);

        self.files.remove_all();
        if self.staging.get() {
            // Staged first: that is the set about to become a commit, so it is
            // the one the user is checking before pressing Commit.
            let mut ordered: Vec<&FileChange> = files.iter().collect();
            ordered.sort_by_key(|f| !(f.staged && !f.unstaged));
            for change in ordered {
                self.files.append(&FileObject::new(change));
            }
        } else {
            for change in files {
                self.files.append(&FileObject::new(change));
            }
        }
        self.file_count.set_text(&self.summarise(files));
        if !files.is_empty() {
            self.selection.set_selected(0);
        } else {
            self.diff.clear("No files changed");
        }
    }

    pub fn set_error(&self, row: usize, error: &str) {
        if *self.showing.borrow() != Some(row) {
            return;
        }
        self.file_count.set_text("Could not read the changes");
        self.diff.show_error("", error);
    }

    /// The line above the file list. While staging, it has to say how much is
    /// actually going into the commit, not just how much has changed.
    fn summarise(&self, files: &[FileChange]) -> String {
        if !self.staging.get() {
            return match files.len() {
                0 => "No files changed".to_string(),
                1 => "1 file changed".to_string(),
                n => format!("{n} files changed"),
            };
        }
        let staged = files.iter().filter(|f| f.staged).count();
        let pending = files.iter().filter(|f| f.unstaged).count();
        match (staged, pending) {
            (0, 0) => "Nothing to commit".to_string(),
            (0, n) => format!("{n} not staged"),
            (n, 0) => format!("{n} staged"),
            (s, p) => format!("{s} staged \u{00b7} {p} not staged"),
        }
    }

    fn add_meta(&self, line: i32, label: &str, value: &str) {
        let key = gtk::Label::builder().xalign(1.0).label(label).build();
        key.add_css_class("dim-label");
        key.add_css_class("caption");
        let value = gtk::Label::builder()
            .xalign(0.0)
            .label(value)
            .selectable(true)
            .ellipsize(pango::EllipsizeMode::End)
            .hexpand(true)
            .width_chars(12)
            .max_width_chars(40)
            .build();
        value.add_css_class("caption");
        self.meta_grid.attach(&key, 0, line, 1, 1);
        self.meta_grid.attach(&value, 1, line, 1, 1);
    }

    fn add_parents(self: &Rc<Self>, line: i32, parents: &[String]) {
        let key = gtk::Label::builder()
            .xalign(1.0)
            .label(if parents.len() > 1 { "Parents" } else { "Parent" })
            .build();
        key.add_css_class("dim-label");
        key.add_css_class("caption");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for parent in parents {
            let button = gtk::Button::builder().label(parent).has_frame(false).build();
            button.add_css_class("flat");
            button.add_css_class("caption");
            button.add_css_class("parent-link");
            let that = Rc::clone(self);
            let parent = parent.clone();
            button.connect_clicked(move |_| {
                if let Some(callback) = that.on_parent.borrow().as_ref() {
                    callback(parent.clone());
                }
            });
            row.append(&button);
        }
        self.meta_grid.attach(&key, 0, line, 1, 1);
        self.meta_grid.attach(&row, 1, line, 1, 1);
    }
}

/// Tooltip for a file row: where its changes are, and what it was called before
/// if it was renamed.
fn describe_file(file: &FileObject, staging: bool) -> String {
    let mut text = match file.old_path() {
        Some(old) => format!("{old}\n\u{2192} {}", file.path()),
        None => file.path(),
    };
    if staging {
        let state = match (file.staged(), file.unstaged()) {
            (true, true) => "staged, with further changes not staged",
            (true, false) => "staged",
            _ => "not staged",
        };
        text.push_str(&format!("\n{state}"));
    }
    text
}

fn format_time(unix: i64) -> String {
    glib::DateTime::from_unix_local(unix)
        .and_then(|d| d.format("%Y-%m-%d %H:%M:%S"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}
