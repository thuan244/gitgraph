use std::cell::RefCell;

use gtk::glib;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TextRow {
        pub cells: RefCell<Vec<String>>,
        pub key: RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TextRow {
        const NAME: &'static str = "NwggTextRow";
        type Type = super::TextRow;
    }

    impl ObjectImpl for TextRow {}
}

glib::wrapper! {
    /// A row of plain strings plus an identifier.
    ///
    /// The blame, reflog and submodule views are all "a table of text where each
    /// row stands for something git can act on". One object serves all three
    /// rather than three near-identical ones.
    pub struct TextRow(ObjectSubclass<imp::TextRow>);
}

impl TextRow {
    pub fn new(key: impl Into<String>, cells: Vec<String>) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().key.replace(key.into());
        obj.imp().cells.replace(cells);
        obj
    }

    /// What the row stands for: an object id, a path, a reflog selector.
    pub fn key(&self) -> String {
        self.imp().key.borrow().clone()
    }

    pub fn cell(&self, index: usize) -> String {
        self.imp().cells.borrow().get(index).cloned().unwrap_or_default()
    }
}
