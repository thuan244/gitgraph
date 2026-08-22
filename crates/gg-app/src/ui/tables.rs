//! A table in a dialog.
//!
//! Blame, file history, the reflog and the submodule list are the same shape:
//! a column of text per field, one row per thing, and a couple of actions on the
//! selected row. Building that once keeps the four of them consistent and short.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::model::TextRow;

pub struct Column {
    pub title: &'static str,
    pub width: i32,
    pub monospace: bool,
    pub dim: bool,
    pub expand: bool,
}

impl Column {
    pub fn new(title: &'static str, width: i32) -> Column {
        Column { title, width, monospace: false, dim: false, expand: false }
    }

    pub fn monospace(mut self) -> Column {
        self.monospace = true;
        self
    }

    pub fn dim(mut self) -> Column {
        self.dim = true;
        self
    }

    pub fn expand(mut self) -> Column {
        self.expand = true;
        self
    }
}

pub struct Table {
    pub view: gtk::ColumnView,
    pub store: gio::ListStore,
    pub selection: gtk::SingleSelection,
}

impl Table {
    pub fn new(columns: Vec<Column>) -> Table {
        let store = gio::ListStore::new::<TextRow>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        selection.set_autoselect(false);
        let view = gtk::ColumnView::new(Some(selection.clone()));
        view.set_show_row_separators(false);
        view.add_css_class("data-table");

        for (index, column) in columns.into_iter().enumerate() {
            let factory = gtk::SignalListItemFactory::new();
            let monospace = column.monospace;
            let dim = column.dim;
            factory.connect_setup(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                let label = gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                if monospace {
                    label.add_css_class("monospace");
                }
                if dim {
                    label.add_css_class("dim-label");
                }
                item.set_child(Some(&label));
            });
            factory.connect_bind(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                let label = item.child().and_downcast::<gtk::Label>().unwrap();
                match item.item().and_downcast::<TextRow>() {
                    Some(row) => label.set_text(&row.cell(index)),
                    None => label.set_text(""),
                }
            });

            let view_column = gtk::ColumnViewColumn::new(Some(column.title), Some(factory));
            view_column.set_resizable(true);
            if column.expand {
                view_column.set_expand(true);
            } else {
                view_column.set_fixed_width(column.width);
            }
            view.append_column(&view_column);
        }

        Table { view, store, selection }
    }

    pub fn fill(&self, rows: Vec<TextRow>) {
        self.store.remove_all();
        for row in rows {
            self.store.append(&row);
        }
        if self.store.n_items() > 0 {
            self.selection.set_selected(0);
        }
    }

    /// The identifier of the selected row, if any.
    pub fn selected_key(&self) -> Option<String> {
        self.selection.selected_item().and_downcast::<TextRow>().map(|r| r.key())
    }
}

/// A dialog holding a table, a status line, and any number of action buttons.
pub struct TableDialog {
    pub dialog: adw::Dialog,
    pub table: Rc<Table>,
    status: gtk::Label,
    actions: gtk::Box,
}

impl TableDialog {
    pub fn new(title: &str, columns: Vec<Column>) -> Rc<TableDialog> {
        let table = Rc::new(Table::new(columns));
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .child(&table.view)
            .build();

        let status = gtk::Label::builder().xalign(0.0).hexpand(true).build();
        status.add_css_class("dim-label");
        status.add_css_class("caption");

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.set_halign(gtk::Align::End);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.set_margin_start(12);
        footer.set_margin_end(12);
        footer.set_margin_top(6);
        footer.set_margin_bottom(10);
        footer.append(&status);
        footer.append(&actions);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&scroller);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&footer);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&body));

        let dialog = adw::Dialog::builder()
            .title(title)
            .content_width(920)
            .content_height(560)
            .child(&toolbar)
            .build();

        Rc::new(TableDialog { dialog, table, status, actions })
    }

    pub fn set_status(&self, text: &str) {
        self.status.set_text(text);
    }

    /// Add a button that acts on the selected row's key.
    pub fn add_action(
        self: &Rc<Self>,
        label: &str,
        destructive: bool,
        on_click: impl Fn(String) + 'static,
    ) {
        let button = gtk::Button::with_label(label);
        if destructive {
            button.add_css_class("destructive-action");
        }
        let this = Rc::clone(self);
        button.connect_clicked(move |_| {
            if let Some(key) = this.table.selected_key() {
                on_click(key);
            }
        });
        self.actions.append(&button);
    }

    pub fn present(&self, parent: &impl IsA<gtk::Widget>) {
        self.dialog.present(Some(parent));
    }

    pub fn close(&self) {
        self.dialog.close();
    }
}

// Keeps glib in scope for the builders above.
#[allow(dead_code)]
fn _unused(_: glib::Type) {}
