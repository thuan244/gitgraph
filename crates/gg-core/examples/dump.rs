//! Renders a repository's graph as text, and reports what loading it cost.
//!
//! This is the verification harness for the layout: its output is meant to be
//! read next to `git log --graph --oneline --all`. It also prints timing and
//! memory, which is the number that decides whether this application is worth
//! running instead of the editor extension it replaces.
//!
//!     cargo run --release -p gg-core --example dump -- /path/to/repo [rows]

use std::time::Instant;

use gg_core::graph::{EdgeKind, GraphLayout, Row};
use gg_core::history::{History, LoadOptions, RowKind};
use gg_core::repo::Repo;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap_or_else(|| ".".into());
    let show: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(40);

    let started = Instant::now();
    let repo = match Repo::discover(&path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    let mut history = History::new();
    if let Err(e) = history.read_state(&repo) {
        eprintln!("{e}");
        std::process::exit(1);
    }
    let state_done = started.elapsed();

    let mut first_batch = None;
    let walk_started = Instant::now();
    if let Err(e) = history.walk(&repo, &LoadOptions::default(), 256, |_rows| {
        first_batch.get_or_insert_with(|| walk_started.elapsed());
        true
    }) {
        eprintln!("{e}");
        std::process::exit(1);
    }
    let total = started.elapsed();

    for row in 0..history.row_count().min(show) {
        println!("{}", render_row(&history, row));
    }
    if history.row_count() > show {
        println!("... {} more rows", history.row_count() - show);
    }

    let rows = history.row_count();
    let heap = history.heap_bytes();
    println!();
    println!("repository   {}", repo.work_tree.display());
    println!("rows         {rows}");
    println!("lanes (max)  {}", history.layout.max_width());
    println!("refs         {}", history.refs.len());
    println!("people       {}", history.store.people().len());
    println!("state read   {:?}", state_done);
    println!(
        "first rows   {:?}",
        first_batch.unwrap_or_default()
    );
    println!("total load   {:?}", total);
    println!(
        "heap         {:.1} MB  ({} bytes/row)",
        heap as f64 / 1_048_576.0,
        heap.checked_div(rows).unwrap_or(0)
    );
    if let Some(rss) = rss_bytes() {
        println!("process rss  {:.1} MB", rss as f64 / 1_048_576.0);
    }
}

/// One text line per row, lanes two columns apart, in the spirit of
/// `git log --graph`.
fn render_row(history: &History, row: usize) -> String {
    let r = history.layout.row(row);
    let meta = history.meta[row];
    let width = history.layout.max_width() as usize;
    let mut line = vec![b' '; width * 2];

    let put = |line: &mut Vec<u8>, lane: u16, c: u8| {
        let col = lane as usize * 2;
        if col < line.len() {
            line[col] = c;
        }
    };

    for (lane, on_line) in history.layout.crossing_lanes(&r) {
        // Lower case marks a line HEAD cannot reach, which is how the text dump
        // shows what the window draws faintly.
        put(&mut line, lane, if on_line { b'|' } else { b':' });
    }
    if r.has_line_above() || r.has_line_below() {
        put(&mut line, r.vertex_lane, b'|');
    }
    for e in history.layout.edges_of(&r) {
        let col = e.lane as usize * 2;
        // Bending edges lean towards the vertex.
        let ch = match e.kind {
            EdgeKind::In => {
                if e.lane > r.vertex_lane { b'/' } else { b'\\' }
            }
            EdgeKind::Out => {
                if e.lane > r.vertex_lane { b'\\' } else { b'/' }
            }
        };
        // A column can both receive a line and start one on the same row, where
        // one ends at the vertex and another leaves it. `X` keeps the text dump
        // honest about what the real renderer will draw there.
        if col < line.len() && line[col] != b' ' && line[col] != ch {
            line[col] = b'X';
        } else {
            put(&mut line, e.lane, ch);
        }
    }
    put(&mut line, r.vertex_lane, vertex_char(&r));

    let graph = String::from_utf8_lossy(&line).into_owned();
    let (hash, subject) = match meta.kind {
        RowKind::Uncommitted => ("·······".to_string(), "Uncommitted changes".to_string()),
        RowKind::Stash(i) => (
            history.store.oid(meta.id).short(7),
            history.stashes.get(i as usize).map(|s| s.message.clone()).unwrap_or_default(),
        ),
        RowKind::Commit => {
            (history.store.oid(meta.id).short(7), history.store.subject(meta.id).to_string())
        }
    };

    let mut labels = String::new();
    for r in history.labels_of(row) {
        labels.push_str(&format!("[{}] ", r.short_name));
    }
    format!("{graph}  {hash}  {labels}{subject}")
}

fn vertex_char(r: &Row) -> u8 {
    match (r.is_hollow(), r.is_merge(), r.is_on_line()) {
        (true, _, _) => b'o',
        (_, true, true) => b'M',
        (_, true, false) => b'm',
        (_, false, true) => b'*',
        (_, false, false) => b'.',
    }
}

/// Peak resident size, straight from the kernel.
fn rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kb: u64 = rest.trim().trim_end_matches(" kB").trim().parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

// Keeps the unused-import lint quiet when the renderer changes shape.
#[allow(dead_code)]
fn _assert_types(_: &GraphLayout) {}
