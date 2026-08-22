//! What a commit changed, and the text of those changes.
//!
//! Two commands are combined per commit: `--name-status` says *how* each path
//! changed (and recovers the original name of a rename), `--numstat` says by how
//! much. Both are asked for with `-z` so that paths containing spaces, quotes or
//! newlines survive intact.
//!
//! Note the first-parent handling: a bare `git diff-tree <merge>` prints
//! *nothing at all*, because it only reports hunks that differ from every
//! parent. Comparing against the first parent explicitly is what shows the
//! changes a merge actually brought in.

use std::collections::HashMap;

use crate::git::runner::split_nul;
use crate::git::{Git, GitError};
use crate::model::{ChangeKind, FileChange, Oid};

/// Revisions to diff for a commit, given its parents.
fn revs(oid: Oid, parents: &[Oid]) -> Vec<String> {
    match parents.first() {
        Some(first) => vec![first.to_hex(), oid.to_hex()],
        // A root commit has nothing to compare against; `--root` makes git treat
        // it as an addition of every file.
        None => vec!["--root".to_string(), oid.to_hex()],
    }
}

/// Files touched by a commit, in git's order.
pub fn changed_files(git: &Git, oid: Oid, parents: &[Oid]) -> Result<Vec<FileChange>, GitError> {
    let revs = revs(oid, parents);
    let base: Vec<&str> = ["diff-tree", "--no-commit-id", "-r", "-M", "-z"].to_vec();

    let mut name_args = base.clone();
    name_args.push("--name-status");
    name_args.extend(revs.iter().map(String::as_str));

    let mut num_args = base;
    num_args.push("--numstat");
    num_args.extend(revs.iter().map(String::as_str));

    let names = git.output(&name_args)?;
    let nums = git.output(&num_args)?;
    Ok(merge(&parse_name_status(&names), &parse_numstat(&nums)))
}

/// Files that differ between two arbitrary commits.
pub fn compare(git: &Git, from: Oid, to: Oid) -> Result<Vec<FileChange>, GitError> {
    let (f, t) = (from.to_hex(), to.to_hex());
    let names = git.output(&["diff", "--name-status", "-M", "-z", &f, &t])?;
    let nums = git.output(&["diff", "--numstat", "-M", "-z", &f, &t])?;
    Ok(merge(&parse_name_status(&names), &parse_numstat(&nums)))
}

/// One file's changes as a unified diff, ready to be shown.
pub fn file_diff(git: &Git, oid: Oid, parents: &[Oid], path: &str) -> Result<String, GitError> {
    let revs = revs(oid, parents);
    let mut args: Vec<&str> = vec!["diff", "-M", "--patch"];
    args.extend(revs.iter().map(String::as_str));
    args.push("--");
    args.push(path);
    // `--root` is a diff-tree spelling; `git diff` wants the empty tree instead.
    if parents.is_empty() {
        let empty = git.text(&["hash-object", "-t", "tree", "/dev/null"])?;
        let hex = oid.to_hex();
        return Ok(String::from_utf8_lossy(&git.output(&[
            "diff", "-M", "--patch", &empty, &hex, "--", path,
        ])?)
        .into_owned());
    }
    Ok(String::from_utf8_lossy(&git.output(&args)?).into_owned())
}

/// Everything not yet committed, versus HEAD: staged and unstaged changes
/// together, plus untracked files.
///
/// This is what the "uncommitted changes" row shows, and it is why that row
/// cannot simply reuse [`changed_files`] — there is no commit to diff.
pub fn working_tree(git: &Git) -> Result<Vec<FileChange>, GitError> {
    // Which side each path has changed on comes from status; how much it
    // changed comes from a diff against HEAD. Summing the staged and unstaged
    // diffs instead would double-count a file that has both.
    let state = crate::git::status::read(git)?;
    let has_head = git.text(&["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok();
    let counts = if has_head {
        parse_numstat(&git.output(&["diff", "--numstat", "-M", "-z", "HEAD"])?)
    } else {
        HashMap::new()
    };
    let renames: HashMap<String, String> = state
        .entries
        .iter()
        .filter_map(|e| e.old_path.clone().map(|old| (e.path.clone(), old)))
        .collect();
    let root = git.text(&["rev-parse", "--show-toplevel"]).unwrap_or_default();

    let mut out = Vec::with_capacity(state.entries.len());
    for entry in &state.entries {
        if entry.state == crate::git::status::EntryState::Ignored {
            continue;
        }
        let untracked = entry.state == crate::git::status::EntryState::Untracked;
        let (insertions, deletions) = match counts.get(&entry.path) {
            Some(&pair) => pair,
            // A file git has never seen has nothing to diff against, so it is
            // reported as wholly new.
            None if untracked && !root.is_empty() => {
                let lines = count_new_file_lines(&std::path::Path::new(&root).join(&entry.path));
                (lines, lines.map(|_| 0))
            }
            None => (Some(0), Some(0)),
        };
        out.push(FileChange {
            path: entry.path.clone(),
            old_path: renames.get(&entry.path).cloned(),
            kind: kind_of(entry),
            score: None,
            insertions,
            deletions,
            // `?` in the index column means untracked, not staged.
            staged: !untracked && entry.index != '.' && entry.index != '?',
            unstaged: untracked || entry.worktree != '.',
        });
    }
    Ok(out)
}

fn kind_of(entry: &crate::git::status::StatusEntry) -> ChangeKind {
    use crate::git::status::EntryState;
    match entry.state {
        EntryState::Untracked => ChangeKind::Added,
        EntryState::Unmerged => ChangeKind::Unmerged,
        _ => {
            // The staged letter describes the change that matters most; fall
            // back to the working-tree one when nothing is staged.
            let letter = if entry.index != '.' { entry.index } else { entry.worktree };
            ChangeKind::from_status_letter(letter as u8)
        }
    }
}

/// Lines in a file that is not in any commit yet, or `None` if it looks binary.
///
/// The NUL-byte test over the first 8 KB is the same heuristic git itself uses
/// to decide a file cannot be diffed as text.
fn count_new_file_lines(path: &std::path::Path) -> Option<u32> {
    let data = std::fs::read(path).ok()?;
    let probe = &data[..data.len().min(8192)];
    if probe.contains(&0) {
        return None;
    }
    let mut lines = data.iter().filter(|b| **b == b'\n').count() as u32;
    if !data.is_empty() && !data.ends_with(b"\n") {
        lines += 1;
    }
    Some(lines)
}

/// Feed a patch to `git apply --cached`, moving it into or out of the index.
///
/// `--whitespace=nowarn` because the patch came from git a moment ago; warning
/// about whitespace the repository already contains would be noise.
pub fn apply_to_index(git: &Git, patch: &str, reverse: bool) -> Result<(), GitError> {
    let mut args = vec!["apply", "--cached", "--whitespace=nowarn"];
    if reverse {
        args.push("--reverse");
    }
    args.push("-");
    git.output_with_stdin(&args, patch.as_bytes())?;
    Ok(())
}

/// The diff between the working tree and the index for one file: what staging a
/// hunk would move.
pub fn unstaged_patch(git: &Git, path: &str) -> Result<String, GitError> {
    let out = git.output(&["diff", "--", path])?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// The diff between the index and HEAD for one file: what unstaging would undo.
pub fn staged_patch(git: &Git, path: &str) -> Result<String, GitError> {
    let out = git.output(&["diff", "--cached", "--", path])?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// A file's contents at one revision, for the side-by-side view.
pub fn blob(git: &Git, oid: Oid, path: &str) -> Result<Vec<u8>, GitError> {
    git.output(&["show", &format!("{}:{}", oid.to_hex(), path)])
}

struct NameEntry {
    path: String,
    old_path: Option<String>,
    kind: ChangeKind,
    score: Option<u8>,
}

/// `X\0path\0` per file, or `R099\0old\0new\0` for renames and copies.
fn parse_name_status(data: &[u8]) -> Vec<NameEntry> {
    let fields: Vec<&[u8]> = split_nul(data).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let status = fields[i];
        i += 1;
        if status.is_empty() {
            continue;
        }
        let kind = ChangeKind::from_status_letter(status[0]);
        let score: Option<u8> = std::str::from_utf8(&status[1..]).ok().and_then(|s| s.parse().ok());
        let takes_two = matches!(kind, ChangeKind::Renamed | ChangeKind::Copied);
        let a = fields.get(i).map(|f| String::from_utf8_lossy(f).into_owned());
        i += 1;
        let b = if takes_two {
            let v = fields.get(i).map(|f| String::from_utf8_lossy(f).into_owned());
            i += 1;
            v
        } else {
            None
        };
        let Some(a) = a else { break };
        match b {
            Some(new_path) => out.push(NameEntry { path: new_path, old_path: Some(a), kind, score }),
            None => out.push(NameEntry { path: a, old_path: None, kind, score }),
        }
    }
    out
}

/// `add\tdel\tpath\0` per file. For a rename the path within the field is empty
/// and the two paths follow as their own fields: `add\tdel\t\0old\0new\0`.
/// Binary files report `-` for both counts.
fn parse_numstat(data: &[u8]) -> HashMap<String, (Option<u32>, Option<u32>)> {
    let fields: Vec<&[u8]> = split_nul(data).collect();
    let mut out = HashMap::new();
    let mut i = 0;
    while i < fields.len() {
        let text = String::from_utf8_lossy(fields[i]).into_owned();
        i += 1;
        let mut parts = text.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let counts = (count(add), count(del));
        if path.is_empty() {
            // Rename: the real paths are the next two fields; key on the new one.
            i += 1; // old path
            if let Some(new_path) = fields.get(i) {
                out.insert(String::from_utf8_lossy(new_path).into_owned(), counts);
            }
            i += 1;
        } else {
            out.insert(path.to_string(), counts);
        }
    }
    out
}

/// git prints `-` for binary files, which we represent as "no line count".
fn count(s: &str) -> Option<u32> {
    if s == "-" { None } else { s.parse().ok() }
}

fn merge(
    names: &[NameEntry],
    nums: &HashMap<String, (Option<u32>, Option<u32>)>,
) -> Vec<FileChange> {
    names
        .iter()
        .map(|n| {
            let (insertions, deletions) = nums.get(&n.path).copied().unwrap_or((Some(0), Some(0)));
            FileChange {
                path: n.path.clone(),
                old_path: n.old_path.clone(),
                kind: n.kind,
                score: n.score,
                insertions,
                deletions,
                ..FileChange::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_renamed_numstat() {
        // `1\t0\ta.txt\0` and the rename form `1\t0\t\0old\0new\0`.
        let data = b"1\t0\ta.txt\x001\t0\t\x00big.txt\x00big renamed.txt\x00";
        let m = parse_numstat(data);
        assert_eq!(m.get("a.txt"), Some(&(Some(1), Some(0))));
        assert_eq!(m.get("big renamed.txt"), Some(&(Some(1), Some(0))));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn binary_files_have_no_line_counts() {
        let m = parse_numstat(b"-\t-\tbin.dat\x00");
        assert_eq!(m.get("bin.dat"), Some(&(None, None)));
    }

    #[test]
    fn name_status_recovers_rename_source_and_score() {
        let entries = parse_name_status(b"R099\x00big.txt\x00big renamed.txt\x00D\x00a.txt\x00");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].kind, ChangeKind::Renamed);
        assert_eq!(entries[0].path, "big renamed.txt");
        assert_eq!(entries[0].old_path.as_deref(), Some("big.txt"));
        assert_eq!(entries[0].score, Some(99));
        assert_eq!(entries[1].kind, ChangeKind::Deleted);
        assert_eq!(entries[1].path, "a.txt");
    }

    #[test]
    fn paths_with_spaces_survive() {
        let entries = parse_name_status(b"A\x00dir/with space.txt\x00");
        assert_eq!(entries[0].path, "dir/with space.txt");
    }
}
