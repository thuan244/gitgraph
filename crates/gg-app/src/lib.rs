//! The nw-git-graph window, exposed as a library so its logic can be tested.

pub mod askpass;
pub mod config;
pub mod landing;
#[cfg(feature = "memprobe")]
pub mod memprobe;
pub mod model;
pub mod palette;
pub mod theme;
pub mod ui;
pub mod window;
pub mod worker;
