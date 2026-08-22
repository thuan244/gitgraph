//! Assembling what the window shows: rows, their graph, and the labels on them.
//!
//! This is the layer that knows a "row" is not always a commit. The topmost row
//! may be the synthetic *uncommitted changes* entry, and stash entries appear
//! inline on the graph the way Git Graph shows them.

use std::collections::HashMap;

use crate::git::status::WorkingState;
use crate::git::{GitError, diff, log, refs, status};
use crate::graph::GraphLayout;
use crate::model::{FileChange, GitRef, Head, Oid, RefKind, Stash};
use crate::repo::Repo;
use crate::store::{CommitId, CommitStore};

/// Identity of the synthetic uncommitted-changes row. Real ids are dense from
/// zero, and `u32::MAX` is the layout's free-lane marker, so this collides with
/// neither.
pub const UNCOMMITTED: CommitId = CommitId(u32::MAX - 1);

/// A commit that was interned as somebody's parent but never given a row,
/// because it lies beyond the walk limit or outside the selected refs.
const NO_ROW: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind {
    Commit,
    /// The working tree's pending changes, drawn above HEAD.
    Uncommitted,
    /// Index into [`History::stashes`].
    Stash(u32),
}

/// Eight bytes per row alongside the layout's twelve.
#[derive(Clone, Copy, Debug)]
pub struct RowMeta {
    pub id: CommitId,
    pub kind: RowKind,
}

/// What to include in the walk. Mirrors the view toggles in the UI.
#[derive(Clone, Debug)]
pub struct LoadOptions {
    pub show_remote_branches: bool,
    pub show_tags: bool,
    pub show_stashes: bool,
    pub first_parent_only: bool,
    /// Walk at most this many commits. `None` means the whole history.
    pub limit: Option<usize>,
    /// Restrict the walk to these refs instead of everything. Empty means all.
    pub only_refs: Vec<String>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        LoadOptions {
            show_remote_branches: true,
            show_tags: true,
            show_stashes: true,
            first_parent_only: false,
            limit: None,
            only_refs: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct History {
    pub store: CommitStore,
    pub layout: GraphLayout,
    pub meta: Vec<RowMeta>,
    pub refs: Vec<GitRef>,
    pub head: Option<Head>,
    pub stashes: Vec<Stash>,
    pub working: WorkingState,
    /// Commit id to row index, indexed directly because ids are dense. A hash
    /// map here would cost more memory and a hash per lookup for nothing.
    /// `NO_ROW` marks commits interned as a parent but never displayed.
    row_of: Vec<u32>,
    /// Row index to the refs labelling it.
    labels: HashMap<u32, Vec<u32>>,
    /// Commit id to the refs pointing at it, in display order. Built before the
    /// walk and drained into `labels` as rows appear, so a row shows its chips
    /// as soon as it is on screen rather than when loading finishes.
    pending_labels: HashMap<u32, Vec<u32>>,
}

impl History {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn row_count(&self) -> usize {
        self.meta.len()
    }

    /// Total heap held by the loaded history. Shown in the about dialog so the
    /// cost of opening a huge repository is never a mystery.
    pub fn heap_bytes(&self) -> usize {
        self.store.heap_bytes()
            + self.layout.heap_bytes()
            + self.meta.capacity() * size_of::<RowMeta>()
            + self.row_of.capacity() * size_of::<u32>()
    }

    /// Whether a row is on the line HEAD is on.
    ///
    /// What is *not* reachable is work on other branches, or ahead of where you
    /// stand; drawing it faintly is what makes "the line I am on" visible at a
    /// glance. Position in the list is not the test — topological order
    /// interleaves branches, so a row above HEAD may well be one of its
    /// ancestors.
    pub fn on_head_line(&self, row: usize) -> bool {
        self.layout.rows().get(row).is_none_or(|r| r.is_on_line())
    }

    /// The set of commits HEAD can reach, as a bitset over commit ids.
    ///
    /// Read before the walk so the layout can mark each *lane* as it goes.
    /// Marking whole rows instead would draw another branch solid wherever it
    /// happened to cross a row that is on the line.
    fn head_reachable(&mut self, repo: &Repo) -> Vec<u64> {
        if self.head.as_ref().and_then(Head::oid).is_none() {
            return Vec::new();
        }
        let Ok(mut stream) = repo.git.stream(&["rev-list", "HEAD"]) else {
            // Not worth reporting: without the set nothing is faded, which is
            // the better of the two wrong answers.
            return Vec::new();
        };
        // Read line by line rather than into a string: on a large repository
        // this output is several megabytes, and none of it is needed twice.
        let mut bits: Vec<u64> = Vec::new();
        let store = &mut self.store;
        let read = stream.for_each_line(|line| {
            let Some(oid) = Oid::parse_bytes(line) else { return };
            let index = store.intern(&oid).index();
            let word = index / 64;
            if bits.len() <= word {
                bits.resize(word + 1, 0);
            }
            bits[word] |= 1u64 << (index % 64);
        });
        if read.is_err() {
            return Vec::new();
        }
        let _ = stream.finish();
        bits
    }

    pub fn row_for_commit(&self, id: CommitId) -> Option<usize> {
        match self.row_of.get(id.index()) {
            Some(&row) if row != NO_ROW => Some(row as usize),
            _ => None,
        }
    }

    pub fn row_for_oid(&self, oid: &Oid) -> Option<usize> {
        self.store.lookup(oid).and_then(|id| self.row_for_commit(id))
    }

    /// The row showing the commit HEAD points at.
    ///
    /// Where the window should land on opening: the newest commit in the
    /// repository is usually on somebody else's branch.
    pub fn head_row(&self) -> Option<usize> {
        let oid = self.head.as_ref().and_then(Head::oid)?;
        self.row_for_oid(&oid)
    }

    /// Refs to draw on a row, in display order: HEAD first, then local
    /// branches, remote branches, and tags.
    pub fn labels_of(&self, row: usize) -> impl Iterator<Item = &GitRef> {
        self.labels
            .get(&(row as u32))
            .into_iter()
            .flatten()
            .filter_map(|i| self.refs.get(*i as usize))
    }

    /// Read refs, HEAD, stashes and working state. Cheap compared with the walk,
    /// so the window can show branch labels before history finishes loading.
    pub fn read_state(&mut self, repo: &Repo) -> Result<(), GitError> {
        self.refs = refs::all(&repo.git)?;
        self.head = refs::head(&repo.git).ok();
        self.stashes = refs::stashes(&repo.git).unwrap_or_default();
        self.working = status::read(&repo.git).unwrap_or_default();
        Ok(())
    }

    /// Revisions to start the walk from, with the default options.
    pub fn tips_default(&self) -> Vec<String> {
        self.tips(&LoadOptions::default())
    }

    /// Revisions to start the walk from.
    ///
    /// `--all` is deliberately avoided: it drags in `refs/notes` and other
    /// machinery, and it reaches only the newest stash. Naming the ref classes
    /// explicitly is also what makes the view toggles work.
    pub fn tips(&self, opts: &LoadOptions) -> Vec<String> {
        if !opts.only_refs.is_empty() {
            return opts.only_refs.clone();
        }
        let mut tips = vec!["--branches".to_string()];
        // `HEAD` is only a revision once something has been committed. On a
        // repository that has just been created it names a branch that does not
        // exist yet, and git rejects the whole command with "bad revision".
        // A detached HEAD, on the other hand, is reachable no other way.
        if self.head.as_ref().and_then(Head::oid).is_some() {
            tips.push("HEAD".to_string());
        }
        if opts.show_remote_branches {
            tips.push("--remotes".into());
        }
        if opts.show_tags {
            tips.push("--tags".into());
        }
        if opts.show_stashes {
            // Older stash entries live only in the `refs/stash` reflog, so they
            // have to be named individually to appear at all.
            tips.extend(self.stashes.iter().map(|s| s.oid.to_hex()));
        }
        tips
    }

    /// Stream history in, laying out each row as it arrives.
    ///
    /// `on_progress` is called with the number of rows ready so far, roughly
    /// every `batch` rows; returning `false` abandons the walk.
    pub fn walk(
        &mut self,
        repo: &Repo,
        opts: &LoadOptions,
        batch: usize,
        mut on_progress: impl FnMut(usize) -> bool,
    ) -> Result<(), GitError> {
        let stash_ids: HashMap<u32, u32> = self
            .stashes
            .iter()
            .enumerate()
            .map(|(i, s)| (self.store.intern(&s.oid).0, i as u32))
            .collect();

        // A stash commit's second and third parents are its index snapshot and
        // its untracked-files snapshot. They are reachable only through the
        // stash, and showing them would put two meaningless commits on the graph
        // for every stash, so they are dropped from the walk entirely.
        let mut hidden: Vec<u32> = Vec::new();

        self.prepare_labels();

        // Reachability has to be known before the first row is laid out.
        let reachable = self.head_reachable(repo);
        self.layout.set_reachable(reachable);

        if self.working.is_dirty() {
            self.push_uncommitted();
        }

        let query = log::LogQuery {
            tips: self.tips(opts),
            limit: opts.limit,
            first_parent_only: opts.first_parent_only,
        };

        let layout = &mut self.layout;
        let meta = &mut self.meta;
        let row_of = &mut self.row_of;
        let labels = &mut self.labels;
        let pending_labels = &mut self.pending_labels;
        let mut abandoned = false;
        let mut parents: Vec<CommitId> = Vec::with_capacity(4);

        log::walk(&repo.git, &query, &mut self.store, |store, id| {
            if hidden.contains(&id.0) {
                return true;
            }
            parents.clear();
            parents.extend_from_slice(store.parents(id));

            let kind = match stash_ids.get(&id.0) {
                Some(&i) => {
                    hidden.extend(parents.iter().skip(1).map(|p| p.0));
                    parents.truncate(1);
                    RowKind::Stash(i)
                }
                None => RowKind::Commit,
            };

            let row = layout.push(id, &parents, matches!(kind, RowKind::Stash(_)));
            meta.push(RowMeta { id, kind });
            if row_of.len() <= id.index() {
                row_of.resize(id.index() + 1, NO_ROW);
            }
            row_of[id.index()] = row as u32;
            if let Some(refs) = pending_labels.remove(&id.0) {
                labels.insert(row as u32, refs);
            }

            if row % batch == 0 && !on_progress(row + 1) {
                abandoned = true;
                return false;
            }
            true
        })?;

        // The arenas grew by doubling, so up to half of what they hold is slack.
        // Handing it back matters on a large repository and costs one pass.
        self.meta.shrink_to_fit();
        self.row_of.shrink_to_fit();
        self.store.shrink_to_fit();
        self.layout.shrink_to_fit();

        if !abandoned {
            on_progress(self.meta.len());
        }
        Ok(())
    }

    /// The pending-changes row, drawn above HEAD and connected to it.
    fn push_uncommitted(&mut self) {
        let head_oid = self.working.head_oid.or_else(|| self.head.as_ref().and_then(Head::oid));
        let parents: Vec<CommitId> = head_oid
            .map(|oid| vec![self.store.intern(&oid)])
            .unwrap_or_default();
        let row = self.layout.push(UNCOMMITTED, &parents, true);
        // Not a commit, so reachability says nothing about it; it sits on top of
        // HEAD and belongs to the same line.
        self.layout.force_on_line(row);
        self.meta.push(RowMeta { id: UNCOMMITTED, kind: RowKind::Uncommitted });
        debug_assert_eq!(row, 0);
    }

    /// Index refs by the commit they point at, in the order they should be
    /// drawn: the checked-out branch first, then local branches, remotes and
    /// tags, so the busiest labels sit closest to the graph.
    fn prepare_labels(&mut self) {
        self.labels.clear();
        self.pending_labels.clear();
        let mut order: Vec<u32> = (0..self.refs.len() as u32).collect();
        order.sort_by(|&a, &b| {
            let (ra, rb) = (&self.refs[a as usize], &self.refs[b as usize]);
            class_of(ra).cmp(&class_of(rb)).then_with(|| ra.short_name.cmp(&rb.short_name))
        });
        for i in order {
            let target = self.refs[i as usize].target;
            let id = self.store.intern(&target);
            self.pending_labels.entry(id.0).or_default().push(i);
        }
    }

    /// Files a row changed. Stash rows diff against their base commit like any
    /// other, and the uncommitted row reports the working tree instead.
    pub fn changed_files(&self, repo: &Repo, row: usize) -> Result<Vec<FileChange>, GitError> {
        let meta = self.meta[row];
        if meta.kind == RowKind::Uncommitted {
            return working_tree_changes(repo);
        }
        let oid = self.store.oid(meta.id);
        let parents: Vec<Oid> = self.store.parents(meta.id).iter().map(|p| self.store.oid(*p)).collect();
        let parents = if matches!(meta.kind, RowKind::Stash(_)) { &parents[..1.min(parents.len())] } else { &parents[..] };
        diff::changed_files(&repo.git, oid, parents)
    }
}

/// Display precedence for a ref chip.
fn class_of(r: &GitRef) -> u8 {
    if r.is_head {
        return 0;
    }
    match r.kind {
        RefKind::LocalBranch => 1,
        RefKind::RemoteBranch => 2,
        RefKind::Tag => 3,
        RefKind::Stash => 4,
    }
}

/// Everything not yet committed, staged and unstaged together, versus HEAD.
fn working_tree_changes(repo: &Repo) -> Result<Vec<FileChange>, GitError> {
    diff::working_tree(&repo.git)
}
