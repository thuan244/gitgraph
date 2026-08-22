//! Times each stage of loading separately, to show where the wall clock goes.
//!
//!     cargo run --release -p gg-core --example stages -- /path/to/repo

use std::time::Instant;

use gg_core::git::log::{LogQuery, LogReader};
use gg_core::graph::GraphLayout;
use gg_core::history::{History, LoadOptions};
use gg_core::repo::Repo;
use gg_core::store::CommitStore;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let repo = Repo::discover(&path).expect("repository");

    let mut state = History::new();
    state.read_state(&repo).expect("state");
    let query =
        LogQuery { tips: state.tips(&LoadOptions::default()), limit: None, first_parent_only: false };

    // Stage 1: read git's bytes and do nothing else.
    let t = Instant::now();
    let mut first_field = None;
    let mut fields = 0usize;
    let mut bytes = 0usize;
    let args = query.args();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut stream = repo.git.stream(&argv).expect("spawn");
    stream
        .for_each_nul_field(|f| {
            first_field.get_or_insert_with(|| t.elapsed());
            fields += 1;
            bytes += f.len();
        })
        .expect("read");
    stream.finish().expect("git");
    let read_only = t.elapsed();

    // Stage 2: the same bytes, parsed into the store.
    let t = Instant::now();
    let mut store = CommitStore::new();
    let mut reader = LogReader::new();
    let mut first_commit = None;
    let mut stream = repo.git.stream(&argv).expect("spawn");
    stream
        .for_each_nul_field(|f| {
            if reader.feed(f, &mut store).is_some() {
                first_commit.get_or_insert_with(|| t.elapsed());
            }
        })
        .expect("read");
    stream.finish().expect("git");
    let parsed = t.elapsed();

    // Stage 3: the same again, plus graph layout.
    let t = Instant::now();
    let mut store2 = CommitStore::new();
    let mut reader2 = LogReader::new();
    let mut layout = GraphLayout::new();
    let mut parents = Vec::new();
    let mut stream = repo.git.stream(&argv).expect("spawn");
    stream
        .for_each_nul_field(|f| {
            if let Some(id) = reader2.feed(f, &mut store2) {
                parents.clear();
                parents.extend_from_slice(store2.parents(id));
                layout.push(id, &parents, false);
            }
        })
        .expect("read");
    stream.finish().expect("git");
    let laid_out = t.elapsed();

    println!("fields            {fields}  ({} MB)", bytes / 1_048_576);
    println!("commits           {}", store.len());
    println!("max lanes         {}", layout.max_width());
    println!();
    println!("first field at    {:?}", first_field.unwrap_or_default());
    println!("first commit at   {:?}", first_commit.unwrap_or_default());
    println!();
    println!("1. read only      {read_only:?}");
    println!("2. + parse        {parsed:?}   (parse costs {:?})", parsed.saturating_sub(read_only));
    println!("3. + layout       {laid_out:?}   (layout costs {:?})", laid_out.saturating_sub(parsed));
    println!();
    println!("store heap        {:.1} MB", store.heap_bytes() as f64 / 1_048_576.0);
    println!("layout heap       {:.1} MB", layout.heap_bytes() as f64 / 1_048_576.0);
}
