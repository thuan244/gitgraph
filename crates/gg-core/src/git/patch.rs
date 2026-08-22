//! Parsing a unified diff into something a view can render.
//!
//! GtkSourceView ships a `diff` language that colours a patch as text, but that
//! only ever gets us a wall of `+`/`-` lines. Parsing it ourselves gives real
//! line numbers on both sides, lets each line be tagged rather than prefixed,
//! and is what makes a side-by-side view possible at all.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    /// git's `\ No newline at end of file` marker.
    NoNewline,
}

#[derive(Clone, Debug)]
pub struct PatchLine {
    pub kind: LineKind,
    pub text: String,
    /// Line number on the pre-image side, when this line exists there.
    pub old_no: Option<u32>,
    /// Line number on the post-image side, when this line exists there.
    pub new_no: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Hunk {
    /// The `@@ ... @@` line, including any trailing section heading.
    pub header: String,
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<PatchLine>,
}

#[derive(Clone, Debug, Default)]
pub struct FilePatch {
    /// The lines from `diff --git` up to the first hunk, kept verbatim.
    ///
    /// Rebuilding them would mean re-deriving new-file, deleted-file, mode and
    /// rename headers correctly; keeping git's own is both shorter and right.
    pub raw_header: Vec<String>,
    pub old_path: String,
    pub new_path: String,
    pub hunks: Vec<Hunk>,
    /// git refused to diff it; there are no hunks to show.
    pub binary: bool,
    /// Mode changes and similar, kept so the view can mention them.
    pub extended: Vec<String>,
}

impl FilePatch {
    pub fn is_rename(&self) -> bool {
        !self.old_path.is_empty() && self.old_path != self.new_path
    }

    pub fn added_lines(&self) -> usize {
        self.count(LineKind::Added)
    }

    pub fn removed_lines(&self) -> usize {
        self.count(LineKind::Removed)
    }

    fn count(&self, kind: LineKind) -> usize {
        self.hunks.iter().flat_map(|h| &h.lines).filter(|l| l.kind == kind).count()
    }
}

/// Parse the output of `git diff`.
///
/// Only ever fed git's own output, so this is forgiving rather than strict: an
/// unrecognised line is skipped instead of failing the whole view.
pub fn parse(text: &str) -> Vec<FilePatch> {
    let mut files: Vec<FilePatch> = Vec::new();
    let mut current: Option<FilePatch> = None;
    let mut old_no = 0u32;
    let mut new_no = 0u32;

    // Only the *final* newline is an artifact of the format; splitting without
    // trimming it would invent an extra blank context line at the end of every
    // patch and push every line number after it out by one. `str::lines` is not
    // used because it also strips a trailing `\r`, which belongs to the content
    // when the file has CRLF endings.
    let body = text.strip_suffix('\n').unwrap_or(text);
    for line in body.split('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(file) = current.take() {
                files.push(file);
            }
            let (old, new) = split_diff_header(rest);
            current = Some(FilePatch {
                raw_header: vec![line.to_string()],
                old_path: old,
                new_path: new,
                ..FilePatch::default()
            });
            continue;
        }
        let Some(file) = current.as_mut() else { continue };

        if line.starts_with("@@") {
            let (old_start, new_start) = parse_hunk_header(line);
            old_no = old_start;
            new_no = new_start;
            file.hunks.push(Hunk {
                header: line.to_string(),
                old_start,
                new_start,
                lines: Vec::new(),
            });
            continue;
        }

        if file.hunks.is_empty() {
            // Still in the per-file preamble.
            file.raw_header.push(line.to_string());
            if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                file.binary = true;
            } else if let Some(p) = line.strip_prefix("--- ") {
                if p != "/dev/null" {
                    file.old_path = strip_prefix_marker(p);
                }
            } else if let Some(p) = line.strip_prefix("+++ ") {
                if p != "/dev/null" {
                    file.new_path = strip_prefix_marker(p);
                }
            } else if line.starts_with("old mode ")
                || line.starts_with("new mode ")
                || line.starts_with("similarity index ")
                || line.starts_with("rename from ")
                || line.starts_with("rename to ")
                || line.starts_with("copy from ")
                || line.starts_with("copy to ")
                || line.starts_with("deleted file mode ")
                || line.starts_with("new file mode ")
            {
                file.extended.push(line.to_string());
            }
            continue;
        }

        let hunk = file.hunks.last_mut().expect("just checked hunks is not empty");
        let mut bytes = line.bytes();
        match bytes.next() {
            Some(b' ') => {
                hunk.lines.push(PatchLine {
                    kind: LineKind::Context,
                    text: line[1..].to_string(),
                    old_no: Some(old_no),
                    new_no: Some(new_no),
                });
                old_no += 1;
                new_no += 1;
            }
            Some(b'+') => {
                hunk.lines.push(PatchLine {
                    kind: LineKind::Added,
                    text: line[1..].to_string(),
                    old_no: None,
                    new_no: Some(new_no),
                });
                new_no += 1;
            }
            Some(b'-') => {
                hunk.lines.push(PatchLine {
                    kind: LineKind::Removed,
                    text: line[1..].to_string(),
                    old_no: Some(old_no),
                    new_no: None,
                });
                old_no += 1;
            }
            Some(b'\\') => hunk.lines.push(PatchLine {
                kind: LineKind::NoNewline,
                text: line.trim_start_matches('\\').trim().to_string(),
                old_no: None,
                new_no: None,
            }),
            // An empty line inside a hunk is a context line whose single space
            // git trimmed; treat it as such rather than dropping it.
            None => {
                hunk.lines.push(PatchLine {
                    kind: LineKind::Context,
                    text: String::new(),
                    old_no: Some(old_no),
                    new_no: Some(new_no),
                });
                old_no += 1;
                new_no += 1;
            }
            _ => {}
        }
    }
    if let Some(file) = current.take() {
        files.push(file);
    }
    files
}

/// `a/path b/path`, where either side may contain spaces. The `b/` marker is
/// the only reliable split point.
fn split_diff_header(rest: &str) -> (String, String) {
    if let Some(idx) = rest.find(" b/") {
        let old = strip_prefix_marker(&rest[..idx]);
        let new = strip_prefix_marker(&rest[idx + 1..]);
        return (old, new);
    }
    let mut parts = rest.splitn(2, ' ');
    (
        parts.next().map(strip_prefix_marker).unwrap_or_default(),
        parts.next().map(strip_prefix_marker).unwrap_or_default(),
    )
}

fn strip_prefix_marker(p: &str) -> String {
    let p = p.trim();
    for marker in ["a/", "b/", "i/", "w/", "c/", "o/"] {
        if let Some(rest) = p.strip_prefix(marker) {
            return rest.to_string();
        }
    }
    p.to_string()
}

/// `@@ -12,7 +12,9 @@ optional heading`
fn parse_hunk_header(line: &str) -> (u32, u32) {
    let mut old_start = 1;
    let mut new_start = 1;
    let inner = line.trim_start_matches('@').trim();
    for field in inner.split_whitespace() {
        let Some(rest) = field.strip_prefix(['-', '+']) else { continue };
        let start: u32 =
            rest.split(',').next().and_then(|n| n.parse().ok()).unwrap_or(1);
        if field.starts_with('-') {
            old_start = start;
        } else {
            new_start = start;
        }
        if field.starts_with('+') {
            break;
        }
    }
    (old_start, new_start)
}

/// Which changes within a hunk an operation applies to.
#[derive(Clone, Copy, Debug)]
pub enum Selection<'a> {
    /// Every addition and removal in the hunk.
    WholeHunk,
    /// Indices into [`Hunk::lines`]. Anything not listed is left as it was.
    Lines(&'a [usize]),
}

impl Selection<'_> {
    fn includes(&self, index: usize) -> bool {
        match self {
            Selection::WholeHunk => true,
            Selection::Lines(chosen) => chosen.contains(&index),
        }
    }
}

/// Build a patch containing only the selected changes of one hunk.
///
/// The interesting part is what happens to the changes that were *not*
/// selected, and it depends on which way the patch will be applied:
///
/// * Staging (`reverse = false`) turns the patch's post-image into the index. A
///   removal that was not selected must stay in the index, so it becomes a
///   context line; an addition that was not selected simply does not appear.
/// * Unstaging (`reverse = true`) plays the patch backwards. Now it is the
///   unselected *additions* that must survive in the index, so those become
///   context, and unselected removals are dropped.
///
/// Getting this backwards does not fail loudly: it silently stages the opposite
/// of what was asked for, which is why both directions are tested against real
/// git rather than reasoned about.
///
/// Returns `None` when the selection contains no actual change.
pub fn build_patch(
    file: &FilePatch,
    hunk: &Hunk,
    selection: Selection,
    reverse: bool,
) -> Option<String> {
    build_multi_patch(file, &[(hunk, selection)], reverse)
}

/// As [`build_patch`], but for several hunks of the same file at once.
///
/// One patch rather than one per hunk: applying them separately would move the
/// index between applications, so the second patch would be measured against a
/// file that no longer matches the context it was cut from.
pub fn build_multi_patch(
    file: &FilePatch,
    parts: &[(&Hunk, Selection)],
    reverse: bool,
) -> Option<String> {
    let mut hunks = String::new();
    for (hunk, selection) in parts {
        if let Some(text) = render_hunk(hunk, *selection, reverse) {
            hunks.push_str(&text);
        }
    }
    if hunks.is_empty() {
        return None;
    }
    let mut patch = String::new();
    for line in &file.raw_header {
        patch.push_str(line);
        patch.push('\n');
    }
    patch.push_str(&hunks);
    Some(patch)
}

/// One hunk, header included, or `None` when the selection holds no change.
fn render_hunk(hunk: &Hunk, selection: Selection, reverse: bool) -> Option<String> {
    let mut body = String::new();
    let mut old_count = 0u32;
    let mut new_count = 0u32;
    let mut changes = 0usize;
    // `\ No newline` belongs to the line before it, so it is only carried over
    // when that line was.
    let mut kept_previous = false;

    for (index, line) in hunk.lines.iter().enumerate() {
        let chosen = selection.includes(index);
        let mut emit = |prefix: char, text: &str| {
            body.push(prefix);
            body.push_str(text);
            body.push('\n');
        };
        match line.kind {
            LineKind::Context => {
                emit(' ', &line.text);
                old_count += 1;
                new_count += 1;
                kept_previous = true;
            }
            LineKind::Added => {
                if chosen {
                    emit('+', &line.text);
                    new_count += 1;
                    changes += 1;
                    kept_previous = true;
                } else if reverse {
                    emit(' ', &line.text);
                    old_count += 1;
                    new_count += 1;
                    kept_previous = true;
                } else {
                    kept_previous = false;
                }
            }
            LineKind::Removed => {
                if chosen {
                    emit('-', &line.text);
                    old_count += 1;
                    changes += 1;
                    kept_previous = true;
                } else if reverse {
                    kept_previous = false;
                } else {
                    emit(' ', &line.text);
                    old_count += 1;
                    new_count += 1;
                    kept_previous = true;
                }
            }
            LineKind::NoNewline => {
                if kept_previous {
                    body.push_str("\\ No newline at end of file\n");
                }
            }
        }
    }

    if changes == 0 {
        return None;
    }
    Some(format!(
        "@@ -{},{} +{},{} @@\n{}",
        hunk.old_start, old_count, hunk.new_start, new_count, body
    ))
}

/// Rows for a side-by-side view: for each screen line, which line of the hunk
/// belongs on the left and which on the right.
///
/// Indices rather than references, so callers can use them to look up the line
/// *and* to name it when building a patch.
///
/// Removals and additions inside the same run are paired up so a modified line
/// sits opposite the line it replaced, which is the entire point of the layout.
pub fn align(hunk: &Hunk) -> Vec<(Option<usize>, Option<usize>)> {
    let mut rows = Vec::with_capacity(hunk.lines.len());
    let mut i = 0;
    while i < hunk.lines.len() {
        match hunk.lines[i].kind {
            LineKind::Context | LineKind::NoNewline => {
                rows.push((Some(i), Some(i)));
                i += 1;
            }
            _ => {
                let start = i;
                while i < hunk.lines.len() && hunk.lines[i].kind == LineKind::Removed {
                    i += 1;
                }
                let removed = start..i;
                let added_start = i;
                while i < hunk.lines.len() && hunk.lines[i].kind == LineKind::Added {
                    i += 1;
                }
                let added = added_start..i;
                for row in 0..removed.len().max(added.len()) {
                    rows.push((
                        removed.clone().nth(row),
                        added.clone().nth(row),
                    ));
                }
                // A run of additions with no removals before it leaves `i`
                // where it was; step over it so the loop cannot stall.
                if i == start {
                    i += 1;
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
diff --git a/src/main.rs b/src/main.rs
index 83db48f..bf269f4 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,5 +1,6 @@ fn main
 use std::io;
-let old = 1;
+let new = 1;
+let extra = 2;
 fn main() {
 }
";

    #[test]
    fn parses_paths_hunks_and_line_numbers() {
        let files = parse(SAMPLE);
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(f.new_path, "src/main.rs");
        assert_eq!(f.hunks.len(), 1);
        assert_eq!(f.added_lines(), 2);
        assert_eq!(f.removed_lines(), 1);

        let h = &f.hunks[0];
        assert_eq!((h.old_start, h.new_start), (1, 1));
        // Context keeps both numbers; each side counts independently.
        assert_eq!(h.lines[0].old_no, Some(1));
        assert_eq!(h.lines[0].new_no, Some(1));
        assert_eq!(h.lines[1].kind, LineKind::Removed);
        assert_eq!(h.lines[1].old_no, Some(2));
        assert_eq!(h.lines[1].new_no, None);
        assert_eq!(h.lines[2].kind, LineKind::Added);
        assert_eq!(h.lines[2].new_no, Some(2));
        assert_eq!(h.lines[2].old_no, None);
        // The line after the change resumes on both sides.
        let ctx = h.lines.iter().rev().nth(1).unwrap();
        assert_eq!(ctx.kind, LineKind::Context);
        assert_eq!(ctx.old_no, Some(3));
        assert_eq!(ctx.new_no, Some(4));
    }

    #[test]
    fn side_by_side_pairs_a_replacement() {
        let files = parse(SAMPLE);
        let hunk = &files[0].hunks[0];
        let rows = align(hunk);
        let line = |i: Option<usize>| i.map(|i| &hunk.lines[i]);
        // 1 context, then removed/added paired, then a lone addition, then 2 context.
        let changed: Vec<_> = rows
            .iter()
            .filter(|(l, r)| {
                line(*l).map(|x| x.kind) == Some(LineKind::Removed)
                    || line(*r).map(|x| x.kind) == Some(LineKind::Added)
            })
            .collect();
        assert_eq!(changed.len(), 2);
        let (left, right) = changed[0];
        assert_eq!(line(*left).unwrap().text, "let old = 1;");
        assert_eq!(line(*right).unwrap().text, "let new = 1;");
        // The unpaired addition has nothing opposite it.
        let (left, right) = changed[1];
        assert!(left.is_none());
        assert_eq!(line(*right).unwrap().text, "let extra = 2;");
    }

    #[test]
    fn paths_with_spaces_survive_the_header() {
        let files = parse("diff --git a/dir/my file.txt b/dir/my file.txt\n@@ -1 +1 @@\n-x\n+y\n");
        assert_eq!(files[0].new_path, "dir/my file.txt");
        assert_eq!(files[0].old_path, "dir/my file.txt");
    }

    #[test]
    fn detects_a_rename_and_a_binary_file() {
        let files = parse(
            "diff --git a/old.txt b/new.txt\nsimilarity index 95%\nrename from old.txt\nrename to new.txt\n\
             diff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n",
        );
        assert!(files[0].is_rename());
        assert!(files[1].binary);
    }

    #[test]
    fn a_pure_addition_run_terminates() {
        // Regression guard: a run of additions with no removals must still
        // advance the cursor.
        let files = parse("diff --git a/a b/a\n@@ -0,0 +1,2 @@\n+one\n+two\n");
        let rows = align(&files[0].hunks[0]);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|(l, _)| l.is_none()));
    }
}
