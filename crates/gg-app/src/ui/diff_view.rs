//! Showing one file's changes, unified or side by side.
//!
//! The patch is parsed rather than dumped as text, which buys two things a
//! plain `git diff` pane cannot have: real line numbers from *both* sides in the
//! gutter, and a side-by-side layout where a modified line sits opposite the one
//! it replaced.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gg_core::git::patch::{self, FilePatch, LineKind, Selection, align};
use gtk::{gdk, glib, pango};
use sourceview5::prelude::*;

/// Buffer line to the file line numbers it came from.
type LineNumbers = Rc<RefCell<Vec<(Option<u32>, Option<u32>)>>>;
/// Buffer line to the patch it came from: file index, hunk index, line index.
/// `None` for hunk headers, which belong to no line of either file.
type PatchIndex = Rc<RefCell<Vec<Option<(usize, usize, usize)>>>>;
/// Called with a finished patch and whether to apply it in reverse.
type OnApply = RefCell<Option<Box<dyn Fn(String, bool)>>>;

/// Which comparison the view is showing, and therefore what staging means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiffSide {
    /// A commit against its parent. Nothing to stage.
    Commit,
    /// Working tree against the index: changes that can be staged.
    Unstaged,
    /// Index against HEAD: changes that can be taken back out.
    Staged,
}

pub struct DiffView {
    pub root: gtk::Box,
    stack: gtk::Stack,
    placeholder: adw::StatusPage,
    unified: sourceview5::View,
    unified_numbers: LineNumbers,
    unified_index: PatchIndex,
    stage_bar: gtk::Box,
    stage_hunk: gtk::Button,
    stage_selection: gtk::Button,
    side: RefCell<DiffSide>,
    on_apply: OnApply,
    left: sourceview5::View,
    left_numbers: LineNumbers,
    left_index: PatchIndex,
    right: sourceview5::View,
    right_numbers: LineNumbers,
    right_index: PatchIndex,
    title: gtk::Label,
    stats: gtk::Label,
    split_toggle: gtk::ToggleButton,
    /// Kept so a light/dark switch can repaint without going back to git, and
    /// so a staging request can be turned back into a patch.
    current: RefCell<Vec<FilePatch>>,
}

impl DiffView {
    pub fn new() -> Rc<Self> {
        let unified_index: PatchIndex = Rc::new(RefCell::new(Vec::new()));
        let (unified, unified_numbers, unified_scroller) = build_view(Side::Both);
        let left_index: PatchIndex = Rc::new(RefCell::new(Vec::new()));
        let right_index: PatchIndex = Rc::new(RefCell::new(Vec::new()));
        let (left, left_numbers, left_scroller) = build_view(Side::Old);
        let (right, right_numbers, right_scroller) = build_view(Side::New);

        // One adjustment for both panes: scrolling either moves the other, which
        // is the only way the alignment is any use.
        right_scroller.set_vadjustment(Some(&left_scroller.vadjustment()));

        let split = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        left_scroller.set_hexpand(true);
        right_scroller.set_hexpand(true);
        split.append(&left_scroller);
        split.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        split.append(&right_scroller);

        let placeholder = adw::StatusPage::builder()
            .icon_name("text-x-generic-symbolic")
            .title("No file selected")
            .description("Pick a file to see what changed.")
            .build();
        placeholder.add_css_class("compact");

        let stack = gtk::Stack::new();
        stack.add_named(&placeholder, Some("empty"));
        stack.add_named(&unified_scroller, Some("unified"));
        stack.add_named(&split, Some("split"));
        stack.set_visible_child_name("empty");
        stack.set_vexpand(true);

        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::Start)
            .hexpand(true)
            .build();
        title.add_css_class("heading");
        let stats = gtk::Label::new(None);
        stats.add_css_class("dim-label");
        stats.add_css_class("caption");

        let split_toggle = gtk::ToggleButton::builder()
            .icon_name("view-dual-symbolic")
            .tooltip_text("Side by side")
            .has_frame(false)
            // Whichever way the user reads diffs, they read them that way every
            // time; asking again on each launch would be pointless.
            .active(crate::config::get("diff-split").as_deref() == Some("true"))
            .build();

        let stage_hunk = gtk::Button::with_label("Stage Hunk");
        stage_hunk.add_css_class("flat");
        let stage_selection = gtk::Button::with_label("Stage Selection");
        stage_selection.add_css_class("flat");
        let stage_bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        stage_bar.append(&stage_hunk);
        stage_bar.append(&stage_selection);
        stage_bar.set_visible(false);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.set_margin_start(10);
        header.set_margin_end(6);
        header.set_margin_top(4);
        header.set_margin_bottom(4);
        header.append(&title);
        header.append(&stage_bar);
        header.append(&stats);
        header.append(&split_toggle);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&header);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&stack);

        let this = Rc::new(DiffView {
            root,
            stack,
            placeholder,
            unified,
            unified_numbers,
            unified_index,
            stage_bar,
            stage_hunk,
            stage_selection,
            side: RefCell::new(DiffSide::Commit),
            on_apply: RefCell::new(None),
            left,
            left_numbers,
            left_index,
            right,
            right_numbers,
            right_index,
            title,
            stats,
            split_toggle,
            current: RefCell::new(Vec::new()),
        });

        {
            let that = Rc::clone(&this);
            this.split_toggle.connect_toggled(move |toggle| {
                crate::config::set("diff-split", if toggle.is_active() { "true" } else { "false" });
                that.show_current_mode();
                that.sync_stage_bar();
            });
        }
        {
            let that = Rc::clone(&this);
            this.stage_hunk.connect_clicked(move |_| that.apply_from_buffer(false));
        }
        {
            let that = Rc::clone(&this);
            this.stage_selection.connect_clicked(move |_| that.apply_from_buffer(true));
        }
        {
            // Line-highlight colours come from the palette, so a theme change
            // needs the buffers filled again.
            let that = Rc::clone(&this);
            adw::StyleManager::default().connect_dark_notify(move |_| {
                let patches = that.current.borrow().clone();
                if !patches.is_empty() {
                    that.render(&patches);
                }
            });
        }
        this
    }

    pub fn clear(&self, message: &str) {
        self.current.borrow_mut().clear();
        self.title.set_text("");
        self.stats.set_text("");
        self.placeholder.set_title(message);
        self.placeholder.set_description(None);
        self.stack.set_visible_child_name("empty");
    }

    pub fn show_error(&self, path: &str, error: &str) {
        self.current.borrow_mut().clear();
        self.title.set_text(path);
        self.stats.set_text("");
        self.placeholder.set_title("Could not read the diff");
        self.placeholder.set_description(Some(error));
        self.stack.set_visible_child_name("empty");
    }

    pub fn connect_apply(&self, f: impl Fn(String, bool) + 'static) {
        self.on_apply.replace(Some(Box::new(f)));
    }

    /// Turn what the user has selected in the unified buffer into a patch and
    /// hand it up to be applied.
    ///
    /// `use_selection` distinguishes the two buttons: one takes the whole hunk
    /// the cursor is in, the other only the lines actually highlighted.
    fn apply_from_buffer(self: &Rc<Self>, use_selection: bool) {
        let side = *self.side.borrow();
        let reverse = match side {
            DiffSide::Unstaged => false,
            DiffSide::Staged => true,
            DiffSide::Commit => return,
        };

        // Whichever buffer the user is actually in. In the split view a
        // selection lives in one pane or the other, so the pane holding one
        // wins; failing that, the pane with the keyboard focus.
        let (buffer, index) = if self.split_toggle.is_active() {
            let left = self.left.buffer();
            let right = self.right.buffer();
            let use_right = right.selection_bounds().is_some()
                || (left.selection_bounds().is_none() && self.right.has_focus());
            if use_right {
                (right, Rc::clone(&self.right_index))
            } else {
                (left, Rc::clone(&self.left_index))
            }
        } else {
            (self.unified.buffer(), Rc::clone(&self.unified_index))
        };

        let (from, to) = match buffer.selection_bounds() {
            Some((start, end)) => (start.line(), end.line()),
            None => {
                let cursor = buffer.iter_at_mark(&buffer.get_insert());
                (cursor.line(), cursor.line())
            }
        };

        let index = index.borrow();
        let mut chosen: Vec<(usize, usize, usize)> = Vec::new();
        for line in from..=to {
            if let Some(Some(entry)) = index.get(line as usize) {
                chosen.push(*entry);
            }
        }
        if chosen.is_empty() {
            return;
        }

        let patches = self.current.borrow();
        // Everything shown belongs to one file, so the first entry names it.
        let file_index = chosen[0].0;
        let Some(file) = patches.get(file_index) else { return };

        let mut parts: Vec<(&gg_core::git::patch::Hunk, Selection)> = Vec::new();
        let mut owned: Vec<Vec<usize>> = Vec::new();
        let hunks: Vec<usize> = {
            let mut seen: Vec<usize> = chosen.iter().map(|(_, h, _)| *h).collect();
            seen.dedup();
            seen
        };
        for hunk_index in &hunks {
            let lines: Vec<usize> =
                chosen.iter().filter(|(_, h, _)| h == hunk_index).map(|(_, _, l)| *l).collect();
            owned.push(lines);
        }
        for (position, hunk_index) in hunks.iter().enumerate() {
            let Some(hunk) = file.hunks.get(*hunk_index) else { continue };
            let selection = if use_selection {
                Selection::Lines(&owned[position])
            } else {
                Selection::WholeHunk
            };
            parts.push((hunk, selection));
        }

        if let Some(text) = patch::build_multi_patch(file, &parts, reverse)
            && let Some(callback) = self.on_apply.borrow().as_ref()
        {
            callback(text, reverse);
        }
    }

    /// Staging works off the unified buffer, where a line selection is
    /// unambiguous. In the split view the same gesture spans two buffers, so the
    /// buttons say why they are unavailable rather than doing something
    /// surprising.
    fn sync_stage_bar(&self) {
        let side = *self.side.borrow();
        let staging = side != DiffSide::Commit;
        self.stage_bar.set_visible(staging);
        if !staging {
            return;
        }
        let (hunk_label, selection_label) = match side {
            DiffSide::Staged => ("Unstage Hunk", "Unstage Selection"),
            _ => ("Stage Hunk", "Stage Selection"),
        };
        if let Some(label) = self.stage_hunk.child().and_downcast::<gtk::Label>() {
            label.set_text(hunk_label);
        }
        if let Some(label) = self.stage_selection.child().and_downcast::<gtk::Label>() {
            label.set_text(selection_label);
        }
        self.stage_hunk.set_sensitive(true);
        self.stage_selection.set_sensitive(true);
        self.stage_hunk.set_tooltip_text(Some("The hunk the cursor is in"));
        self.stage_selection
            .set_tooltip_text(Some("Only the lines highlighted, in either pane"));
    }

    pub fn set_patch(self: &Rc<Self>, path: &str, patches: &[FilePatch], side: DiffSide) {
        self.side.replace(side);
        self.sync_stage_bar();
        self.title.set_text(path);
        *self.current.borrow_mut() = patches.to_vec();

        if patches.is_empty() || patches.iter().all(|f| f.hunks.is_empty() && !f.binary) {
            self.clear("No textual changes");
            self.title.set_text(path);
            return;
        }
        if patches.iter().any(|f| f.binary) {
            self.stats.set_text("binary");
            self.placeholder.set_title("Binary file");
            self.placeholder.set_description(Some("There is no text to compare."));
            self.stack.set_visible_child_name("empty");
            return;
        }

        let added: usize = patches.iter().map(FilePatch::added_lines).sum();
        let removed: usize = patches.iter().map(FilePatch::removed_lines).sum();
        self.stats.set_text(&format!("+{added} \u{2212}{removed}"));

        self.render(patches);
        self.show_current_mode();
    }

    fn show_current_mode(&self) {
        if self.current.borrow().is_empty() {
            return;
        }
        let name = if self.split_toggle.is_active() { "split" } else { "unified" };
        self.stack.set_visible_child_name(name);
    }

    fn render(&self, patches: &[FilePatch]) {
        let dark = adw::StyleManager::default().is_dark();
        self.render_unified(patches, dark);
        self.render_split(patches, dark);
    }

    fn render_unified(&self, patches: &[FilePatch], dark: bool) {
        let buffer = self.unified.buffer();
        let tags = ensure_tags(&buffer, dark);
        buffer.set_text("");

        let mut numbers = Vec::new();
        let mut index: Vec<Option<(usize, usize, usize)>> = Vec::new();
        let mut spans: Vec<(i32, &'static str)> = Vec::new();
        let mut text = String::new();
        let mut line = 0i32;

        for (file_index, file) in patches.iter().enumerate() {
            for (hunk_index, hunk) in file.hunks.iter().enumerate() {
                text.push_str(&hunk.header);
                text.push('\n');
                numbers.push((None, None));
                index.push(None);
                spans.push((line, "hunk"));
                line += 1;

                for (line_index, l) in hunk.lines.iter().enumerate() {
                    text.push(prefix(l.kind));
                    text.push_str(&l.text);
                    text.push('\n');
                    numbers.push((l.old_no, l.new_no));
                    index.push(Some((file_index, hunk_index, line_index)));
                    if let Some(tag) = tag_for(l.kind) {
                        spans.push((line, tag));
                    }
                    line += 1;
                }
            }
        }
        buffer.set_text(text.trim_end_matches('\n'));
        apply_spans(&buffer, &tags, &spans);
        *self.unified_numbers.borrow_mut() = numbers;
        *self.unified_index.borrow_mut() = index;
        self.unified.queue_draw();
    }

    fn render_split(&self, patches: &[FilePatch], dark: bool) {
        let left_buffer = self.left.buffer();
        let right_buffer = self.right.buffer();
        let left_tags = ensure_tags(&left_buffer, dark);
        let right_tags = ensure_tags(&right_buffer, dark);

        let mut left = SideBuild::default();
        let mut right = SideBuild::default();
        let mut line = 0i32;

        for (file_index, file) in patches.iter().enumerate() {
            for (hunk_index, hunk) in file.hunks.iter().enumerate() {
                for build in [&mut left, &mut right] {
                    build.text.push_str(&hunk.header);
                    build.text.push('\n');
                    build.numbers.push((None, None));
                    build.index.push(None);
                    build.spans.push((line, "hunk"));
                }
                line += 1;

                for (old_line, new_line) in align(hunk) {
                    left.push(hunk, old_line, file_index, hunk_index, line, true);
                    right.push(hunk, new_line, file_index, hunk_index, line, false);
                    line += 1;
                }
            }
        }

        left_buffer.set_text(left.text.trim_end_matches('\n'));
        right_buffer.set_text(right.text.trim_end_matches('\n'));
        apply_spans(&left_buffer, &left_tags, &left.spans);
        apply_spans(&right_buffer, &right_tags, &right.spans);
        *self.left_numbers.borrow_mut() = left.numbers;
        *self.right_numbers.borrow_mut() = right.numbers;
        *self.left_index.borrow_mut() = left.index;
        *self.right_index.borrow_mut() = right.index;
        self.left.queue_draw();
        self.right.queue_draw();
    }
}

/// One pane of the side-by-side view while it is being assembled.
#[derive(Default)]
struct SideBuild {
    text: String,
    numbers: Vec<(Option<u32>, Option<u32>)>,
    index: Vec<Option<(usize, usize, usize)>>,
    spans: Vec<(i32, &'static str)>,
}

impl SideBuild {
    fn push(
        &mut self,
        hunk: &gg_core::git::patch::Hunk,
        entry: Option<usize>,
        file_index: usize,
        hunk_index: usize,
        line: i32,
        is_old_side: bool,
    ) {
        match entry.and_then(|i| hunk.lines.get(i).map(|l| (i, l))) {
            Some((line_index, l)) => {
                self.text.push_str(&l.text);
                self.numbers.push(if is_old_side { (l.old_no, None) } else { (None, l.new_no) });
                self.index.push(Some((file_index, hunk_index, line_index)));
                if let Some(tag) = tag_for(l.kind) {
                    self.spans.push((line, tag));
                }
            }
            // Nothing on this side: an empty, dimmed row keeps the two panes
            // lined up.
            None => {
                self.numbers.push((None, None));
                self.index.push(None);
                self.spans.push((line, "filler"));
            }
        }
        self.text.push('\n');
    }
}

/// Which line number a gutter shows.
#[derive(Clone, Copy)]
enum Side {
    Old,
    New,
    /// Unified: both columns.
    Both,
}

fn build_view(side: Side) -> (sourceview5::View, LineNumbers, gtk::ScrolledWindow) {
    let buffer = sourceview5::Buffer::new(None);
    let view = sourceview5::View::with_buffer(&buffer);
    view.set_editable(false);
    // The cursor is what "the hunk you are in" means, and a selection is how
    // individual lines get chosen, so both stay visible here.
    view.set_cursor_visible(true);
    view.set_monospace(true);
    view.set_show_line_numbers(false);
    view.set_wrap_mode(gtk::WrapMode::None);
    view.add_css_class("diff-view");

    let numbers: LineNumbers = Rc::new(RefCell::new(Vec::new()));
    // Both TextViewExt and sourceview's ViewExt define `gutter`; the
    // sourceview one is the one that returns a GtkSourceGutter.
    let gutter = sourceview5::prelude::ViewExt::gutter(&view, gtk::TextWindowType::Left);

    // Buffer lines and file lines do not correspond — hunks skip, and the split
    // view inserts fillers — so the built-in line numbers would be wrong. These
    // renderers read the map built while filling the buffer.
    let columns: &[Side] = match side {
        Side::Both => &[Side::Old, Side::New],
        other => std::slice::from_ref(match other {
            Side::Old => &Side::Old,
            _ => &Side::New,
        }),
    };
    for (position, column) in columns.iter().enumerate() {
        let renderer = sourceview5::GutterRendererText::new();
        renderer.set_xalign(1.0);
        renderer.set_xpad(6);
        renderer.add_css_class("diff-gutter");
        let numbers = Rc::clone(&numbers);
        let column = *column;
        renderer.connect_query_data(move |r, _lines, line| {
            let map = numbers.borrow();
            let entry = map.get(line as usize).copied().unwrap_or((None, None));
            let value = match column {
                Side::Old => entry.0,
                _ => entry.1,
            };
            r.set_text(&value.map(|n| n.to_string()).unwrap_or_default());
        });
        gutter.insert(&renderer, position as i32);
    }

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&view)
        .build();
    (view, numbers, scroller)
}

fn prefix(kind: LineKind) -> char {
    match kind {
        LineKind::Added => '+',
        LineKind::Removed => '-',
        LineKind::NoNewline => '\\',
        LineKind::Context => ' ',
    }
}

fn tag_for(kind: LineKind) -> Option<&'static str> {
    match kind {
        LineKind::Added => Some("added"),
        LineKind::Removed => Some("removed"),
        _ => None,
    }
}

/// Create the highlight tags once per buffer, refreshing their colours when the
/// theme has changed underneath them.
fn ensure_tags(buffer: &gtk::TextBuffer, dark: bool) -> gtk::TextTagTable {
    let table = buffer.tag_table();
    let palette: [(&str, u32, Option<u32>); 4] = if dark {
        [
            ("added", 0x1b3a24, Some(0xb7f0c8)),
            ("removed", 0x45202a, Some(0xf7c5cd)),
            ("filler", 0x2c2c31, None),
            ("hunk", 0x2a3038, Some(0x9aa5b4)),
        ]
    } else {
        [
            ("added", 0xe4f6e8, Some(0x11492a)),
            ("removed", 0xfceaec, Some(0x6d1420)),
            ("filler", 0xe9e9ee, None),
            ("hunk", 0xeaeef4, Some(0x5a6472)),
        ]
    };
    for (name, background, foreground) in palette {
        let tag = match table.lookup(name) {
            Some(tag) => tag,
            None => {
                let tag = gtk::TextTag::new(Some(name));
                table.add(&tag);
                tag
            }
        };
        tag.set_background_rgba(Some(&rgb(background)));
        match foreground {
            Some(fg) => tag.set_foreground_rgba(Some(&rgb(fg))),
            None => tag.set_foreground_rgba(None),
        }
        if name == "hunk" {
            tag.set_weight(700);
        }
    }
    table
}

fn apply_spans(buffer: &gtk::TextBuffer, table: &gtk::TextTagTable, spans: &[(i32, &str)]) {
    let last = buffer.line_count();
    for (line, name) in spans {
        if *line >= last {
            continue;
        }
        let Some(tag) = table.lookup(name) else { continue };
        let Some(start) = buffer.iter_at_line(*line) else { continue };
        let mut end = start;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        // Include the newline so the highlight spans the full row rather than
        // stopping at the last character.
        end.forward_char();
        buffer.apply_tag(&tag, &start, &end);
    }
}

fn rgb(hex: u32) -> gdk::RGBA {
    gdk::RGBA::new(
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
        1.0,
    )
}

// The glib import is used by the prelude-driven builders above.
#[allow(dead_code)]
fn _unused(_: glib::Type) {}
