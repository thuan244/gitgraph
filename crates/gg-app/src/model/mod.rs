//! GObject wrappers over the loaded history.
//!
//! The list model creates one small object per row *on demand*. A store holding
//! an object per commit would undo the point of the columnar arenas underneath:
//! GTK only ever asks for the rows it is about to draw.

mod file_object;
mod history_model;
mod row_object;
mod text_row;

pub use file_object::FileObject;
pub use history_model::HistoryModel;
pub use row_object::RowObject;
pub use text_row::TextRow;
