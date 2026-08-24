//! Git plumbing and commit-graph layout for nw-git-graph.
//!
//! Nothing in this crate knows about GTK, which keeps the interesting parts —
//! the graph layout and every output parser — testable with plain `cargo test`
//! and no display server.

pub mod ci;
pub mod git;
pub mod graph;
pub mod history;
pub mod model;
pub mod repo;
pub mod store;

pub use git::{Git, GitError};
pub use history::History;
pub use repo::Repo;
