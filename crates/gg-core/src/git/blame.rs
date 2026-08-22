//! Who last touched each line.
//!
//! `--porcelain` rather than the human format: the human one packs everything
//! into a column-aligned string that has to be taken apart again, while the
//! porcelain one states each field on its own line and repeats a commit's
//! header only the first time it appears.

use std::collections::HashMap;

use crate::git::{Git, GitError};
use crate::model::Oid;

#[derive(Clone, Debug)]
pub struct BlameCommit {
    pub oid: Oid,
    pub author: String,
    pub author_mail: String,
    pub author_time: i64,
    pub summary: String,
}

#[derive(Clone, Debug)]
pub struct BlameLine {
    pub oid: Oid,
    /// Line number in the file being blamed.
    pub line_no: u32,
    /// Line number in the commit the line came from, which differs once a file
    /// has been moved around.
    pub original_line_no: u32,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Blame {
    pub lines: Vec<BlameLine>,
    pub commits: HashMap<Oid, BlameCommit>,
}

impl Blame {
    pub fn commit_of(&self, line: &BlameLine) -> Option<&BlameCommit> {
        self.commits.get(&line.oid)
    }
}

/// Blame a file as of a revision. `rev` may be `HEAD`, a branch, or an oid.
pub fn blame(git: &Git, rev: &str, path: &str) -> Result<Blame, GitError> {
    // `-w` ignores whitespace-only changes, which otherwise attribute a whole
    // file to whoever last reindented it.
    let out = git.output(&["blame", "--porcelain", "-w", rev, "--", path])?;
    Ok(parse(&String::from_utf8_lossy(&out)))
}

pub fn parse(text: &str) -> Blame {
    let mut blame = Blame::default();
    let mut current: Option<Oid> = None;
    let mut pending = BlameCommit {
        oid: Oid::NONE,
        author: String::new(),
        author_mail: String::new(),
        author_time: 0,
        summary: String::new(),
    };
    let mut line_no = 0u32;
    let mut original_line_no = 0u32;

    for line in text.lines() {
        // A content line is the only one that starts with a tab.
        if let Some(content) = line.strip_prefix('\t') {
            if let Some(oid) = current {
                blame.lines.push(BlameLine {
                    oid,
                    line_no,
                    original_line_no,
                    text: content.to_string(),
                });
            }
            continue;
        }

        let mut parts = line.split(' ');
        let head = parts.next().unwrap_or("");
        if let Some(oid) = Oid::parse(head) {
            // `<sha> <original line> <final line> [<lines in group>]`
            original_line_no = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            line_no = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            current = Some(oid);
            if !blame.commits.contains_key(&oid) {
                pending = BlameCommit {
                    oid,
                    author: String::new(),
                    author_mail: String::new(),
                    author_time: 0,
                    summary: String::new(),
                };
            }
            continue;
        }

        let value = line.split_once(' ').map(|(_, rest)| rest).unwrap_or("");
        match head {
            "author" => pending.author = value.to_string(),
            "author-mail" => {
                pending.author_mail = value.trim_matches(['<', '>']).to_string();
            }
            "author-time" => pending.author_time = value.parse().unwrap_or(0),
            "summary" => pending.summary = value.to_string(),
            // The header block ends here; everything for this commit has been
            // seen, so it can be filed.
            "filename" => {
                if let Some(oid) = current {
                    blame.commits.entry(oid).or_insert_with(|| pending.clone());
                }
            }
            _ => {}
        }
    }
    blame
}
