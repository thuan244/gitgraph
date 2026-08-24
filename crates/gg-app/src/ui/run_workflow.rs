//! Asking GitHub to run a workflow.
//!
//! The only outward-facing write in the program: pressing the button here
//! starts a deploy. So nothing is guessed. The workflow is chosen by name, the
//! ref is shown and editable, and every input the workflow file declares gets
//! its own field, labelled with the description the file gives it. A workflow
//! whose inputs cannot be read is refused rather than dispatched with fields
//! quietly missing.

use std::cell::RefCell;
use std::rc::Rc;

use gg_core::ci::{Dispatch, Workflow};
use adw::prelude::*;
use gtk::pango;

/// Called with the workflow id when the choice changes, so its file can be
/// fetched; and with everything needed to run when the user commits.
pub type OnPick = Rc<dyn Fn(u64)>;
pub type OnRun = Rc<dyn Fn(u64, String, Vec<(String, String)>)>;

/// How a field collects its value.
enum Field {
    Text(gtk::Entry),
    Choice(gtk::DropDown, Vec<String>),
    Switch(gtk::Switch),
}

pub struct RunWorkflow {
    dialog: adw::AlertDialog,
    workflows: Vec<Workflow>,
    picker: gtk::DropDown,
    git_ref: gtk::Entry,
    /// Where the inputs of the chosen workflow are drawn.
    inputs_box: gtk::Box,
    note: gtk::Label,
    fields: RefCell<Vec<(String, Field)>>,
    /// Cleared until the workflow file has been read: running before then would
    /// send whatever happens to be on screen.
    ready: RefCell<bool>,
    /// The commit selected in the graph, offered as a one-click fill because
    /// redeploying an existing build means naming its commit.
    selected_commit: Option<String>,
    /// The tip of what the dispatch runs against — `origin/main` and its sha —
    /// filled in as the suggestion, since redeploying the newest build is what
    /// this is nearly always for.
    suggested: Option<(String, String)>,
}

impl RunWorkflow {
    pub fn show(
        parent: &impl IsA<gtk::Widget>,
        workflows: Vec<Workflow>,
        default_ref: &str,
        selected_commit: Option<String>,
        suggested: Option<(String, String)>,
        on_pick: OnPick,
        on_run: OnRun,
    ) -> Rc<Self> {
        let names: Vec<&str> = workflows.iter().map(|w| w.name.as_str()).collect();
        let picker = gtk::DropDown::from_strings(&names);
        picker.set_hexpand(true);
        // Start on the one used last. Most repositories have several workflows
        // and only one anybody ever runs by hand; landing on a workflow that
        // cannot be dispatched is a poor greeting.
        if let Some(last) = crate::config::get("last-workflow")
            && let Some(i) = workflows.iter().position(|w| w.name == last)
        {
            picker.set_selected(i as u32);
        }

        let git_ref = gtk::Entry::builder()
            .text(default_ref)
            .hexpand(true)
            .tooltip_text("The branch or tag holding the workflow file")
            .build();

        let inputs_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let note = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .visible(false)
            .build();
        note.add_css_class("dim-label");
        note.add_css_class("caption");

        let form = gtk::Grid::builder().row_spacing(8).column_spacing(12).build();
        form.attach(&dim_label("Workflow"), 0, 0, 1, 1);
        form.attach(&picker, 1, 0, 1, 1);
        form.attach(&dim_label("Ref"), 0, 1, 1, 1);
        form.attach(&git_ref, 1, 1, 1, 1);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.set_width_request(460);
        body.append(&form);
        body.append(&note);
        body.append(&inputs_box);

        let dialog = adw::AlertDialog::new(Some("Run a Workflow"), None);
        dialog.set_extra_child(Some(&body));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("run", "Run Workflow");
        // Suggested, not destructive: this starts work rather than throwing
        // anything away. It is still the one button here that reaches outside
        // the machine, which is why the dialog spells out what it will do.
        dialog.set_response_appearance("run", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("run"));
        dialog.set_close_response("cancel");

        let this = Rc::new(RunWorkflow {
            dialog: dialog.clone(),
            workflows,
            picker: picker.clone(),
            git_ref,
            inputs_box,
            note,
            fields: RefCell::new(Vec::new()),
            ready: RefCell::new(false),
            selected_commit,
            suggested,
        });

        {
            let this = Rc::clone(&this);
            let on_pick = Rc::clone(&on_pick);
            picker.connect_selected_notify(move |_| this.picked(&on_pick));
        }

        {
            let this = Rc::clone(&this);
            dialog.connect_response(None, move |_, response| {
                if response != "run" {
                    return;
                }
                let Some(workflow) = this.chosen() else { return };
                crate::config::set("last-workflow", &workflow.name);
                on_run(workflow.id, this.git_ref.text().to_string(), this.values());
            });
        }

        this.waiting();
        this.picked(&on_pick);
        dialog.present(Some(parent));
        this
    }

    fn chosen(&self) -> Option<&Workflow> {
        self.workflows.get(self.picker.selected() as usize)
    }

    fn picked(self: &Rc<Self>, on_pick: &OnPick) {
        self.waiting();
        if let Some(workflow) = self.chosen() {
            on_pick(workflow.id);
        }
    }

    fn waiting(&self) {
        *self.ready.borrow_mut() = false;
        self.clear_fields();
        self.dialog.set_response_enabled("run", false);
        self.note.set_visible(true);
        self.note.set_text("Reading the workflow file\u{2026}");
    }

    fn clear_fields(&self) {
        self.fields.borrow_mut().clear();
        while let Some(child) = self.inputs_box.first_child() {
            self.inputs_box.remove(&child);
        }
    }

    /// Draw the chosen workflow's inputs, once its file has been read.
    pub fn set_dispatch(&self, dispatch: Dispatch) {
        self.clear_fields();

        let inputs = match dispatch {
            Dispatch::Unsupported => {
                self.note.set_visible(true);
                self.note.set_text(
                    "This workflow has no workflow_dispatch trigger, so GitHub will not run \
                     it on request. Add one to its file to run it from here.",
                );
                self.dialog.set_response_enabled("run", false);
                return;
            }
            Dispatch::Unreadable => {
                self.note.set_visible(true);
                self.note.set_text(
                    "This workflow declares inputs in a form this window cannot read, so it \
                     will not be run from here rather than run with fields missing. Use the \
                     Run workflow button on github.com instead.",
                );
                self.dialog.set_response_enabled("run", false);
                return;
            }
            Dispatch::Inputs(inputs) => inputs,
        };

        *self.ready.borrow_mut() = true;
        self.dialog.set_response_enabled("run", true);

        if inputs.is_empty() {
            self.note.set_visible(true);
            self.note.set_text("This workflow takes no inputs.");
            return;
        }
        self.note.set_visible(false);

        for input in inputs {
            let caption = if input.description.is_empty() {
                input.name.clone()
            } else {
                input.description.clone()
            };
            let label = gtk::Label::builder()
                .label(&caption)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .build();
            label.add_css_class("caption");
            label.add_css_class("dim-label");

            let name_label = gtk::Label::builder().label(&input.name).xalign(0.0).build();
            name_label.add_css_class("heading");
            if input.required {
                name_label.set_label(&format!("{} \u{2022} required", input.name));
            }

            let row = gtk::Box::new(gtk::Orientation::Vertical, 2);
            row.append(&name_label);
            row.append(&label);
            if let Some((name, sha)) = &self.suggested
                && !input.boolean
                && input.options.is_empty()
                && input.default.is_empty()
                && wants_a_commit(&input.name)
            {
                let short: String = sha.chars().take(7).collect();
                let hint = gtk::Label::builder()
                    .label(format!("suggested: {name} is at {short}"))
                    .xalign(0.0)
                    .build();
                hint.add_css_class("caption");
                hint.add_css_class("dim-label");
                row.append(&hint);
            }

            let field = if input.boolean {
                let toggle = gtk::Switch::builder()
                    .active(input.default == "true")
                    .halign(gtk::Align::Start)
                    .build();
                row.append(&toggle);
                Field::Switch(toggle)
            } else if !input.options.is_empty() {
                let options: Vec<&str> = input.options.iter().map(String::as_str).collect();
                let drop = gtk::DropDown::from_strings(&options);
                if let Some(i) = input.options.iter().position(|o| *o == input.default) {
                    drop.set_selected(i as u32);
                }
                row.append(&drop);
                Field::Choice(drop, input.options.clone())
            } else {
                // Only a field that is asking for a commit gets the suggestion,
                // and only when the workflow itself has no default for it. The
                // guess is visible and editable; an input named for anything
                // else is left alone.
                let text = match (&self.suggested, input.default.is_empty()) {
                    (Some((_, sha)), true) if wants_a_commit(&input.name) => sha.clone(),
                    _ => input.default.clone(),
                };
                let entry = gtk::Entry::builder().text(&text).hexpand(true).build();
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                line.append(&entry);
                // Redeploying an existing build means naming the commit it was
                // built from, and that commit is usually the one on screen.
                if let Some(commit) = &self.selected_commit {
                    let short: String = commit.chars().take(7).collect();
                    let fill = gtk::Button::builder()
                        .label(format!("Use {short}"))
                        .tooltip_text("Fill in the commit selected in the graph")
                        .valign(gtk::Align::Center)
                        .build();
                    fill.add_css_class("flat");
                    let entry = entry.clone();
                    let commit = commit.clone();
                    fill.connect_clicked(move |_| entry.set_text(&commit));
                    line.append(&fill);
                }
                row.append(&line);
                Field::Text(entry)
            };

            self.inputs_box.append(&row);
            self.fields.borrow_mut().push((input.name.clone(), field));
        }
    }

    /// Only inputs the user actually filled in are sent. An empty text field
    /// means "leave it to the workflow's own default", which for this deploy
    /// is the difference between rebuilding and redeploying.
    fn values(&self) -> Vec<(String, String)> {
        self.fields
            .borrow()
            .iter()
            .filter_map(|(name, field)| {
                let value = match field {
                    Field::Text(entry) => {
                        let text = entry.text().to_string();
                        if text.is_empty() {
                            return None;
                        }
                        text
                    }
                    Field::Choice(drop, options) => {
                        options.get(drop.selected() as usize)?.clone()
                    }
                    Field::Switch(toggle) => toggle.is_active().to_string(),
                };
                Some((name.clone(), value))
            })
            .collect()
    }

    pub fn close(&self) {
        self.dialog.close();
    }
}

/// Whether an input is asking to be given a commit.
///
/// A guess, made only to prefill an editable box. It is deliberately narrow:
/// filling an `environment` field with a sha would be worse than filling
/// nothing.
fn wants_a_commit(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["tag", "sha", "commit", "ref", "version", "revision"].iter().any(|n| name.contains(n))
}



fn dim_label(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(1.0).build();
    label.add_css_class("dim-label");
    label
}

#[cfg(test)]
mod tests {
    use super::wants_a_commit;

    #[test]
    fn recognises_a_field_asking_for_a_commit() {
        for name in ["image_tag", "sha", "commit_sha", "target_ref", "version", "REVISION"] {
            assert!(wants_a_commit(name), "{name} asks for a commit");
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for name in ["environment", "dry_run", "reason", "count", "notify"] {
            assert!(!wants_a_commit(name), "{name} does not ask for a commit");
        }
    }
}
