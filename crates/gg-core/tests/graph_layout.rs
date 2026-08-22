//! Structural tests for the lane algorithm.
//!
//! Commits are given as `(id, parents)` in `git log` order — newest first — so
//! each fixture reads top to bottom exactly as it would be drawn.

use gg_core::graph::{Edge, EdgeKind, GraphLayout, lane_color};
use gg_core::store::CommitId;

fn build(spec: &[(u32, &[u32])]) -> GraphLayout {
    let mut layout = GraphLayout::new();
    for (id, parents) in spec {
        let parents: Vec<CommitId> = parents.iter().map(|p| CommitId(*p)).collect();
        layout.push(CommitId(*id), &parents, false);
    }
    layout
}

fn edges(layout: &GraphLayout, row: usize) -> Vec<Edge> {
    let r = layout.row(row);
    layout.edges_of(&r).to_vec()
}

fn crossings(layout: &GraphLayout, row: usize) -> Vec<u16> {
    let r = layout.row(row);
    layout.crossing_lanes(&r).map(|(lane, _)| lane).collect()
}

fn has_edge(layout: &GraphLayout, row: usize, kind: EdgeKind, lane: u16) -> bool {
    edges(layout, row).iter().any(|e| e.kind == kind && e.lane == lane)
}

/// The commonest case by far: every commit in one column.
#[test]
fn linear_history_stays_in_one_lane() {
    let layout = build(&[(0, &[1]), (1, &[2]), (2, &[])]);
    assert_eq!(layout.max_width(), 1);
    for row in 0..3 {
        let r = layout.row(row);
        assert_eq!(r.vertex_lane, 0);
        assert_eq!(r.width, 1);
        assert!(edges(&layout, row).is_empty(), "a straight line needs no bending edges");
        assert!(crossings(&layout, row).is_empty(), "nothing passes a single-lane row by");
    }
    // The newest commit has nothing above it; the root has nothing below.
    assert!(!layout.row(0).has_line_above());
    assert!(layout.row(0).has_line_below());
    assert!(layout.row(2).has_line_above());
    assert!(!layout.row(2).has_line_below(), "the root commit ends its line");
}

/// A merge, the branch it merged, and the commit they both descend from.
#[test]
fn diamond_opens_a_second_lane_and_closes_it() {
    //   M   merge of D and B
    //   |\
    //   D |
    //   | B
    //   |/
    //   C
    let layout = build(&[(0, &[1, 2]), (1, &[3]), (2, &[3]), (3, &[])]);
    assert_eq!(layout.max_width(), 2, "a single merge needs exactly two lanes");

    // The merge continues straight down its own column and bends into a fresh
    // one for its second parent.
    assert!(layout.row(0).is_merge());
    assert!(layout.row(0).has_line_below());
    assert!(has_edge(&layout, 0, EdgeKind::Out, 1));

    // Each side is a crossing on the row that does not belong to it.
    assert_eq!(crossings(&layout, 1), vec![1]);
    assert_eq!(crossings(&layout, 2), vec![0]);

    // Both lines arrive at the shared ancestor, freeing the second lane.
    let last = layout.row(3);
    assert_eq!(last.vertex_lane, 0, "the vertex sits in the leftmost arriving lane");
    assert!(last.has_line_above(), "one side continues straight in");
    assert!(has_edge(&layout, 3, EdgeKind::In, 1), "the other bends in from lane 1");
    assert!(!last.has_line_below(), "the shared ancestor is a root here");
}

/// Colour is the column, and a line never changes column, so a line keeps one
/// colour for its whole length while neighbours always differ.
#[test]
fn colours_are_stable_along_a_line_and_differ_between_neighbours() {
    let layout = build(&[(0, &[1, 2]), (1, &[3]), (2, &[3]), (3, &[])]);
    assert_ne!(
        layout.row(1).vertex_color(),
        layout.row(2).vertex_color(),
        "the two sides of a merge must not share a colour"
    );
    // The line through lane 0 keeps its colour from the merge down to the root.
    assert_eq!(layout.row(0).vertex_color(), layout.row(1).vertex_color());
    assert_eq!(layout.row(1).vertex_color(), layout.row(3).vertex_color());
    // Neighbouring columns are always distinguishable.
    for lane in 0..9u16 {
        assert_ne!(lane_color(lane), lane_color(lane + 1));
    }
}

/// A freed column is reused rather than left as a permanent gap.
#[test]
fn lanes_are_reused_once_free() {
    let layout = build(&[
        (0, &[1, 2]), // merge, opens lane 1
        (1, &[3]),
        (2, &[3]), // the lane 1 line
        (3, &[]),  // both converge; lane 1 goes free
        (4, &[]),  // unrelated root, should take a low lane again
    ]);
    assert_eq!(layout.row(4).vertex_lane, 0, "a new tip takes the leftmost free column");
    assert_eq!(layout.max_width(), 2, "the graph never got wider than the merge required");
}

/// An octopus merge opens one lane per extra parent.
#[test]
fn octopus_merge_opens_a_lane_per_parent() {
    let layout = build(&[(0, &[1, 2, 3]), (1, &[]), (2, &[]), (3, &[])]);
    let out: Vec<u16> =
        edges(&layout, 0).iter().filter(|e| e.kind == EdgeKind::Out).map(|e| e.lane).collect();
    assert_eq!(out, vec![1, 2], "the first parent goes straight down, the rest bend out");
    assert!(layout.row(0).has_line_below());
    assert_eq!(layout.max_width(), 3);
    assert!(layout.row(0).is_merge());
}

/// Two unrelated histories in one repository sit side by side.
#[test]
fn multiple_roots_coexist() {
    let layout = build(&[(0, &[1]), (2, &[3]), (1, &[]), (3, &[])]);
    assert_eq!(layout.row(0).vertex_lane, 0);
    assert_eq!(layout.row(1).vertex_lane, 1);
    assert_eq!(layout.row(2).vertex_lane, 0);
    assert_eq!(layout.row(3).vertex_lane, 1);
    assert_eq!(layout.max_width(), 2);
}

/// Two merges that cross, each side having merged the other. The lane set must
/// not grow without bound.
#[test]
fn criss_cross_merges_stay_narrow() {
    let layout = build(&[(0, &[2, 3]), (1, &[3, 2]), (2, &[4]), (3, &[4]), (4, &[])]);
    assert!(layout.max_width() <= 3, "criss-cross fitted in {} lanes", layout.max_width());
    let last = layout.row(4);
    assert!(last.has_line_above());
    assert!(
        edges(&layout, 4).iter().any(|e| e.kind == EdgeKind::In),
        "the common ancestor collects the surviving lines"
    );
}

/// A merge whose second parent is already expected joins that line instead of
/// opening a redundant one.
#[test]
fn second_parent_joins_an_existing_line() {
    let layout = build(&[
        (0, &[9]), // tip T -> P, takes lane 0
        (1, &[2, 9]),
        (2, &[]),
        (9, &[]),
    ]);
    assert!(
        has_edge(&layout, 1, EdgeKind::Out, 0),
        "the merge reuses the lane already heading for P: {:?}",
        edges(&layout, 1)
    );
    assert_eq!(layout.max_width(), 2, "no third lane was needed");
}

/// A row's crossing bitmap must name exactly the lines that neither start,
/// end, nor pass through its vertex.
#[test]
fn crossings_exclude_the_vertex_lane() {
    let layout = build(&[(0, &[1, 2]), (1, &[3]), (2, &[3]), (3, &[])]);
    for row in 0..layout.len() {
        let r = layout.row(row);
        assert!(
            !crossings(&layout, row).contains(&r.vertex_lane),
            "row {row} drew a crossing through its own vertex"
        );
    }
}

/// Every lane a row names must be inside the width it declared, or the renderer
/// would draw outside the column it sized for.
#[test]
fn nothing_exceeds_declared_width() {
    let layout = build(&[(0, &[1, 2, 3]), (1, &[4]), (2, &[4, 5]), (3, &[5]), (4, &[]), (5, &[])]);
    for row in 0..layout.len() {
        let r = layout.row(row);
        assert!(r.vertex_lane < r.width, "row {row}: vertex outside width");
        assert!(r.width <= layout.max_width());
        for e in layout.edges_of(&r) {
            assert!(e.lane < r.width, "row {row}: edge lane {} >= width {}", e.lane, r.width);
        }
        for (lane, _) in layout.crossing_lanes(&r) {
            assert!(lane < r.width, "row {row}: crossing lane {lane} >= width {}", r.width);
        }
    }
}

/// The bitmap must survive lane indices past the first 64-bit word.
#[test]
fn wide_graphs_cross_word_boundaries() {
    // One commit merging 200 parents opens 200 lanes; the next row then has to
    // report all of them as crossings.
    let parents: Vec<u32> = (1..=200).collect();
    let mut spec: Vec<(u32, &[u32])> = vec![(0, &parents)];
    // Resolve the first parent so the following row still shows the other 199.
    spec.push((1, &[]));
    let layout = build(&spec);
    assert_eq!(layout.max_width(), 200);
    let crossing = crossings(&layout, 1);
    assert_eq!(crossing.len(), 199, "every other open lane crosses this row");
    assert!(crossing.contains(&199), "a lane past the fourth word was reported");
}
