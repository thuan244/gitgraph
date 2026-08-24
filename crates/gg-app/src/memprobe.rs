//! Memory diagnostics, compiled only under `--features memprobe`.
//!
//! Resident memory growing does not by itself mean anything is leaking. glibc
//! serves small allocations from a heap it grows with `brk` and can only shrink
//! from the top, so a long-lived process that frees everything can still hold
//! the pages. Telling that apart from a genuine leak needs two numbers, not
//! one: how many bytes Rust believes are live, and how many bytes the allocator
//! is holding. This module reports both.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static LIVE: AtomicUsize = AtomicUsize::new(0);
/// How many row objects the model has been asked to build.
pub static ITEMS: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// The system allocator, plus a running total of what has not been freed.
pub struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            bump(l.size() as isize);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            bump(l.size() as isize);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        bump(-(l.size() as isize));
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            bump(new as isize - l.size() as isize);
        }
        q
    }
}

fn bump(delta: isize) {
    let now = if delta >= 0 {
        LIVE.fetch_add(delta as usize, Relaxed) + delta as usize
    } else {
        LIVE.fetch_sub(-delta as usize, Relaxed) - (-delta) as usize
    };
    PEAK.fetch_max(now, Relaxed);
}

/// glibc's `mallinfo2`, whose fields are all `size_t` since glibc 2.33.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct MallInfo2 {
    arena: usize,
    ordblks: usize,
    smblks: usize,
    hblks: usize,
    hblkhd: usize,
    usmblks: usize,
    fsmblks: usize,
    /// Bytes handed out and not yet freed.
    uordblks: usize,
    /// Bytes free but still held by the allocator.
    fordblks: usize,
    keepcost: usize,
}

#[cfg(target_env = "gnu")]
fn mallinfo() -> MallInfo2 {
    unsafe extern "C" {
        fn mallinfo2() -> MallInfo2;
    }
    unsafe { mallinfo2() }
}

#[cfg(not(target_env = "gnu"))]
fn mallinfo() -> MallInfo2 {
    MallInfo2::default()
}

fn rss_bytes() -> usize {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmRSS:"))
                .and_then(|v| v.split_whitespace().next().map(str::to_string))
        })
        .and_then(|kb| kb.parse::<usize>().ok())
        .map_or(0, |kb| kb * 1024)
}

/// Ask glibc to hand back whatever it can, so the next report separates
/// "cannot be returned" from "has not been returned yet".
pub fn trim() {
    #[cfg(target_env = "gnu")]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        unsafe { malloc_trim(0) };
    }
}

/// One line per sample, in a shape that is easy to paste into a plot.
pub fn report(tag: &str) {
    const MB: f64 = 1_048_576.0;
    let m = mallinfo();
    eprintln!(
        "memprobe {tag}\titems={}\trust_live={:.1}MB\trust_peak={:.1}MB\tglibc_inuse={:.1}MB\t\
         glibc_free={:.1}MB\tarena={:.1}MB\tmmap={:.1}MB\trss={:.1}MB",
        ITEMS.load(Relaxed),
        LIVE.load(Relaxed) as f64 / MB,
        PEAK.load(Relaxed) as f64 / MB,
        m.uordblks as f64 / MB,
        m.fordblks as f64 / MB,
        m.arena as f64 / MB,
        m.hblkhd as f64 / MB,
        rss_bytes() as f64 / MB,
    );
}
