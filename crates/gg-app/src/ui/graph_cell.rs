//! The widget that draws one row of the graph.
//!
//! Each row paints only its own vertical slice: the lines crossing it, the edges
//! bending into or out of its vertex, and the vertex itself. Nothing here needs
//! to know about the rows above or below, which is what lets the list virtualise
//! — a repository with half a million commits draws exactly the forty rows on
//! screen.

use std::cell::RefCell;

use gg_core::graph::EdgeKind;
// adw's prelude re-exports gtk's, so widget methods come in with it.
use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk};

use crate::model::RowObject;
use crate::palette;

/// Horizontal distance between lane centres.
pub const LANE_WIDTH: f32 = 14.0;
const LANE_INSET: f32 = 4.0;
const LINE_WIDTH: f32 = 2.0;
const VERTEX_RADIUS: f32 = 4.0;
/// How far along the vertical run each control point sits. Exactly half gives
/// the roundest curve that still leaves and arrives travelling straight up and
/// down; lowering it would flatten the middle and sharpen the ends.
const BEND: f32 = 0.5;
/// A history can genuinely reach hundreds of concurrent lanes. Drawing them all
/// would make the column wider than the window and the rest of the row
/// unreachable, so the graph stops here and the column stays resizable.
pub const MAX_DRAWN_LANES: u16 = 24;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct GraphCell {
        pub row: RefCell<Option<RowObject>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GraphCell {
        const NAME: &'static str = "NwggGraphCell";
        type Type = super::GraphCell;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for GraphCell {}

    impl WidgetImpl for GraphCell {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Horizontal => {
                    let lanes = self
                        .row
                        .borrow()
                        .as_ref()
                        .map(|r| r.history().layout.max_width())
                        .unwrap_or(1)
                        .clamp(1, MAX_DRAWN_LANES);
                    let w = (LANE_INSET * 2.0 + lanes as f32 * LANE_WIDTH).ceil() as i32;
                    (w, w, -1, -1)
                }
                _ => (22, 22, -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(row_obj) = self.row.borrow().clone() else { return };
            let history = row_obj.history();
            let index = row_obj.row();
            if index >= history.row_count() {
                return;
            }
            let row = history.layout.row(index);
            // Work HEAD cannot reach is drawn faintly, so the line you are
            // actually on stands out without having to trace it. Each lane
            // carries its own answer: a branch crossing a row that is on the
            // line is still not on the line.
            let vertex_on_line = row.is_on_line();

            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            let cy = h / 2.0;
            let dark = adw::StyleManager::default().is_dark();
            let stroke = gsk::Stroke::new(LINE_WIDTH);

            let x = |lane: u16| LANE_INSET + lane as f32 * LANE_WIDTH + LANE_WIDTH / 2.0;
            let visible = |px: f32| px <= w;

            // Lines that pass this row by, drawn first so vertices sit on top.
            for (lane, on_line) in history.layout.crossing_lanes(&row) {
                let px = x(lane);
                if !visible(px) {
                    continue;
                }
                let builder = gsk::PathBuilder::new();
                builder.move_to(px, 0.0);
                builder.line_to(px, h);
                snapshot.append_stroke(
                    &builder.to_path(),
                    &stroke,
                    &palette::lane_on_line(gg_core::graph::lane_color(lane), dark, on_line),
                );
            }

            let vx = x(row.vertex_lane);
            let vertex_color = palette::lane_on_line(row.vertex_color(), dark, vertex_on_line);

            // The line continuing straight through this commit's own column.
            if visible(vx) && (row.has_line_above() || row.has_line_below()) {
                let builder = gsk::PathBuilder::new();
                let top = if row.has_line_above() { 0.0 } else { cy };
                let bottom = if row.has_line_below() { h } else { cy };
                builder.move_to(vx, top);
                builder.line_to(vx, bottom);
                snapshot.append_stroke(&builder.to_path(), &stroke, &vertex_color);
            }

            // Edges that bend, i.e. a branch converging on this commit or a
            // merge reaching sideways for another parent.
            for edge in history.layout.edges_of(&row) {
                let ex = x(edge.lane);
                if !visible(ex) && !visible(vx) {
                    continue;
                }
                let builder = gsk::PathBuilder::new();
                // A symmetric cubic: both control points sit at the midpoint of
                // the vertical run, one under each end. That makes the curve
                // leave its lane vertically, arrive at the vertex vertically,
                // and stay monotonic in between.
                //
                // The earlier version put them at 0.6 and 0.4, so the control
                // polygon went down, back up, then down again — which is what
                // produced the visible kink at every bend.
                match edge.kind {
                    EdgeKind::In => {
                        let mid = cy * BEND;
                        builder.move_to(ex, 0.0);
                        builder.cubic_to(ex, mid, vx, cy - mid, vx, cy);
                    }
                    EdgeKind::Out => {
                        let span = h - cy;
                        let mid = span * BEND;
                        builder.move_to(vx, cy);
                        builder.cubic_to(vx, cy + mid, ex, h - mid, ex, h);
                    }
                }
                snapshot.append_stroke(
                    &builder.to_path(),
                    &stroke,
                    &palette::lane_on_line(edge.color(), dark, edge.is_on_line()),
                );
            }

            if !visible(vx) {
                return;
            }
            // Every commit is the same filled dot. Merges are not singled out
            // with a ring, because a ring is what marks the rows that are *not*
            // commits — uncommitted changes and stashes — and having two kinds
            // of ring made those unreadable.
            let radius = VERTEX_RADIUS;
            let centre = graphene::Point::new(vx, cy);
            let builder = gsk::PathBuilder::new();
            builder.add_circle(&centre, radius);
            let path = builder.to_path();

            if row.is_hollow() {
                // Uncommitted changes and stashes are outlines: they are states,
                // not commits on a branch.
                snapshot.append_fill(&path, gsk::FillRule::Winding, &palette::surface(dark));
                snapshot.append_stroke(&path, &gsk::Stroke::new(LINE_WIDTH), &vertex_color);
            } else {
                snapshot.append_fill(&path, gsk::FillRule::Winding, &vertex_color);
            }
        }
    }
}

glib::wrapper! {
    pub struct GraphCell(ObjectSubclass<imp::GraphCell>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for GraphCell {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl GraphCell {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_row(&self, row: Option<RowObject>) {
        self.imp().row.replace(row);
        self.queue_resize();
        self.queue_draw();
    }
}
