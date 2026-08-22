//! Reading commits out of `git log` straight into the commit store.
//!
//! The format below asks for nine NUL-separated fields per commit, and `-z`
//! makes git terminate each record with a NUL as well, so the whole stream is a
//! flat sequence of fields consumed nine at a time. Subjects can contain neither
//! NUL nor newline, so this stays unambiguous.
//!
//! The commit *body* is deliberately absent: it is the one field that can hold
//! anything at all, it is needed only for the commit the user has selected, and
//! keeping half a million of them resident would be pure waste. [`message`]
//! fetches it on demand.

use crate::git::{Git, GitError};
use crate::model::Oid;
use crate::store::{CommitId, CommitStore};

pub const FORMAT: &str = "%H%x00%P%x00%an%x00%ae%x00%at%x00%cn%x00%ce%x00%ct%x00%s";
const FIELDS: usize = 9;

/// Accumulates the nine fields of one record, then files it in the store.
///
/// The field buffers are reused across commits, so a whole history is read
/// without allocating per commit.
pub struct LogReader {
    slots: [Vec<u8>; FIELDS],
    filled: usize,
    parents: Vec<Oid>,
}

impl Default for LogReader {
    fn default() -> Self {
        Self::new()
    }
}

impl LogReader {
    pub fn new() -> Self {
        LogReader {
            slots: std::array::from_fn(|_| Vec::new()),
            filled: 0,
            parents: Vec::with_capacity(2),
        }
    }

    /// Consume one field; yields a commit once a whole record has arrived.
    pub fn feed(&mut self, field: &[u8], store: &mut CommitStore) -> Option<CommitId> {
        let slot = &mut self.slots[self.filled];
        slot.clear();
        slot.extend_from_slice(field);
        self.filled += 1;
        if self.filled < FIELDS {
            return None;
        }
        self.filled = 0;

        let oid = Oid::parse_bytes(&self.slots[0])?;
        self.parents.clear();
        for hex in self.slots[1].split(|&b| b == b' ') {
            if let Some(p) = Oid::parse_bytes(hex) {
                self.parents.push(p);
            }
        }
        Some(store.insert(
            &oid,
            &self.parents,
            &self.slots[2],
            &self.slots[3],
            parse_i64(&self.slots[4]),
            &self.slots[5],
            &self.slots[6],
            parse_i64(&self.slots[7]),
            &self.slots[8],
        ))
    }
}

fn parse_i64(b: &[u8]) -> i64 {
    std::str::from_utf8(b).ok().and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// Which commits to walk.
#[derive(Clone, Debug)]
pub struct LogQuery {
    /// Starting points, already in git revision syntax (`--branches`, `HEAD`,
    /// a raw oid, ...). Never empty in practice; see `History::tips`.
    pub tips: Vec<String>,
    /// Stop after this many commits. `None` walks the whole history.
    pub limit: Option<usize>,
    /// Ignore all but the first parent of each merge.
    pub first_parent_only: bool,
}

impl Default for LogQuery {
    fn default() -> Self {
        LogQuery { tips: vec!["--all".into()], limit: None, first_parent_only: false }
    }
}

impl LogQuery {
    pub fn args(&self) -> Vec<String> {
        let mut args =
            vec!["log".to_string(), "-z".into(), "--topo-order".into(), format!("--format={FORMAT}")];
        if self.first_parent_only {
            args.push("--first-parent".into());
        }
        if let Some(n) = self.limit {
            args.push(format!("--max-count={n}"));
        }
        args.extend(self.tips.iter().cloned());
        // Nothing after this can be mistaken for a path.
        args.push("--".into());
        args
    }
}

/// Walk history, calling `on_commit` for each commit as it arrives.
///
/// Returning `false` from `on_commit` stops the walk and kills git, which is how
/// switching repository mid-load stays instant.
pub fn walk(
    git: &Git,
    query: &LogQuery,
    store: &mut CommitStore,
    mut on_commit: impl FnMut(&CommitStore, CommitId) -> bool,
) -> Result<(), GitError> {
    let args = query.args();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut stream = git.stream(&argv)?;

    let mut reader = LogReader::new();
    let mut stop = false;
    stream.for_each_nul_field(|field| {
        if stop {
            return;
        }
        if let Some(id) = reader.feed(field, store)
            && !on_commit(store, id)
        {
            stop = true;
        }
    })?;

    if stop {
        stream.kill();
        return Ok(());
    }
    stream.finish()
}

/// The commits that touched one path, newest first.
///
/// `--follow` so a rename does not end the history at the point the file was
/// moved, which is exactly where the interesting change usually is.
pub fn file_history(
    git: &Git,
    path: &str,
    limit: usize,
    store: &mut CommitStore,
) -> Result<Vec<CommitId>, GitError> {
    let args = [
        "log".to_string(),
        "-z".into(),
        "--follow".into(),
        format!("--max-count={limit}"),
        format!("--format={FORMAT}"),
        "--".into(),
        path.to_string(),
    ];
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut stream = git.stream(&argv)?;

    let mut reader = LogReader::new();
    let mut found = Vec::new();
    stream.for_each_nul_field(|field| {
        if let Some(id) = reader.feed(field, store) {
            found.push(id);
        }
    })?;
    stream.finish()?;
    Ok(found)
}

/// Full commit message (subject and body), fetched only when a commit is
/// selected.
pub fn message(git: &Git, oid: Oid) -> Result<String, GitError> {
    git.text(&["show", "-s", "--format=%B", &oid.to_hex()])
}
