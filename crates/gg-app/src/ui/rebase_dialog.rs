//! Planning a rewrite of recent history.
//!
//! A list built from scratch on every change rather than a virtualised model:
//! a rebase plan is tens of rows at most, and rebuilding keeps the widget state
//! and the plan from drifting apart — which on an operation that rewrites
//! history is worth more than the redraw it costs.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gg_core::git::rebase::{Plan, Step};
use gtk::glib;

use crate::ui::dialogs;

/// A redraw of the whole list, shared with the row callbacks that trigger it.
type Rebuild = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Show the planner. `on_run` gets the finished plan.
pub fn show(
    parent: &(impl IsA<gtk::Widget> + Clone + 'static),
    onto_label: String,
    plan: Plan,
    on_run: impl Fn(Plan) + 'static,
) {
    let plan = Rc::new(RefCell::new(plan));
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();
    scroller.set_margin_start(12);
    scroller.set_margin_end(12);
    scroller.set_margin_top(12);

    let hint = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .label(
            "Oldest first, in the order they will be replayed. Squash and fixup fold a \
             commit into the one above it.",
        )
        .build();
    hint.add_css_class("dim-label");
    hint.add_css_class("caption");

    let problem = gtk::Label::builder().xalign(0.0).wrap(true).visible(false).build();
    problem.add_css_class("error");
    problem.add_css_class("caption");

    let cancel = gtk::Button::with_label("Cancel");
    let run = gtk::Button::with_label("Rewrite");
    run.add_css_class("destructive-action");

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&cancel);
    buttons.append(&run);

    let footer = gtk::Box::new(gtk::Orientation::Vertical, 6);
    footer.set_margin_start(12);
    footer.set_margin_end(12);
    footer.set_margin_top(10);
    footer.set_margin_bottom(12);
    footer.append(&hint);
    footer.append(&problem);
    footer.append(&buttons);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&scroller);
    body.append(&footer);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&body));

    let dialog = adw::Dialog::builder()
        .title(format!("Rewrite onto {onto_label}"))
        .content_width(760)
        .content_height(560)
        .child(&toolbar)
        .build();

    // Rebuilding needs to happen from inside the row callbacks, which are
    // created by the rebuild itself, so it goes through a shared slot.
    let rebuild: Rebuild = Rc::new(RefCell::new(None));
    {
        let list = list.clone();
        let plan = Rc::clone(&plan);
        let problem = problem.clone();
        let run = run.clone();
        let rebuild_slot = Rc::clone(&rebuild);
        let parent = parent.clone();
        let build: Rc<dyn Fn()> = Rc::new(move || {
            while let Some(child) = list.first_child() {
                list.remove(&child);
            }
            let count = plan.borrow().entries.len();
            for index in 0..count {
                let row = build_row(index, count, &plan, &rebuild_slot, &parent);
                list.append(&row);
            }
            match plan.borrow().problem() {
                Some(text) => {
                    problem.set_text(&text);
                    problem.set_visible(true);
                    run.set_sensitive(false);
                }
                None => {
                    problem.set_visible(false);
                    run.set_sensitive(!plan.borrow().is_noop());
                }
            }
        });
        rebuild.replace(Some(Rc::clone(&build)));
        build();
    }

    {
        let dialog = dialog.clone();
        cancel.connect_clicked(move |_| {
            dialog.close();
        });
    }
    {
        let dialog = dialog.clone();
        let plan = Rc::clone(&plan);
        run.connect_clicked(move |_| {
            let plan = plan.borrow().clone();
            dialog.close();
            on_run(plan);
        });
    }

    dialog.present(Some(parent));
}

fn build_row(
    index: usize,
    count: usize,
    plan: &Rc<RefCell<Plan>>,
    rebuild: &Rebuild,
    parent: &(impl IsA<gtk::Widget> + Clone + 'static),
) -> gtk::Widget {
    let entry = plan.borrow().entries[index].clone();

    let steps: Vec<&str> = Step::ALL.iter().map(|s| s.label()).collect();
    let chooser = gtk::DropDown::from_strings(&steps);
    chooser.set_selected(Step::ALL.iter().position(|s| *s == entry.step).unwrap_or(0) as u32);
    chooser.set_valign(gtk::Align::Center);
    chooser.set_width_request(190);

    let oid = gtk::Label::new(Some(&entry.oid.short(8)));
    oid.add_css_class("monospace");
    oid.add_css_class("dim-label");

    let subject = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .label(entry.new_message.clone().unwrap_or_else(|| entry.subject.clone()))
        .build();
    if entry.step == Step::Drop {
        subject.add_css_class("dim-label");
    }
    if entry.new_message.is_some() {
        subject.add_css_class("accent");
    }

    let up = gtk::Button::from_icon_name("go-up-symbolic");
    up.add_css_class("flat");
    up.set_sensitive(index > 0);
    let down = gtk::Button::from_icon_name("go-down-symbolic");
    down.add_css_class("flat");
    down.set_sensitive(index + 1 < count);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_margin_start(8);
    row.set_margin_end(8);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    row.append(&chooser);
    row.append(&oid);
    row.append(&subject);
    row.append(&up);
    row.append(&down);

    let refresh = {
        let rebuild = Rc::clone(rebuild);
        move || {
            let callback = rebuild.borrow().clone();
            if let Some(callback) = callback {
                callback();
            }
        }
    };

    {
        let plan = Rc::clone(plan);
        let refresh = refresh.clone();
        let parent = parent.clone();
        chooser.connect_selected_notify(move |chooser| {
            let step = Step::ALL[chooser.selected() as usize];
            let previous = plan.borrow().entries[index].step;
            if step == previous {
                return;
            }
            plan.borrow_mut().entries[index].step = step;
            if step != Step::Reword {
                plan.borrow_mut().entries[index].new_message = None;
                refresh();
                return;
            }
            // Rewording needs the new text now, because the rebase itself must
            // not stop to ask for it.
            let current = plan.borrow().entries[index].subject.clone();
            let plan_for_prompt = Rc::clone(&plan);
            let refresh_after = refresh.clone();
            dialogs::ask_text(
                &parent,
                "New Message",
                Some("Replaces the subject of this commit."),
                "commit message",
                &current,
                "Set",
                move |message| {
                    plan_for_prompt.borrow_mut().entries[index].new_message = Some(message);
                    refresh_after();
                },
            );
            // Redraw now so the row shows "Reword" even before the text arrives.
            refresh();
        });
    }
    {
        let plan = Rc::clone(plan);
        let refresh = refresh.clone();
        up.connect_clicked(move |_| {
            plan.borrow_mut().move_up(index);
            refresh();
        });
    }
    {
        let plan = Rc::clone(plan);
        let refresh = refresh.clone();
        down.connect_clicked(move |_| {
            plan.borrow_mut().move_down(index);
            refresh();
        });
    }

    row.upcast()
}

// Keeps glib in scope for the builders above.
#[allow(dead_code)]
fn _unused(_: glib::Type) {}
