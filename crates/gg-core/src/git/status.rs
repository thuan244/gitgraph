//! Working-tree state, from `git status --porcelain=v2 -z`.
//!
//! Porcelain v2 is the only status format git promises not to change. With `-z`
//! every entry is NUL-terminated, and a rename entry is followed by one extra
//! NUL-terminated field holding the original path.

use crate::git::runner::split_nul;
use crate::git::{Git, GitError};
use crate::model::Oid;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntryState {
    /// Tracked file with staged and/or unstaged modifications.
    Changed,
    /// Both sides touched it; needs resolution.
    Unmerged,
    Untracked,
    Ignored,
}

#[derive(Clone, Debug)]
pub struct StatusEntry {
    pub path: String,
    /// Original path, for renames and copies.
    pub old_path: Option<String>,
    pub state: EntryState,
    /// Status letter for the index side (`.` when unchanged).
    pub index: char,
    /// Status letter for the working-tree side (`.` when unchanged).
    pub worktree: char,
}

#[derive(Clone, Debug, Default)]
pub struct WorkingState {
    pub head_oid: Option<Oid>,
    /// Branch name, or `None` when detached.
    pub head_branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub entries: Vec<StatusEntry>,
}

impl WorkingState {
    /// Whether the "uncommitted changes" row should appear on the graph.
    ///
    /// Ignored files do not count; untracked ones do, matching what the user
    /// would see from `git status`.
    pub fn is_dirty(&self) -> bool {
        self.entries.iter().any(|e| e.state != EntryState::Ignored)
    }

    pub fn has_conflicts(&self) -> bool {
        self.entries.iter().any(|e| e.state == EntryState::Unmerged)
    }

    pub fn conflicted(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries.iter().filter(|e| e.state == EntryState::Unmerged)
    }
}

pub fn read(git: &Git) -> Result<WorkingState, GitError> {
    let out = git.output(&[
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
    ])?;
    Ok(parse(&out))
}

pub fn parse(data: &[u8]) -> WorkingState {
    let mut state = WorkingState::default();
    // A rename entry consumes the following field as its original path, so the
    // fields are walked with an explicit cursor rather than a plain `for`.
    let fields: Vec<&[u8]> = split_nul(data).collect();
    let mut i = 0;
    while i < fields.len() {
        let raw = fields[i];
        i += 1;
        let line = String::from_utf8_lossy(raw);
        let line = line.as_ref();
        if line.is_empty() {
            continue;
        }
        match line.as_bytes()[0] {
            b'#' => apply_header(&mut state, line),
            b'1' => {
                if let Some(e) = parse_ordinary(line) {
                    state.entries.push(e);
                }
            }
            b'2' => {
                let old = fields.get(i).map(|f| String::from_utf8_lossy(f).into_owned());
                i += 1;
                if let Some(mut e) = parse_ordinary(line) {
                    e.old_path = old;
                    state.entries.push(e);
                }
            }
            b'u' => {
                // u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
                if let Some(path) = line.splitn(11, ' ').nth(10) {
                    let xy = line.split(' ').nth(1).unwrap_or("UU");
                    let mut c = xy.chars();
                    state.entries.push(StatusEntry {
                        path: path.to_string(),
                        old_path: None,
                        state: EntryState::Unmerged,
                        index: c.next().unwrap_or('U'),
                        worktree: c.next().unwrap_or('U'),
                    });
                }
            }
            b'?' | b'!' => {
                let untracked = line.as_bytes()[0] == b'?';
                if let Some(path) = line.get(2..) {
                    state.entries.push(StatusEntry {
                        path: path.to_string(),
                        old_path: None,
                        state: if untracked { EntryState::Untracked } else { EntryState::Ignored },
                        index: '.',
                        worktree: if untracked { '?' } else { '!' },
                    });
                }
            }
            _ => {}
        }
    }
    state
}

fn apply_header(state: &mut WorkingState, line: &str) {
    let mut it = line.split(' ');
    let key = it.nth(1).unwrap_or("");
    let value = it.next().unwrap_or("");
    match key {
        "branch.oid" => state.head_oid = Oid::parse(value),
        // git writes the literal `(detached)` here when HEAD is not on a branch.
        "branch.head" => {
            if value != "(detached)" {
                state.head_branch = Some(value.to_string());
            }
        }
        "branch.upstream" => state.upstream = Some(value.to_string()),
        "branch.ab" => {
            // `+N -M`
            state.ahead = value.strip_prefix('+').and_then(|n| n.parse().ok()).unwrap_or(0);
            let behind = it.next().unwrap_or("");
            state.behind = behind.strip_prefix('-').and_then(|n| n.parse().ok()).unwrap_or(0);
        }
        _ => {}
    }
}

/// `1`/`2` entries: `<kind> <XY> <sub> <mH> <mI> <mW> <hH> <hI> [<Xscore> ]<path>`
fn parse_ordinary(line: &str) -> Option<StatusEntry> {
    let renamed = line.as_bytes()[0] == b'2';
    let field_count = if renamed { 9 } else { 8 };
    let mut it = line.splitn(field_count + 1, ' ');
    let _kind = it.next()?;
    let xy = it.next()?;
    for _ in 0..(field_count - 2) {
        it.next()?;
    }
    let path = it.next()?;
    let mut c = xy.chars();
    Some(StatusEntry {
        path: path.to_string(),
        old_path: None,
        state: EntryState::Changed,
        index: c.next().unwrap_or('.'),
        worktree: c.next().unwrap_or('.'),
    })
}
