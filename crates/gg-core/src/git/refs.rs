//! Branches, tags and stashes.

use crate::git::{Git, GitError};
use crate::model::{GitRef, Head, Oid, RefKind, Stash, Tracking};

const REF_FORMAT: &str = "%(refname)%00%(objectname)%00%(upstream)%00%(upstream:track)\
%00%(HEAD)%00%(objecttype)%00%(*objectname)";

/// Read every ref in the repository.
///
/// `refs/remotes/*/HEAD` is skipped: it is a symbolic alias for the remote's
/// default branch and drawing it would put a duplicate label on the graph.
pub fn all(git: &Git) -> Result<Vec<GitRef>, GitError> {
    let text = git.text(&["for-each-ref", &format!("--format={REF_FORMAT}")])?;
    Ok(text.lines().filter_map(parse_ref_line).collect())
}

fn parse_ref_line(line: &str) -> Option<GitRef> {
    let mut f = line.split('\u{0}');
    let full_name = f.next()?.to_string();
    let objectname = f.next()?;
    let upstream = f.next().unwrap_or("");
    let track = f.next().unwrap_or("");
    let head_marker = f.next().unwrap_or("");
    let objecttype = f.next().unwrap_or("commit");
    let peeled = f.next().unwrap_or("");

    let (kind, short_name, remote) = classify(&full_name)?;

    // An annotated tag's own object id is the tag object; what belongs on the
    // graph is the commit it points at.
    let annotated = objecttype == "tag";
    let target_hex = if annotated && !peeled.is_empty() { peeled } else { objectname };
    let target = Oid::parse(target_hex)?;

    Some(GitRef {
        kind,
        full_name,
        short_name,
        remote,
        target,
        is_head: head_marker == "*",
        annotated,
        tracking: parse_tracking(upstream, track),
    })
}

fn classify(full_name: &str) -> Option<(RefKind, String, Option<String>)> {
    if let Some(rest) = full_name.strip_prefix("refs/heads/") {
        return Some((RefKind::LocalBranch, rest.to_string(), None));
    }
    if let Some(rest) = full_name.strip_prefix("refs/remotes/") {
        if rest.ends_with("/HEAD") {
            return None;
        }
        let remote = rest.split('/').next()?.to_string();
        return Some((RefKind::RemoteBranch, rest.to_string(), Some(remote)));
    }
    if let Some(rest) = full_name.strip_prefix("refs/tags/") {
        return Some((RefKind::Tag, rest.to_string(), None));
    }
    if full_name == "refs/stash" {
        // Individual stash entries come from `git stash list`; the bare ref
        // would only duplicate stash@{0}.
        return None;
    }
    None
}

/// `%(upstream:track)` is human-oriented text such as `[ahead 1, behind 2]`,
/// `[gone]`, or empty.
fn parse_tracking(upstream: &str, track: &str) -> Tracking {
    let mut t = Tracking {
        upstream: (!upstream.is_empty())
            .then(|| upstream.strip_prefix("refs/remotes/").unwrap_or(upstream).to_string()),
        ..Tracking::default()
    };
    let inner = track.trim().trim_start_matches('[').trim_end_matches(']');
    if inner == "gone" {
        t.gone = true;
        return t;
    }
    for part in inner.split(',') {
        let part = part.trim();
        if let Some(n) = part.strip_prefix("ahead ") {
            t.ahead = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            t.behind = n.trim().parse().unwrap_or(0);
        }
    }
    t
}

/// Where HEAD currently points.
pub fn head(git: &Git) -> Result<Head, GitError> {
    // `symbolic-ref` fails when HEAD is detached, which is not an error for us.
    if let Ok(name) = git.text(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        && !name.is_empty()
    {
        // An unborn branch has a name but no commit yet.
        let oid = git.text(&["rev-parse", "--verify", "--quiet", "HEAD"]).ok().and_then(|h| Oid::parse(&h));
        return Ok(Head::Branch { name, oid });
    }
    let hex = git.text(&["rev-parse", "HEAD"])?;
    match Oid::parse(&hex) {
        Some(oid) => Ok(Head::Detached { oid }),
        None => Err(GitError::Parse { what: "HEAD", detail: hex }),
    }
}

/// Every stash entry, newest first.
///
/// These live in the `refs/stash` reflog rather than in `refs/`, so `git log
/// --all` only ever reaches `stash@{0}`. Their object ids have to be passed to
/// the log walk explicitly for older entries to appear on the graph.
pub fn stashes(git: &Git) -> Result<Vec<Stash>, GitError> {
    let text = git.text(&["stash", "list", "--format=%H%x00%gd%x00%gs"])?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut f = line.split('\u{0}');
            Some(Stash {
                oid: Oid::parse(f.next()?)?,
                selector: f.next().unwrap_or("").to_string(),
                message: f.next().unwrap_or("").to_string(),
            })
        })
        .collect())
}

/// Configured remotes, in git's own order.
pub fn remotes(git: &Git) -> Result<Vec<String>, GitError> {
    Ok(git.text(&["remote"])?.lines().map(str::to_string).collect())
}

#[derive(Clone, Debug)]
pub struct Remote {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
}

/// Remotes with their addresses, for the push and pull dialogs.
///
/// `git remote -v` prints two lines per remote, one for fetch and one for push,
/// and they can differ.
pub fn remotes_verbose(git: &Git) -> Result<Vec<Remote>, GitError> {
    let text = git.text(&["remote", "-v"])?;
    let mut out: Vec<Remote> = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(url), Some(kind)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let entry = match out.iter_mut().find(|r| r.name == name) {
            Some(existing) => existing,
            None => {
                out.push(Remote {
                    name: name.to_string(),
                    fetch_url: String::new(),
                    push_url: String::new(),
                });
                out.last_mut().expect("just pushed")
            }
        };
        if kind.contains("push") {
            entry.push_url = url.to_string();
        } else {
            entry.fetch_url = url.to_string();
        }
    }
    Ok(out)
}
