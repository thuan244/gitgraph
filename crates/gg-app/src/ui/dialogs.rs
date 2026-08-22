//! Asking before, and reporting after.

use adw::prelude::*;
use gg_core::git::actions::Confirmation;
use gtk::glib;

/// Ask before something that can lose work. `on_confirm` runs only if the user
/// picks the destructive button.
pub fn confirm(
    parent: &impl IsA<gtk::Widget>,
    confirmation: &Confirmation,
    on_confirm: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(&confirmation.title), Some(&confirmation.body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("go", &confirmation.confirm_label);
    dialog.set_response_appearance(
        "go",
        if confirmation.destructive {
            adw::ResponseAppearance::Destructive
        } else {
            adw::ResponseAppearance::Suggested
        },
    );
    // Cancel is the default and the escape route, so a stray Return or Escape
    // never triggers the destructive path.
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| {
        if response == "go" {
            on_confirm();
        }
    });
    dialog.present(Some(parent));
}

/// Prompt for a single line of text, e.g. a branch or tag name.
pub fn ask_text(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    body: Option<&str>,
    placeholder: &str,
    initial: &str,
    confirm_label: &str,
    on_confirm: impl Fn(String) + 'static,
) {
    let entry = gtk::Entry::builder()
        .placeholder_text(placeholder)
        .text(initial)
        .activates_default(true)
        .build();
    entry.set_margin_top(6);

    let dialog = adw::AlertDialog::new(Some(title), body);
    dialog.set_extra_child(Some(&entry));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("go", confirm_label);
    dialog.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("go"));
    dialog.set_close_response("cancel");

    // An empty name would become a confusing git error, so the button waits for
    // something to be typed.
    let sync = {
        let dialog = dialog.clone();
        move |entry: &gtk::Entry| {
            dialog.set_response_enabled("go", !entry.text().trim().is_empty());
        }
    };
    sync(&entry);
    entry.connect_changed(sync);

    let entry_for_response = entry.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "go" {
            let value = entry_for_response.text().trim().to_string();
            if !value.is_empty() {
                on_confirm(value);
            }
        }
    });
    dialog.present(Some(parent));
    entry.grab_focus();
}

/// Ask for a commit message, and how much to put in the commit.
///
/// A multi-line entry rather than a single line, because a commit message has a
/// subject *and* a body, and a tool that only allows one line quietly teaches
/// people to write worse history.
#[allow(clippy::too_many_arguments)]
pub fn ask_commit(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    summary: &str,
    confirm_label: &str,
    can_amend: bool,
    on_confirm: impl Fn(String, bool, bool) + 'static,
) {
    let view = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(8)
        .right_margin(8)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .min_content_height(110)
        .max_content_height(260)
        .propagate_natural_height(true)
        .child(&view)
        .build();
    scroller.add_css_class("card");

    let stage_all = gtk::CheckButton::with_label("Stage everything first");
    stage_all.set_active(true);
    stage_all.set_tooltip_text(Some(
        "Runs git add -A, so files git has never seen are included too.",
    ));
    let amend = gtk::CheckButton::with_label("Replace the last commit (amend)");
    amend.set_visible(can_amend);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.append(&scroller);
    body.append(&stage_all);
    body.append(&amend);

    let dialog = adw::AlertDialog::new(Some(title), Some(summary));
    dialog.set_extra_child(Some(&body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("go", confirm_label);
    dialog.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    // A commit with an empty message is not something to allow by accident.
    let buffer = view.buffer();
    let sync = {
        let dialog = dialog.clone();
        move |buffer: &gtk::TextBuffer| {
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            dialog.set_response_enabled("go", !text.trim().is_empty());
        }
    };
    sync(&buffer);
    buffer.connect_changed(sync);

    dialog.connect_response(None, move |_, response| {
        if response != "go" {
            return;
        }
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string();
        let text = text.trim().to_string();
        if !text.is_empty() {
            on_confirm(text, stage_all.is_active(), amend.is_active());
        }
    });
    dialog.present(Some(parent));
    view.grab_focus();
}

/// What the push dialog came back with.
pub struct PushChoice {
    pub remote: String,
    pub remote_branch: String,
    pub set_upstream: bool,
    pub force_with_lease: bool,
    pub tags: bool,
}

/// Everything `git push` can be told, in one place.
#[allow(clippy::too_many_arguments)]
pub fn ask_push(
    parent: &impl IsA<gtk::Widget>,
    remotes: &[String],
    branch: &str,
    default_remote: &str,
    upstream: Option<&str>,
    on_confirm: impl Fn(PushChoice) + 'static,
) {
    let remote_list = gtk::StringList::new(&remotes.iter().map(String::as_str).collect::<Vec<_>>());
    let remote = gtk::DropDown::new(Some(remote_list), gtk::Expression::NONE);
    if let Some(index) = remotes.iter().position(|r| r == default_remote) {
        remote.set_selected(index as u32);
    }

    let remote_branch = gtk::Entry::builder()
        .text(upstream.and_then(|u| u.split_once('/')).map(|(_, b)| b).unwrap_or(branch))
        .build();

    let set_upstream = gtk::CheckButton::with_label("Track this branch from now on");
    set_upstream.set_active(upstream.is_none());
    let tags = gtk::CheckButton::with_label("Send tags that point at what is pushed");
    let force = gtk::CheckButton::with_label("Overwrite the remote branch (force with lease)");
    force.set_tooltip_text(Some(
        "Refused if somebody else has pushed since you last fetched, so it cannot \
         silently discard their work.",
    ));

    let form = gtk::Grid::builder().row_spacing(8).column_spacing(12).build();
    let label = |text: &str| {
        let l = gtk::Label::builder().label(text).xalign(1.0).build();
        l.add_css_class("dim-label");
        l
    };
    form.attach(&label("Remote"), 0, 0, 1, 1);
    form.attach(&remote, 1, 0, 1, 1);
    form.attach(&label("Local branch"), 0, 1, 1, 1);
    let branch_label = gtk::Label::builder().label(branch).xalign(0.0).build();
    branch_label.add_css_class("monospace");
    form.attach(&branch_label, 1, 1, 1, 1);
    form.attach(&label("Remote branch"), 0, 2, 1, 1);
    form.attach(&remote_branch, 1, 2, 1, 1);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.append(&form);
    body.append(&set_upstream);
    body.append(&tags);
    body.append(&force);

    let dialog = adw::AlertDialog::new(Some("Push"), None);
    dialog.set_extra_child(Some(&body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("go", "Push");
    dialog.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("go"));
    dialog.set_close_response("cancel");

    let remotes = remotes.to_vec();
    let branch = branch.to_string();
    dialog.connect_response(None, move |_, response| {
        if response != "go" {
            return;
        }
        let chosen = remotes
            .get(remote.selected() as usize)
            .cloned()
            .unwrap_or_else(|| "origin".to_string());
        let target = remote_branch.text().trim().to_string();
        on_confirm(PushChoice {
            remote: chosen,
            remote_branch: if target.is_empty() { branch.clone() } else { target },
            set_upstream: set_upstream.is_active(),
            force_with_lease: force.is_active(),
            tags: tags.is_active(),
        });
    });
    dialog.present(Some(parent));
}

pub struct PullChoice {
    pub remote: String,
    pub branch: String,
    pub rebase: bool,
    pub ff_only: bool,
}

/// The three ways to bring work down, chosen rather than assumed.
pub fn ask_pull(
    parent: &impl IsA<gtk::Widget>,
    remotes: &[String],
    branch: &str,
    default_remote: &str,
    upstream: Option<&str>,
    on_confirm: impl Fn(PullChoice) + 'static,
) {
    let remote_list = gtk::StringList::new(&remotes.iter().map(String::as_str).collect::<Vec<_>>());
    let remote = gtk::DropDown::new(Some(remote_list), gtk::Expression::NONE);
    if let Some(index) = remotes.iter().position(|r| r == default_remote) {
        remote.set_selected(index as u32);
    }
    let remote_branch = gtk::Entry::builder()
        .text(upstream.and_then(|u| u.split_once('/')).map(|(_, b)| b).unwrap_or(branch))
        .build();

    let merge = gtk::CheckButton::with_label("Merge (make a merge commit if the histories differ)");
    let rebase = gtk::CheckButton::with_label("Rebase (replay your commits on top)");
    rebase.set_group(Some(&merge));
    let ff_only = gtk::CheckButton::with_label("Fast-forward only (refuse if they have diverged)");
    ff_only.set_group(Some(&merge));
    merge.set_active(true);

    let form = gtk::Grid::builder().row_spacing(8).column_spacing(12).build();
    let label = |text: &str| {
        let l = gtk::Label::builder().label(text).xalign(1.0).build();
        l.add_css_class("dim-label");
        l
    };
    form.attach(&label("Remote"), 0, 0, 1, 1);
    form.attach(&remote, 1, 0, 1, 1);
    form.attach(&label("Remote branch"), 0, 1, 1, 1);
    form.attach(&remote_branch, 1, 1, 1, 1);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.append(&form);
    body.append(&merge);
    body.append(&rebase);
    body.append(&ff_only);

    let dialog = adw::AlertDialog::new(Some("Pull"), None);
    dialog.set_extra_child(Some(&body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("go", "Pull");
    dialog.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("go"));
    dialog.set_close_response("cancel");

    let remotes = remotes.to_vec();
    let branch = branch.to_string();
    dialog.connect_response(None, move |_, response| {
        if response != "go" {
            return;
        }
        let chosen = remotes
            .get(remote.selected() as usize)
            .cloned()
            .unwrap_or_else(|| "origin".to_string());
        let target = remote_branch.text().trim().to_string();
        on_confirm(PullChoice {
            remote: chosen,
            branch: if target.is_empty() { branch.clone() } else { target },
            rebase: rebase.is_active(),
            ff_only: ff_only.is_active(),
        });
    });
    dialog.present(Some(parent));
}

/// Ask for a password on git's behalf.
pub fn ask_password(
    parent: &impl IsA<gtk::Widget>,
    prompt: &str,
    on_answer: impl Fn(Option<String>) + 'static,
) {
    let entry = gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).build();
    entry.set_margin_top(6);

    let dialog = adw::AlertDialog::new(Some("Git needs a password"), Some(prompt));
    dialog.set_extra_child(Some(&entry));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("go", "Send");
    dialog.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("go"));
    dialog.set_close_response("cancel");

    let entry_for_response = entry.clone();
    dialog.connect_response(None, move |_, response| {
        // Cancelling has to answer too, or the git process waits for ever.
        let answer = (response == "go").then(|| entry_for_response.text().to_string());
        on_answer(answer);
    });
    dialog.present(Some(parent));
    entry.grab_focus();
}

/// Report a failure, showing git's own words and offering the command so the
/// user can rerun it in a terminal.
pub fn error(parent: &impl IsA<gtk::Widget>, title: &str, detail: &str, command: Option<&str>) {
    // git's own words go in the box below, always. Several of its refusals are
    // precise without saying what to do about them, so where there is a known
    // answer it goes above, in the place the eye lands first.
    let body = gg_core::git::explain::explain(detail);
    let dialog = adw::AlertDialog::new(Some(title), body);

    let text = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(8)
        .right_margin(8)
        .wrap_mode(gtk::WrapMode::WordChar)
        .build();
    text.buffer().set_text(detail.trim());

    let scroller = gtk::ScrolledWindow::builder()
        .min_content_height(120)
        .max_content_height(320)
        .propagate_natural_height(true)
        .child(&text)
        .build();
    scroller.add_css_class("card");

    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 8);
    box_.append(&scroller);
    dialog.set_extra_child(Some(&box_));

    if let Some(command) = command {
        dialog.add_response("copy", "Copy Command");
        let command = command.to_string();
        let parent_widget = parent.as_ref().clone();
        dialog.connect_response(Some("copy"), move |_, _| {
            parent_widget.clipboard().set_text(&command);
        });
    }
    dialog.add_response("close", "Close");
    dialog.set_default_response(Some("close"));
    dialog.set_close_response("close");
    dialog.present(Some(parent));
}

/// Report something that worked but printed output worth reading.
pub fn report(parent: &impl IsA<gtk::Widget>, title: &str, detail: &str) {
    if detail.trim().is_empty() {
        return;
    }
    let dialog = adw::AlertDialog::new(Some(title), Some(detail.trim()));
    dialog.add_response("close", "Close");
    dialog.set_close_response("close");
    dialog.present(Some(parent));
}

/// Put text on the clipboard and say so briefly.
pub fn copy(widget: &impl IsA<gtk::Widget>, text: &str) {
    widget.as_ref().clipboard().set_text(text);
}

// Keeps glib in scope for the builders above.
#[allow(dead_code)]
fn _unused(_: glib::Type) {}
