//! Commit-graph layout: turns a stream of commits into per-row drawing
//! instructions.
//!
//! # Model
//!
//! Rows are ordered newest-first, exactly as `git log` emits them, so a commit
//! always appears *above* its parents and every edge points downwards.
//!
//! The layout keeps a set of *lanes* (vertical columns). A lane is "expecting" a
//! particular commit: it is the line drawn on behalf of a commit already placed
//! above that is still waiting for that parent to appear. When the expected
//! commit shows up, the lane connects into it.
//!
//! # Why it is streaming
//!
//! [`GraphLayout::push`] only ever looks at the current lane set, never at
//! future commits. That lets the UI lay out and display the first screenful
//! while `git log` is still writing, which is what makes the window feel instant
//! on a repository with hundreds of thousands of commits.
//!
//! # What a row stores, and why so little
//!
//! Most lines on any given row are just passing through, and on a busy
//! repository there can be hundreds of them at once — git's own history reaches
//! 280 concurrent lanes. Storing one record per passing line costs
//! `rows × lanes`, which measured at 65 MB for 85 000 commits: more than the
//! rest of the application put together.
//!
//! So a row keeps only what is specific to it — its vertex, and the few edges
//! that *bend* into or out of that vertex — while the lines merely crossing the
//! row are a bitmap, one bit per lane. That is 16 bytes plus a handful, and it
//! brought the same history down to about 3 MB.
//!
//! # Two deliberate design choices
//!
//! * **No lane compaction.** A freed lane is reused, but a lane that is still
//!   active is never shifted sideways. Compaction would give a narrower graph at
//!   the price of lines that wobble as you scroll, and legibility is the whole
//!   point of this application.
//! * **Colour is the lane index.** Because a line never changes column, keying
//!   colour off the column gives each line one stable colour for its whole
//!   length — the property that matters — while costing nothing to store and
//!   guaranteeing that neighbouring lanes never collide.

use crate::store::CommitId;

/// Number of distinct colours the renderer must supply.
pub const PALETTE_LEN: u16 = 10;

/// Palette slot for a lane. Adjacent lanes are always distinguishable, and a
/// line keeps one colour for its whole length because it never changes lane.
pub fn lane_color(lane: u16) -> u8 {
    (lane % PALETTE_LEN) as u8
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum EdgeKind {
    /// Arrives at the vertex from the top of `lane`: a line ending here.
    In,
    /// Leaves the vertex towards the bottom of `lane`: a line starting here.
    Out,
}

/// An edge that bends, i.e. connects the vertex to a *different* column.
/// Straight continuations through the vertex's own column are flags instead.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(C)]
pub struct Edge {
    pub lane: u16,
    pub kind: EdgeKind,
    /// Bit 0: the line this edge belongs to is on HEAD's line.
    flags: u8,
}

impl Edge {
    pub fn color(&self) -> u8 {
        lane_color(self.lane)
    }

    pub fn is_on_line(&self) -> bool {
        self.flags & 1 != 0
    }
}

const _: () = assert!(size_of::<Edge>() == 4);

pub const FLAG_MERGE: u8 = 1 << 0;
/// Drawn as an outline rather than filled: the uncommitted-changes row and
/// stash entries.
pub const FLAG_HOLLOW: u8 = 1 << 1;
/// A line continues into the vertex from directly above, in the same column.
pub const FLAG_IN_STRAIGHT: u8 = 1 << 2;
/// A line continues out of the vertex to directly below, in the same column.
pub const FLAG_OUT_STRAIGHT: u8 = 1 << 3;
/// This commit is HEAD or one of its ancestors.
pub const FLAG_ON_LINE: u8 = 1 << 4;

/// Fixed-size description of one row. Bending edges and the pass-through bitmap
/// live in shared arenas.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct Row {
    edge_off: u32,
    bits_off: u32,
    pub vertex_lane: u16,
    /// Lanes this row occupies: highest lane index touched, plus one.
    pub width: u16,
    edge_len: u8,
    pub flags: u8,
}

const _: () = assert!(size_of::<Row>() == 16);

impl Row {
    pub fn is_merge(&self) -> bool {
        self.flags & FLAG_MERGE != 0
    }

    pub fn is_hollow(&self) -> bool {
        self.flags & FLAG_HOLLOW != 0
    }

    pub fn has_line_above(&self) -> bool {
        self.flags & FLAG_IN_STRAIGHT != 0
    }

    pub fn has_line_below(&self) -> bool {
        self.flags & FLAG_OUT_STRAIGHT != 0
    }

    pub fn vertex_color(&self) -> u8 {
        lane_color(self.vertex_lane)
    }

    /// Whether this commit is on the line HEAD is on.
    pub fn is_on_line(&self) -> bool {
        self.flags & FLAG_ON_LINE != 0
    }

    fn words(&self) -> usize {
        self.width.div_ceil(64) as usize
    }
}

/// Free lanes park this; no real [`CommitId`] can reach it.
const FREE: u32 = u32::MAX;

/// Incremental layout engine. Feed it commits in `git log` order.
#[derive(Default)]
pub struct GraphLayout {
    rows: Vec<Row>,
    edges: Vec<Edge>,
    /// One bit per lane per row: set when a line crosses the row in that column
    /// without touching the vertex.
    bits: Vec<u64>,
    /// Which commit each column is waiting for. `FREE` when unoccupied.
    lanes: Vec<u32>,
    /// Whether each column's line leads to a commit HEAD can reach. Parallel to
    /// `lanes`, because fading a whole row would draw other branches solid
    /// wherever they happen to cross a row that is on the line.
    lanes_on_line: Vec<bool>,
    /// Commits HEAD can reach, by id. Empty until [`set_reachable`] is called,
    /// in which case nothing is faded.
    reachable: Vec<u64>,
    /// One bit per lane per row: set when that crossing is on HEAD's line.
    on_line_bits: Vec<u64>,
    /// Reused between rows so a busy history costs no allocations.
    crossing: Vec<u16>,
    /// Parallel to `crossing`.
    crossing_on_line: Vec<bool>,
    /// Columns released by lines converging on the row being built. Reusing one
    /// of these for a line *leaving* the same vertex would draw the incoming and
    /// the outgoing line in the same column and — since colour is the column —
    /// in the same colour, reading as one line detouring around the commit
    /// rather than one ending and another starting.
    freed_here: Vec<u16>,
    max_width: u16,
}

impl GraphLayout {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reserve(&mut self, rows: usize) {
        self.rows.reserve(rows);
        self.edges.reserve(rows / 2);
        self.bits.reserve(rows);
        self.on_line_bits.reserve(rows);
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Widest row produced so far, in lanes. Sizes the graph column.
    pub fn max_width(&self) -> u16 {
        self.max_width
    }

    pub fn row(&self, index: usize) -> Row {
        self.rows[index]
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Edges that bend into or out of this row's vertex.
    pub fn edges_of(&self, row: &Row) -> &[Edge] {
        let off = row.edge_off as usize;
        &self.edges[off..off + row.edge_len as usize]
    }

    /// Columns in which a line crosses this row without touching its vertex,
    /// each with whether that line is on HEAD's line.
    pub fn crossing_lanes(&self, row: &Row) -> impl Iterator<Item = (u16, bool)> + '_ {
        let off = row.bits_off as usize;
        let words = row.words();
        let crossings = &self.bits[off..off + words];
        let on_line = &self.on_line_bits[off..off + words];
        crossings.iter().enumerate().flat_map(move |(w, &word)| {
            let marks = on_line[w];
            BitIter { word }.map(move |b| ((w * 64 + b as usize) as u16, marks & (1u64 << b) != 0))
        })
    }

    /// Mark a row as being on HEAD's line after the fact.
    ///
    /// Only the pending-changes row needs this: it is not a commit, so
    /// reachability has nothing to say about it, but it sits on top of HEAD and
    /// belongs to the same line.
    pub fn force_on_line(&mut self, row: usize) {
        if let Some(entry) = self.rows.get_mut(row) {
            entry.flags |= FLAG_ON_LINE;
        }
    }

    /// Tell the layout which commits HEAD can reach, before the walk starts.
    ///
    /// Without this every line is drawn solid, which is the right fallback: a
    /// graph faded everywhere says less than one faded nowhere.
    pub fn set_reachable(&mut self, reachable: Vec<u64>) {
        self.reachable = reachable;
    }

    fn is_reachable(&self, id: u32) -> bool {
        if self.reachable.is_empty() {
            return true;
        }
        let index = id as usize;
        self.reachable.get(index / 64).is_some_and(|w| w & (1u64 << (index % 64)) != 0)
    }

    pub fn heap_bytes(&self) -> usize {
        self.rows.capacity() * size_of::<Row>()
            + self.edges.capacity() * size_of::<Edge>()
            + self.bits.capacity() * size_of::<u64>()
            + self.on_line_bits.capacity() * size_of::<u64>()
            + self.reachable.capacity() * size_of::<u64>()
            + self.lanes.capacity() * size_of::<u32>()
            + self.lanes_on_line.capacity() * size_of::<bool>()
            + self.crossing.capacity() * size_of::<u16>()
    }

    /// Place one commit and record how to draw its row. Returns the row index.
    ///
    /// `parents` may be truncated by the caller: a stash commit carries an index
    /// commit and an untracked-files commit as extra parents, and drawing those
    /// adds nothing but noise, so the history layer passes only the base parent.
    pub fn push(&mut self, id: CommitId, parents: &[CommitId], hollow: bool) -> usize {
        let edge_off = self.edges.len() as u32;
        let mut flags = 0u8;
        let mut width = 0u16;
        self.freed_here.clear();

        // 1. Which columns were waiting for this commit? The first one becomes
        //    this commit's own; every further one is a separate line converging
        //    here, which ends at the vertex and frees its column.
        let mut first_hit: Option<usize> = None;
        for i in 0..self.lanes.len() {
            if self.lanes[i] != id.0 {
                continue;
            }
            match first_hit {
                None => first_hit = Some(i),
                Some(_) => {
                    // The arriving line keeps whatever it was; it does not
                    // become part of HEAD's line just by ending on a commit
                    // that is.
                    let flags = u8::from(self.lanes_on_line[i]);
                    self.edges.push(Edge { lane: i as u16, kind: EdgeKind::In, flags });
                    width = width.max(i as u16 + 1);
                    self.lanes[i] = FREE;
                    self.lanes_on_line[i] = false;
                    self.freed_here.push(i as u16);
                }
            }
        }

        // 2. Snapshot the lines merely passing by. Taken before any column is
        //    claimed below, so a column this very commit starts a line in is
        //    never also drawn as a crossing.
        self.crossing.clear();
        self.crossing_on_line.clear();
        for i in 0..self.lanes.len() {
            if Some(i) != first_hit && self.lanes[i] != FREE {
                self.crossing.push(i as u16);
                self.crossing_on_line.push(self.lanes_on_line[i]);
                width = width.max(i as u16 + 1);
            }
        }

        // 3. Settle on this commit's own column.
        let my_lane = match first_hit {
            Some(i) => {
                flags |= FLAG_IN_STRAIGHT;
                i
            }
            // Nothing was waiting for it, so this commit is a tip and a new line
            // starts here.
            None => self.free_lane(),
        };
        width = width.max(my_lane as u16 + 1);

        // 4. The first parent inherits the column. The others either join a line
        //    already heading for them or start one of their own.
        let vertex_on_line = self.is_reachable(id.0);
        if let Some(&first) = parents.first() {
            self.lanes[my_lane] = first.0;
            self.lanes_on_line[my_lane] = self.is_reachable(first.0);
            flags |= FLAG_OUT_STRAIGHT;
        } else {
            // Root commit: the line stops here.
            self.lanes[my_lane] = FREE;
            self.lanes_on_line[my_lane] = false;
        }

        for &parent in parents.iter().skip(1) {
            let on_line = self.is_reachable(parent.0);
            let lane = match self.lanes.iter().position(|&l| l == parent.0) {
                Some(j) => j,
                None => {
                    let j = self.free_lane_avoiding_this_row();
                    self.lanes[j] = parent.0;
                    j
                }
            };
            self.lanes_on_line[lane] = on_line;
            self.edges.push(Edge {
                lane: lane as u16,
                kind: EdgeKind::Out,
                flags: u8::from(on_line),
            });
            width = width.max(lane as u16 + 1);
        }

        while matches!(self.lanes.last(), Some(&l) if l == FREE) {
            self.lanes.pop();
            self.lanes_on_line.pop();
        }

        // 5. Commit the crossing bitmap now that the row's width is settled.
        let bits_off = self.bits.len() as u32;
        let words = width.div_ceil(64) as usize;
        self.bits.resize(bits_off as usize + words, 0);
        self.on_line_bits.resize(bits_off as usize + words, 0);
        for (position, &lane) in self.crossing.iter().enumerate() {
            let w = bits_off as usize + lane as usize / 64;
            self.bits[w] |= 1u64 << (lane % 64);
            if self.crossing_on_line[position] {
                self.on_line_bits[w] |= 1u64 << (lane % 64);
            }
        }

        self.max_width = self.max_width.max(width);
        if parents.len() > 1 {
            flags |= FLAG_MERGE;
        }
        if hollow {
            flags |= FLAG_HOLLOW;
        }
        if vertex_on_line {
            flags |= FLAG_ON_LINE;
        }
        self.rows.push(Row {
            edge_off,
            bits_off,
            vertex_lane: my_lane as u16,
            width,
            edge_len: (self.edges.len() as u32 - edge_off) as u8,
            flags,
        });
        self.rows.len() - 1
    }

    /// Hand back the slack left by growing the arenas by doubling.
    pub fn shrink_to_fit(&mut self) {
        self.rows.shrink_to_fit();
        self.edges.shrink_to_fit();
        self.bits.shrink_to_fit();
        self.on_line_bits.shrink_to_fit();
        self.reachable.shrink_to_fit();
        self.lanes.shrink_to_fit();
        self.lanes_on_line.shrink_to_fit();
        self.crossing.shrink_to_fit();
        self.crossing_on_line.shrink_to_fit();
    }

    /// Leftmost unused column, growing the set only when every column is busy.
    /// The slot is left free; callers assign it immediately.
    fn free_lane(&mut self) -> usize {
        match self.lanes.iter().position(|&l| l == FREE) {
            Some(i) => i,
            None => {
                self.lanes.push(FREE);
                self.lanes_on_line.push(false);
                self.lanes.len() - 1
            }
        }
    }

    /// As [`free_lane`], but never hands back a column that a line released on
    /// this very row, so an arrival and a departure at the same vertex stay
    /// visually distinct.
    fn free_lane_avoiding_this_row(&mut self) -> usize {
        let candidate = self
            .lanes
            .iter()
            .position(|&l| l == FREE)
            .filter(|i| !self.freed_here.contains(&(*i as u16)));
        match candidate {
            Some(i) => i,
            None => {
                // Every free column is spoken for; take the next one along.
                let mut i = self.lanes.len();
                while self.freed_here.contains(&(i as u16)) {
                    i += 1;
                }
                if self.lanes.len() <= i {
                    self.lanes.resize(i + 1, FREE);
                    self.lanes_on_line.resize(i + 1, false);
                }
                i
            }
        }
    }
}

/// Yields the index of each set bit, lowest first.
struct BitIter {
    word: u64,
}

impl Iterator for BitIter {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        if self.word == 0 {
            return None;
        }
        let b = self.word.trailing_zeros();
        self.word &= self.word - 1;
        Some(b)
    }
}
