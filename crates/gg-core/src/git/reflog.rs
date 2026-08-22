//! The reflog: where a branch has been.
//!
//! This is what makes a bad reset or rebase recoverable, so it is worth having
//! in the window rather than leaving people to remember `git reflog` at the
//! moment they are least calm.

use crate::git::{Git, GitError};
use crate::model::Oid;

#[derive(Clone, Debug)]
pub struct ReflogEntry {
    pub oid: Oid,
    /// `HEAD@{3}` or `main@{1}`.
    pub selector: String,
    /// `commit`, `reset`, `rebase (finish)`, and so on.
    pub action: String,
    /// The rest of the reflog message.
    pub message: String,
    pub time: i64,
}

/// Read the reflog of `reference`, newest first. `HEAD` is the usual choice.
pub fn read(git: &Git, reference: &str, limit: usize) -> Result<Vec<ReflogEntry>, GitError> {
    let text = git.text(&[
        "reflog",
        "show",
        &format!("--max-count={limit}"),
        "--format=%H%x00%gd%x00%gs%x00%ct",
        reference,
    ])?;
    Ok(text.lines().filter_map(parse_line).collect())
}

fn parse_line(line: &str) -> Option<ReflogEntry> {
    let mut f = line.split('\u{0}');
    let oid = Oid::parse(f.next()?)?;
    let selector = f.next().unwrap_or("").to_string();
    let subject = f.next().unwrap_or("");
    let time = f.next().and_then(|t| t.parse().ok()).unwrap_or(0);

    // `%gs` reads `checkout: moving from a to b`; the part before the colon is
    // the operation, and it is what the user is scanning for.
    let (action, message) = match subject.split_once(": ") {
        Some((action, rest)) => (action.trim().to_string(), rest.trim().to_string()),
        None => (subject.trim().to_string(), String::new()),
    };
    Some(ReflogEntry { oid, selector, action, message, time })
}


/// Whether this repository has a reflog at all. A fresh clone of a bare
/// repository does not.
pub fn is_available(git: &Git) -> bool {
    git.text(&["reflog", "show", "--max-count=1", "HEAD"]).is_ok()
}
