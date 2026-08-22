//! Branch, tag and stash labels drawn on the graph.
//!
//! These are real widgets rather than something painted into the graph column,
//! so each one can carry its own gesture: right-clicking *a branch* has to mean
//! something different from right-clicking the commit it sits on.

use std::rc::Rc;

use gg_core::model::{GitRef, RefKind};
use gtk::prelude::*;
use gtk::gdk;

/// Called when a chip is right-clicked: which ref, and where to point the menu.
pub type OnMenu = Rc<dyn Fn(String, &gtk::Widget, f64, f64)>;

/// A chip for one ref. The checked-out branch gets an extra class so it is
/// obvious without reading it.
pub fn build(git_ref: &GitRef, on_menu: Option<OnMenu>) -> gtk::Widget {
    let chip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    chip.add_css_class("ref-chip");
    chip.set_valign(gtk::Align::Center);

    let icon_name = match git_ref.kind {
        RefKind::LocalBranch => "media-playlist-consecutive-symbolic",
        RefKind::RemoteBranch => "network-server-symbolic",
        RefKind::Tag => "bookmark-new-symbolic",
        RefKind::Stash => "view-paged-symbolic",
    };
    chip.add_css_class(match git_ref.kind {
        RefKind::LocalBranch => "ref-local",
        RefKind::RemoteBranch => "ref-remote",
        RefKind::Tag => "ref-tag",
        RefKind::Stash => "ref-stash",
    });
    if git_ref.is_head {
        chip.add_css_class("ref-head");
    }

    let icon = gtk::Image::from_icon_name(icon_name);
    icon.add_css_class("ref-chip-icon");
    chip.append(&icon);

    let label = gtk::Label::new(Some(&git_ref.short_name));
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_max_width_chars(28);
    chip.append(&label);

    // Ahead/behind is the one piece of tracking state worth showing inline; the
    // rest belongs in a tooltip.
    let t = &git_ref.tracking;
    if t.ahead > 0 || t.behind > 0 {
        let mut text = String::new();
        if t.ahead > 0 {
            text.push_str(&format!("\u{2191}{}", t.ahead));
        }
        if t.behind > 0 {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&format!("\u{2193}{}", t.behind));
        }
        let counter = gtk::Label::new(Some(&text));
        counter.add_css_class("ref-chip-count");
        chip.append(&counter);
    }

    chip.set_tooltip_text(Some(&tooltip(git_ref)));

    if let Some(on_menu) = on_menu {
        let gesture = gtk::GestureClick::new();
        gesture.set_button(gdk::BUTTON_SECONDARY);
        let full_name = git_ref.full_name.clone();
        gesture.connect_pressed(move |gesture, _, x, y| {
            // Claim the event so it does not also open the row's menu: a
            // right-click on a branch label means the branch, not the commit.
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(widget) = gesture.widget() {
                on_menu(full_name.clone(), &widget, x, y);
            }
        });
        chip.add_controller(gesture);
    }

    chip.upcast()
}

fn tooltip(git_ref: &GitRef) -> String {
    let mut s = git_ref.full_name.clone();
    if let Some(up) = &git_ref.tracking.upstream {
        s.push_str(&format!("\ntracking {up}"));
        if git_ref.tracking.gone {
            s.push_str(" (gone)");
        }
    }
    if git_ref.annotated {
        s.push_str("\nannotated tag");
    }
    s
}
