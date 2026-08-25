//! Everything that talks to the `git` binary.
//!
//! There is no libgit2 here on purpose. Shelling out is what makes this
//! application behave *exactly* like the user's git: their hooks run, their
//! config applies, their credential helper and ssh-agent are used, and worktrees,
//! submodules and LFS keep working. The cost is parsing, so every command below
//! asks for a machine-readable, NUL-delimited format.

pub mod actions;
pub mod blame;
pub mod create;
pub mod diff;
pub mod explain;
pub mod identity;
pub mod log;
pub mod patch;
pub mod rebase;
pub mod refs;
pub mod reflog;
pub mod submodule;
pub mod worktree;
pub mod runner;
pub mod status;

pub use runner::{Git, GitError};
