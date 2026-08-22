//! Core value types shared by every layer.
//!
//! These are deliberately plain data: no GTK, no I/O. Everything the UI renders
//! is ultimately one of these.

use std::fmt;

/// Widest hash git can produce today (SHA-256).
pub const OID_MAX_BYTES: usize = 32;

/// A git object id, stored decoded so it is `Copy` and allocation-free.
///
/// Keeping this `Copy` matters: the graph layout compares millions of oids on a
/// large repository, and a `String` per hash would dominate both memory and time.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Oid {
    bytes: [u8; OID_MAX_BYTES],
    len: u8,
}

impl Oid {
    /// Not a real object. Used as the sentinel identity of synthetic rows such
    /// as the "uncommitted changes" row, which no lane can ever expect.
    pub const NONE: Oid = Oid { bytes: [0; OID_MAX_BYTES], len: 0 };

    pub fn parse(hex: &str) -> Option<Oid> {
        Oid::parse_bytes(hex.as_bytes())
    }

    /// Decode from raw ASCII hex without going through `str`.
    ///
    /// This runs a few million times while loading a large repository, so it
    /// deliberately avoids the UTF-8 validation and the allocation that
    /// `from_utf8_lossy` would cost.
    pub fn parse_bytes(h: &[u8]) -> Option<Oid> {
        if h.is_empty() || h.len() % 2 != 0 || h.len() > OID_MAX_BYTES * 2 {
            return None;
        }
        let mut bytes = [0u8; OID_MAX_BYTES];
        for (i, pair) in h.chunks_exact(2).enumerate() {
            bytes[i] = (hex_val(pair[0])? << 4) | hex_val(pair[1])?;
        }
        Some(Oid { bytes, len: (h.len() / 2) as u8 })
    }

    /// First eight bytes as an integer, for hashing without touching the rest.
    pub fn prefix64(&self) -> u64 {
        let mut b = [0u8; 8];
        let n = (self.len as usize).min(8);
        b[..n].copy_from_slice(&self.bytes[..n]);
        u64::from_be_bytes(b)
    }

    pub fn is_none(&self) -> bool {
        self.len == 0
    }

    /// Wrap already-decoded bytes, e.g. a slice of an oid arena.
    pub fn from_bytes(b: &[u8]) -> Oid {
        let mut bytes = [0u8; OID_MAX_BYTES];
        let n = b.len().min(OID_MAX_BYTES);
        bytes[..n].copy_from_slice(&b[..n]);
        Oid { bytes, len: n as u8 }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(self.len as usize * 2);
        for b in self.as_bytes() {
            s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
            s.push(char::from_digit((b & 0xf) as u32, 16).unwrap());
        }
        s
    }

    /// Abbreviated form for display. `n` is counted in hex characters.
    pub fn short(&self, n: usize) -> String {
        let mut s = self.to_hex();
        s.truncate(n);
        s
    }
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_none() { f.write_str("Oid(NONE)") } else { write!(f, "Oid({})", self.short(12)) }
    }
}

/// Author or committer identity. Shared via `Arc` because a repository has
/// orders of magnitude more commits than distinct people.
#[derive(PartialEq, Eq, Hash, Debug)]
pub struct Person {
    pub name: Box<str>,
    pub email: Box<str>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RefKind {
    LocalBranch,
    RemoteBranch,
    Tag,
    Stash,
}

/// How a local branch relates to its upstream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tracking {
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Upstream is configured but no longer exists on the remote.
    pub gone: bool,
}

#[derive(Clone, Debug)]
pub struct GitRef {
    pub kind: RefKind,
    /// e.g. `refs/remotes/origin/main`
    pub full_name: String,
    /// e.g. `origin/main` for remotes, `main` for locals, `v1.0` for tags.
    pub short_name: String,
    /// Remote name for `RefKind::RemoteBranch`.
    pub remote: Option<String>,
    /// The commit this ref resolves to, with annotated tags already peeled.
    pub target: Oid,
    /// True when HEAD is currently on this branch.
    pub is_head: bool,
    /// Annotated (as opposed to lightweight) tag.
    pub annotated: bool,
    pub tracking: Tracking,
}

/// Where HEAD points.
#[derive(Clone, Debug)]
pub enum Head {
    /// On a branch, e.g. `main`. `oid` is `None` on an unborn branch.
    Branch { name: String, oid: Option<Oid> },
    Detached { oid: Oid },
}

impl Head {
    pub fn oid(&self) -> Option<Oid> {
        match self {
            Head::Branch { oid, .. } => *oid,
            Head::Detached { oid } => Some(*oid),
        }
    }

    pub fn branch_name(&self) -> Option<&str> {
        match self {
            Head::Branch { name, .. } => Some(name),
            Head::Detached { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Stash {
    pub oid: Oid,
    /// e.g. `stash@{0}`
    pub selector: String,
    /// e.g. `WIP on main: 8f2c9d8 merge feature`
    pub message: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChangeKind {
    Added,
    Copied,
    Deleted,
    Modified,
    Renamed,
    TypeChanged,
    Unmerged,
    Unknown,
}

impl ChangeKind {
    pub fn from_status_letter(c: u8) -> ChangeKind {
        match c {
            b'A' => ChangeKind::Added,
            b'C' => ChangeKind::Copied,
            b'D' => ChangeKind::Deleted,
            b'M' => ChangeKind::Modified,
            b'R' => ChangeKind::Renamed,
            b'T' => ChangeKind::TypeChanged,
            b'U' => ChangeKind::Unmerged,
            _ => ChangeKind::Unknown,
        }
    }

    /// Single-letter badge shown next to the file name.
    pub fn letter(self) -> char {
        match self {
            ChangeKind::Added => 'A',
            ChangeKind::Copied => 'C',
            ChangeKind::Deleted => 'D',
            ChangeKind::Modified => 'M',
            ChangeKind::Renamed => 'R',
            ChangeKind::TypeChanged => 'T',
            ChangeKind::Unmerged => 'U',
            ChangeKind::Unknown => '?',
        }
    }
}

#[derive(Clone, Debug)]
pub struct FileChange {
    pub path: String,
    /// Set only for renames and copies.
    pub old_path: Option<String>,
    pub kind: ChangeKind,
    /// Similarity score for renames/copies, 0..=100.
    pub score: Option<u8>,
    /// `None` means the file is binary, where git reports `-` instead of counts.
    pub insertions: Option<u32>,
    pub deletions: Option<u32>,
    /// The index holds a change for this path. Only meaningful for the working
    /// tree; a file listed in a commit is always false.
    pub staged: bool,
    /// The file on disk differs from the index.
    pub unstaged: bool,
}

impl Default for FileChange {
    fn default() -> Self {
        FileChange {
            path: String::new(),
            old_path: None,
            kind: ChangeKind::Modified,
            score: None,
            insertions: Some(0),
            deletions: Some(0),
            staged: false,
            unstaged: false,
        }
    }
}

impl FileChange {
    pub fn is_binary(&self) -> bool {
        self.insertions.is_none()
    }
}
