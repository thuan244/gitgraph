//! A very small settings file.
//!
//! Deliberately not GSettings: that would mean compiling and installing a schema
//! before the application can even start, which is a lot of ceremony for a
//! handful of values. This is `key=value`, one per line, under
//! `$XDG_CONFIG_HOME/nw-git-graph/config`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("nw-git-graph").join("config"))
}

fn read_all() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Some(path) = path() else { return map };
    let Ok(text) = std::fs::read_to_string(path) else { return map };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

pub fn get(key: &str) -> Option<String> {
    read_all().remove(key)
}

pub fn get_i32(key: &str) -> Option<i32> {
    get(key)?.parse().ok()
}

/// How many repositories the switcher remembers.
const RECENT_LIMIT: usize = 10;

/// Repositories opened before, most recent first.
///
/// Stored as numbered keys rather than one delimited line: a path may contain
/// almost any character, and picking a separator it cannot contain is harder
/// than not needing one.
pub fn recent_repositories() -> Vec<String> {
    let all = read_all();
    (0..RECENT_LIMIT).filter_map(|i| all.get(&format!("recent-{i}")).cloned()).collect()
}

/// Put `path` at the front of the list, dropping any earlier mention of it.
pub fn remember_repository(path: &str) {
    let mut recent = recent_repositories();
    recent.retain(|existing| existing != path);
    recent.insert(0, path.to_string());
    recent.truncate(RECENT_LIMIT);
    write_recent(&recent);
}

pub fn forget_repositories() {
    write_recent(&[]);
}

fn write_recent(paths: &[String]) {
    let Some(path) = path() else { return };
    let mut map = read_all();
    // Clear every slot first, or shortening the list would leave stale keys
    // behind at the end of it.
    for i in 0..RECENT_LIMIT {
        map.remove(&format!("recent-{i}"));
    }
    for (i, value) in paths.iter().enumerate() {
        map.insert(format!("recent-{i}"), value.clone());
    }
    write_all(&path, &map);
}

/// Rewrites the whole file. It is a few lines long; nothing here is hot.
pub fn set(key: &str, value: &str) {
    let Some(path) = path() else { return };
    let mut map = read_all();
    map.insert(key.to_string(), value.to_string());
    write_all(&path, &map);
}

fn write_all(path: &std::path::Path, map: &BTreeMap<String, String>) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Written via a temporary file so an interrupted save cannot leave a
    // truncated config behind.
    let tmp = path.with_extension("tmp");
    let Ok(mut file) = std::fs::File::create(&tmp) else { return };
    let _ = writeln!(file, "# nw-git-graph settings");
    for (k, v) in map {
        let _ = writeln!(file, "{k}={v}");
    }
    let _ = file.sync_all();
    drop(file);
    let _ = std::fs::rename(&tmp, path);
}
