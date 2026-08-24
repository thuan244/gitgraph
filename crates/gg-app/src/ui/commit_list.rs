//! The commit table: the graph and everything beside it.

use std::rc::Rc;

use gg_core::History;
use gg_core::history::RowKind;
use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::model::{HistoryModel, RowObject};
use crate::ui::{GraphCell, build_ref_chip, ref_chip};

/// Right-click on a row: which row, and where to point the menu.
pub type OnRowMenu = Rc<dyn Fn(usize, &gtk::Widget, f64, f64)>;

pub struct CommitList {
    pub view: gtk::ColumnView,
    pub model: HistoryModel,
    pub selection: gtk::SingleSelection,
}

pub fn build(on_row_menu: OnRowMenu, on_ref_menu: ref_chip::OnMenu) -> CommitList {
    let model = HistoryModel::new();
    let selection = gtk::SingleSelection::new(Some(model.clone()));
    selection.set_autoselect(false);
    selection.set_can_unselect(true);

    let view = gtk::ColumnView::new(Some(selection.clone()));
    view.add_css_class("commit-list");
    view.set_show_row_separators(false);
    view.set_show_column_separators(false);
    view.set_reorderable(false);

    view.append_column(&graph_column(&on_row_menu));
    view.append_column(&description_column(&on_row_menu, &on_ref_menu));
    view.append_column(&text_column("Date", 160, date_text, &on_row_menu));
    view.append_column(&text_column("Author", 170, author_text, &on_row_menu));
    view.append_column(&hash_column(&on_row_menu));

    CommitList { view, model, selection }
}

/// Give a cell its own secondary-click handler.
///
/// The gesture goes on each cell rather than on the column view because GTK4
/// gives no way to map a coordinate back to a row; a `GtkListItem` always knows
/// its own position.
///
/// The list item is held *weakly* on purpose. The item owns the child, the child
/// owns this controller, and the controller owns this closure; a strong handle
/// here closes that loop and nothing in it is ever freed. Every refresh replaces
/// the rows on screen, so a strong handle leaked a fresh set of cells each time
/// — about 7 MB per refresh on a repository with seven thousand commits.
fn attach_row_menu(child: &impl IsA<gtk::Widget>, item: &gtk::ListItem, on_menu: &OnRowMenu) {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(gdk::BUTTON_SECONDARY);
    let item = item.downgrade();
    let on_menu = Rc::clone(on_menu);
    gesture.connect_pressed(move |gesture, _, x, y| {
        // Gone means the row was recycled out from under the click.
        let Some(item) = item.upgrade() else { return };
        let position = item.position();
        if position == gtk::INVALID_LIST_POSITION {
            return;
        }
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if let Some(widget) = gesture.widget() {
            on_menu(position as usize, &widget, x, y);
        }
    });
    child.as_ref().add_controller(gesture);
}

fn graph_column(on_menu: &OnRowMenu) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let on_menu = Rc::clone(on_menu);
    factory.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let cell = GraphCell::new();
        // The cell must span the row exactly, or every line is drawn as a stub
        // and the graph reads as dashes instead of continuous branches.
        cell.set_vexpand(true);
        cell.set_valign(gtk::Align::Fill);
        cell.set_halign(gtk::Align::Fill);
        attach_row_menu(&cell, item, &on_menu);
        item.set_child(Some(&cell));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let cell = item.child().and_downcast::<GraphCell>().unwrap();
        cell.set_row(item.item().and_downcast::<RowObject>());
    });
    factory.connect_unbind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        if let Some(cell) = item.child().and_downcast::<GraphCell>() {
            cell.set_row(None);
        }
    });

    let column = gtk::ColumnViewColumn::new(Some("Graph"), Some(factory));
    column.set_resizable(true);
    column.set_fixed_width(160);
    column
}

/// Ref chips followed by the subject, the way Git Graph shows it.
fn description_column(
    on_menu: &OnRowMenu,
    on_ref_menu: &ref_chip::OnMenu,
) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let on_menu = Rc::clone(on_menu);
    factory.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_margin_start(2);
        attach_row_menu(&row, item, &on_menu);
        item.set_child(Some(&row));
    });

    let on_ref_menu = Rc::clone(on_ref_menu);
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let container = item.child().and_downcast::<gtk::Box>().unwrap();
        while let Some(child) = container.first_child() {
            container.remove(&child);
        }
        let Some(row_obj) = item.item().and_downcast::<RowObject>() else { return };
        let history = row_obj.history();
        let index = row_obj.row();

        for git_ref in history.labels_of(index) {
            container.append(&build_ref_chip(git_ref, Some(Rc::clone(&on_ref_menu))));
        }

        let label = gtk::Label::new(Some(&subject_text(&history, index)));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_hexpand(true);
        match history.meta[index].kind {
            RowKind::Uncommitted => label.add_css_class("row-uncommitted"),
            RowKind::Stash(_) => label.add_css_class("row-stash"),
            RowKind::Commit => {}
        }
        container.append(&label);
    });

    let column = gtk::ColumnViewColumn::new(Some("Description"), Some(factory));
    column.set_expand(true);
    column.set_resizable(true);
    column
}

fn text_column(
    title: &str,
    width: i32,
    text: fn(&History, usize) -> String,
    on_menu: &OnRowMenu,
) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let on_menu = Rc::clone(on_menu);
    factory.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.add_css_class("dim-label");
        attach_row_menu(&label, item, &on_menu);
        item.set_child(Some(&label));
    });
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        match item.item().and_downcast::<RowObject>() {
            Some(row) => {
                let history = row.history();
                label.set_text(&text(&history, row.row()));
            }
            None => label.set_text(""),
        }
    });

    let column = gtk::ColumnViewColumn::new(Some(title), Some(factory));
    column.set_resizable(true);
    column.set_fixed_width(width);
    column
}

fn hash_column(on_menu: &OnRowMenu) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let on_menu = Rc::clone(on_menu);
    factory.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.add_css_class("dim-label");
        label.add_css_class("monospace");
        attach_row_menu(&label, item, &on_menu);
        item.set_child(Some(&label));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        match item.item().and_downcast::<RowObject>() {
            Some(row) => {
                let history = row.history();
                let index = row.row();
                let text = match history.meta[index].kind {
                    RowKind::Uncommitted => "*".repeat(7),
                    _ => history.store.oid(history.meta[index].id).short(7),
                };
                label.set_text(&text);
            }
            None => label.set_text(""),
        }
    });

    let column = gtk::ColumnViewColumn::new(Some("Commit"), Some(factory));
    column.set_resizable(true);
    column.set_fixed_width(90);
    column
}

fn subject_text(history: &History, row: usize) -> String {
    let meta = history.meta[row];
    match meta.kind {
        RowKind::Uncommitted => "Uncommitted changes".to_string(),
        RowKind::Stash(i) => history
            .stashes
            .get(i as usize)
            .map(|s| s.message.clone())
            .unwrap_or_else(|| "Stash".into()),
        RowKind::Commit => history.store.subject(meta.id).to_string(),
    }
}

fn author_text(history: &History, row: usize) -> String {
    let meta = history.meta[row];
    if meta.kind == RowKind::Uncommitted {
        return String::new();
    }
    history.store.author(meta.id).map(|p| p.name.to_string()).unwrap_or_default()
}

fn date_text(history: &History, row: usize) -> String {
    let meta = history.meta[row];
    if meta.kind == RowKind::Uncommitted {
        return String::new();
    }
    glib::DateTime::from_unix_local(history.store.author_time(meta.id))
        .and_then(|d| d.format("%Y-%m-%d %H:%M"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}
