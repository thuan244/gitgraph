//! Columnar storage for loaded history.
//!
//! # Why not a `Vec<Commit>`
//!
//! The obvious shape — a struct per commit holding a `Vec<Oid>` of parents and a
//! `Box<str>` subject — costs three heap allocations per commit and roughly 320
//! bytes once malloc overhead is counted. On a repository the size of the Linux
//! kernel that is over 400 MB and several million allocations, which is exactly
//! the kind of bloat this application exists to avoid.
//!
//! Instead every variable-length field lives in one shared arena and each commit
//! holds fixed-size offsets into it:
//!
//! | arena     | cost per commit                |
//! |-----------|--------------------------------|
//! | oids      | 20 bytes (SHA-1), contiguous   |
//! | records   | 32 bytes, cache-line friendly  |
//! | parents   | 4 bytes per parent             |
//! | subjects  | the bytes themselves, no more  |
//!
//! That lands near 120 bytes per commit with zero per-commit allocations.
//!
//! # Identities
//!
//! A [`CommitId`] is a dense `u32` handle assigned on first sight. Parents are
//! interned before their own record arrives — `git log` emits a child above its
//! parents — so a record may exist for a commit that was never loaded. Comparing
//! `u32`s rather than 20-byte hashes also makes the graph layout markedly
//! cheaper, since it compares oids once per lane per commit.

use std::collections::HashMap;
use std::sync::Arc;

use crate::model::{Oid, Person};

/// Handle for a commit within one [`CommitStore`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct CommitId(pub u32);

impl CommitId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Subject length is stored in 24 bits, leaving the top byte of the same word
/// for the parent count. This is what keeps [`Rec`] at exactly 32 bytes: a
/// separate `u8` would be padded out to 40, costing 8 MB per million commits for
/// one number that never exceeds a handful.
const LEN_MASK: u32 = 0x00ff_ffff;
/// Marks a record interned as somebody's parent whose own commit line has not
/// been read — yet, or ever, if it lies beyond the walk limit.
const UNLOADED: u32 = LEN_MASK;

#[derive(Clone, Copy)]
struct Rec {
    author_time: i64,
    commit_time: i64,
    parent_off: u32,
    subject_off: u32,
    /// `parent_count << 24 | subject_len`.
    packed: u32,
    author: u16,
    committer: u16,
}

const _: () = assert!(size_of::<Rec>() == 32);

impl Rec {
    const EMPTY: Rec =
        Rec { author_time: 0, commit_time: 0, parent_off: 0, subject_off: 0, packed: UNLOADED, author: 0, committer: 0 };

    fn subject_len(&self) -> u32 {
        self.packed & LEN_MASK
    }

    fn parent_count(&self) -> u32 {
        self.packed >> 24
    }

    fn is_loaded(&self) -> bool {
        self.subject_len() != UNLOADED
    }
}

#[derive(Default)]
pub struct CommitStore {
    /// All object ids back to back, `oid_len` bytes each.
    oid_bytes: Vec<u8>,
    oid_len: u8,
    recs: Vec<Rec>,
    parents: Vec<CommitId>,
    subjects: Vec<u8>,
    people: Vec<Arc<Person>>,
    person_ids: HashMap<Box<str>, u16>,
    /// Keyed on the first eight bytes of the oid. A full 32-byte key would
    /// triple the map for no benefit: the full oid is compared on every hit, so
    /// a prefix clash costs one extra probe rather than a wrong answer.
    index: HashMap<u64, CommitId>,
    /// Oids whose prefix collided with an earlier one. With 64-bit prefixes this
    /// stays empty on any real repository; it exists so that "astronomically
    /// unlikely" never becomes "silently wrong".
    overflow: Vec<(Oid, CommitId)>,
    person_key: String,
}

impl CommitStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserve space when the commit count is known or can be guessed.
    pub fn reserve(&mut self, commits: usize) {
        self.recs.reserve(commits);
        self.parents.reserve(commits + commits / 8);
        self.subjects.reserve(commits * 48);
        self.index.reserve(commits);
    }

    pub fn len(&self) -> usize {
        self.recs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.recs.is_empty()
    }

    /// Bytes of heap held by the arenas. Reported by the UI's about dialog.
    pub fn heap_bytes(&self) -> usize {
        self.oid_bytes.capacity()
            + self.recs.capacity() * size_of::<Rec>()
            + self.parents.capacity() * size_of::<CommitId>()
            + self.subjects.capacity()
            + self.index.capacity() * (size_of::<u64>() + size_of::<CommitId>())
            + self.overflow.capacity() * size_of::<(Oid, CommitId)>()
    }

    /// Handle for an oid, creating an unloaded record if it is new.
    pub fn intern(&mut self, oid: &Oid) -> CommitId {
        if let Some(id) = self.lookup(oid) {
            return id;
        }
        if self.oid_bytes.is_empty() {
            self.oid_len = oid.as_bytes().len() as u8;
        }
        let id = CommitId(self.recs.len() as u32);
        // A repository cannot mix hash lengths, but never write past the slot.
        let mut slot = [0u8; crate::model::OID_MAX_BYTES];
        let n = (self.oid_len as usize).min(oid.as_bytes().len());
        slot[..n].copy_from_slice(&oid.as_bytes()[..n]);
        self.oid_bytes.extend_from_slice(&slot[..self.oid_len as usize]);
        self.recs.push(Rec::EMPTY);
        match self.index.entry(oid.prefix64()) {
            std::collections::hash_map::Entry::Occupied(_) => self.overflow.push((*oid, id)),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(id);
            }
        }
        id
    }

    pub fn lookup(&self, oid: &Oid) -> Option<CommitId> {
        if let Some(&id) = self.index.get(&oid.prefix64())
            && self.oid_slice(id) == oid.as_bytes()
        {
            return Some(id);
        }
        self.overflow.iter().find(|(o, _)| o == oid).map(|(_, id)| *id)
    }

    fn oid_slice(&self, id: CommitId) -> &[u8] {
        let n = self.oid_len as usize;
        let start = id.index() * n;
        &self.oid_bytes[start..start + n]
    }

    pub fn oid(&self, id: CommitId) -> Oid {
        Oid::from_bytes(self.oid_slice(id))
    }

    /// Record a commit read from `git log`. Idempotent for a given oid.
    #[allow(clippy::too_many_arguments)]
    pub fn insert(
        &mut self,
        oid: &Oid,
        parents: &[Oid],
        author_name: &[u8],
        author_email: &[u8],
        author_time: i64,
        committer_name: &[u8],
        committer_email: &[u8],
        commit_time: i64,
        subject: &[u8],
    ) -> CommitId {
        let id = self.intern(oid);
        let parent_off = self.parents.len() as u32;
        for p in parents {
            let pid = self.intern(p);
            self.parents.push(pid);
        }
        let subject_off = self.subjects.len() as u32;
        self.subjects.extend_from_slice(subject);
        let author = self.intern_person(author_name, author_email);
        let committer = self.intern_person(committer_name, committer_email);
        self.recs[id.index()] = Rec {
            author_time,
            commit_time,
            parent_off,
            subject_off,
            // An octopus merge with more than 255 parents is not a thing git
            // will produce, and a subject longer than 16 MB is not a subject.
            packed: ((parents.len().min(255) as u32) << 24) | (subject.len() as u32).min(LEN_MASK - 1),
            author,
            committer,
        };
        id
    }

    fn intern_person(&mut self, name: &[u8], email: &[u8]) -> u16 {
        self.person_key.clear();
        self.person_key.push_str(&String::from_utf8_lossy(name));
        self.person_key.push('\u{0}');
        self.person_key.push_str(&String::from_utf8_lossy(email));
        if let Some(i) = self.person_ids.get(self.person_key.as_str()) {
            return *i;
        }
        // Cap rather than wrap: a repository with 65 535 distinct identities
        // would otherwise start attributing commits to the wrong person.
        if self.people.len() >= u16::MAX as usize {
            return 0;
        }
        let i = self.people.len() as u16;
        self.people.push(Arc::new(Person {
            name: String::from_utf8_lossy(name).into_owned().into(),
            email: String::from_utf8_lossy(email).into_owned().into(),
        }));
        self.person_ids.insert(self.person_key.as_str().into(), i);
        i
    }

    pub fn is_loaded(&self, id: CommitId) -> bool {
        self.recs[id.index()].is_loaded()
    }

    pub fn parents(&self, id: CommitId) -> &[CommitId] {
        let r = &self.recs[id.index()];
        if !r.is_loaded() {
            return &[];
        }
        let off = r.parent_off as usize;
        &self.parents[off..off + r.parent_count() as usize]
    }

    pub fn subject(&self, id: CommitId) -> &str {
        let r = &self.recs[id.index()];
        if !r.is_loaded() {
            return "";
        }
        let off = r.subject_off as usize;
        // Subjects went in as raw bytes; git does not promise UTF-8.
        std::str::from_utf8(&self.subjects[off..off + r.subject_len() as usize]).unwrap_or("")
    }

    pub fn author(&self, id: CommitId) -> Option<&Arc<Person>> {
        self.people.get(self.recs[id.index()].author as usize)
    }

    pub fn committer(&self, id: CommitId) -> Option<&Arc<Person>> {
        self.people.get(self.recs[id.index()].committer as usize)
    }

    pub fn author_time(&self, id: CommitId) -> i64 {
        self.recs[id.index()].author_time
    }

    pub fn commit_time(&self, id: CommitId) -> i64 {
        self.recs[id.index()].commit_time
    }

    pub fn is_merge(&self, id: CommitId) -> bool {
        self.recs[id.index()].parent_count() > 1
    }

    /// Hand back the slack left by growing the arenas by doubling. Worth one
    /// pass once a repository has finished loading.
    pub fn shrink_to_fit(&mut self) {
        self.oid_bytes.shrink_to_fit();
        self.recs.shrink_to_fit();
        self.parents.shrink_to_fit();
        self.subjects.shrink_to_fit();
        self.overflow.shrink_to_fit();
        self.people.shrink_to_fit();
    }

    /// Distinct author/committer identities seen.
    pub fn people(&self) -> &[Arc<Person>] {
        &self.people
    }
}
