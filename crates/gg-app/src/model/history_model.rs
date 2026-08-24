use std::cell::RefCell;
use std::sync::Arc;

use gg_core::History;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use super::RowObject;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct HistoryModel {
        pub history: RefCell<Option<Arc<History>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HistoryModel {
        const NAME: &'static str = "NwggHistoryModel";
        type Type = super::HistoryModel;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for HistoryModel {}

    impl ListModelImpl for HistoryModel {
        fn item_type(&self) -> glib::Type {
            RowObject::static_type()
        }

        fn n_items(&self) -> u32 {
            self.history.borrow().as_ref().map_or(0, |h| h.row_count() as u32)
        }

        /// Built here rather than kept in a store: on a large repository that
        /// would mean half a million live objects for the few dozen on screen.
        fn item(&self, position: u32) -> Option<glib::Object> {
            let history = self.history.borrow().clone()?;
            if position as usize >= history.row_count() {
                return None;
            }
            #[cfg(feature = "memprobe")]
            crate::memprobe::ITEMS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(RowObject::new(history, position).upcast())
        }
    }
}

glib::wrapper! {
    /// Presents a loaded [`History`] as a `GListModel` of rows.
    pub struct HistoryModel(ObjectSubclass<imp::HistoryModel>) @implements gio::ListModel;
}

impl Default for HistoryModel {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl HistoryModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Swap in a freshly loaded history and tell GTK everything changed.
    pub fn set_history(&self, history: Arc<History>) {
        let old = self.n_items();
        let new = history.row_count() as u32;
        self.imp().history.replace(Some(history));
        self.items_changed(0, old, new);
    }

    pub fn history(&self) -> Option<Arc<History>> {
        self.imp().history.borrow().clone()
    }
}
