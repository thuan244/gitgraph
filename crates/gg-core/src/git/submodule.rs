//! Submodules.

use crate::git::{Git, GitError};
use crate::model::Oid;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SubmoduleState {
    /// Not checked out yet; needs `git submodule update --init`.
    NotInitialised,
    /// Checked out at the commit the superproject records.
    UpToDate,
    /// Checked out at a different commit than the superproject records.
    Modified,
    /// Has merge conflicts.
    Conflicted,
}

#[derive(Clone, Debug)]
pub struct Submodule {
    pub path: String,
    pub oid: Oid,
    pub state: SubmoduleState,
    /// The tag or branch description git appends, when there is one.
    pub describe: Option<String>,
}

/// List the submodules of this repository.
///
/// `--recursive` is deliberately not used: nested submodules belong to the
/// submodule's own window, not this one.
pub fn list(git: &Git) -> Result<Vec<Submodule>, GitError> {
    let text = git.text(&["submodule", "status"])?;
    Ok(text.lines().filter_map(parse_line).collect())
}

/// `git submodule status` prefixes each line with a state character:
/// a space for up to date, `-` for uninitialised, `+` for a different commit,
/// `U` for conflicts.
fn parse_line(line: &str) -> Option<Submodule> {
    if line.trim().is_empty() {
        return None;
    }
    let (marker, rest) = line.split_at(1);
    let state = match marker {
        "-" => SubmoduleState::NotInitialised,
        "+" => SubmoduleState::Modified,
        "U" => SubmoduleState::Conflicted,
        _ => SubmoduleState::UpToDate,
    };
    let mut parts = rest.trim().splitn(3, ' ');
    let oid = Oid::parse(parts.next()?)?;
    let path = parts.next()?.to_string();
    let describe = parts.next().map(|d| d.trim_matches(['(', ')']).to_string());
    Some(Submodule { path, oid, state, describe })
}

pub fn has_any(git: &Git) -> bool {
    git.path().join(".gitmodules").exists()
}
