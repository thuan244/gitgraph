use std::cell::{Cell, RefCell};

use gg_core::model::{ChangeKind, FileChange};
use gtk::glib;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct FileObject {
        pub path: RefCell<String>,
        pub old_path: RefCell<Option<String>>,
        pub kind: RefCell<Option<ChangeKind>>,
        pub insertions: RefCell<Option<u32>>,
        pub deletions: RefCell<Option<u32>>,
        pub staged: Cell<bool>,
        pub unstaged: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FileObject {
        const NAME: &'static str = "NwggFileObject";
        type Type = super::FileObject;
    }

    impl ObjectImpl for FileObject {}
}

glib::wrapper! {
    /// One changed file, for the details pane's list.
    pub struct FileObject(ObjectSubclass<imp::FileObject>);
}

impl FileObject {
    pub fn new(change: &FileChange) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        imp.path.replace(change.path.clone());
        imp.old_path.replace(change.old_path.clone());
        imp.kind.replace(Some(change.kind));
        imp.insertions.replace(change.insertions);
        imp.deletions.replace(change.deletions);
        imp.staged.set(change.staged);
        imp.unstaged.set(change.unstaged);
        obj
    }

    /// Whether the index holds a change for this path.
    pub fn staged(&self) -> bool {
        self.imp().staged.get()
    }

    /// Whether the file on disk differs from the index.
    pub fn unstaged(&self) -> bool {
        self.imp().unstaged.get()
    }

    pub fn path(&self) -> String {
        self.imp().path.borrow().clone()
    }

    pub fn old_path(&self) -> Option<String> {
        self.imp().old_path.borrow().clone()
    }

    pub fn kind(&self) -> ChangeKind {
        self.imp().kind.borrow().unwrap_or(ChangeKind::Unknown)
    }

    /// `+3 −1`, or `binary` when git gave no counts.
    pub fn stats(&self) -> String {
        match (*self.imp().insertions.borrow(), *self.imp().deletions.borrow()) {
            (Some(a), Some(d)) => format!("+{a} \u{2212}{d}"),
            _ => "binary".to_string(),
        }
    }

    /// Style class matching the change, so the badge is readable at a glance.
    pub fn badge_class(&self) -> &'static str {
        match self.kind() {
            ChangeKind::Added => "change-added",
            ChangeKind::Deleted => "change-deleted",
            ChangeKind::Renamed | ChangeKind::Copied => "change-renamed",
            ChangeKind::Unmerged => "change-conflict",
            _ => "change-modified",
        }
    }
}
