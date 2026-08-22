use std::cell::{Cell, RefCell};
use std::sync::Arc;

use gg_core::History;
use gtk::glib;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RowObject {
        pub history: RefCell<Option<Arc<History>>>,
        pub row: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RowObject {
        const NAME: &'static str = "NwggRowObject";
        type Type = super::RowObject;
    }

    impl ObjectImpl for RowObject {}
}

glib::wrapper! {
    /// A single row: a borrow of the shared history plus an index into it.
    pub struct RowObject(ObjectSubclass<imp::RowObject>);
}

impl RowObject {
    pub fn new(history: Arc<History>, row: u32) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().history.replace(Some(history));
        obj.imp().row.set(row);
        obj
    }

    pub fn history(&self) -> Arc<History> {
        self.imp().history.borrow().clone().expect("row object always carries its history")
    }

    pub fn row(&self) -> usize {
        self.imp().row.get() as usize
    }
}
