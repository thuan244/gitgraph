# nw-git-graph

A native Linux commit-graph browser, with the VS Code extension *Git Graph* as
the UX reference.

One window. Pick a repository. The graph is the point: branches and tags sit on
it, clicking a commit shows its diff, right-clicking one offers the git
operations. No account, no cloud, no AI, no forge dashboard, and no ambition to
become an editor.

## Status

| Milestone | Scope | State |
|---|---|---|
| **M0** | git plumbing, parsers, repository discovery | **done** |
| **M1** | graph layout, graph renderer, ref chips | **done** |
| **M2** | commit details, diff viewer | **done** |
| **M3** | context menus and git operations | **done** |
| **M3.5** | staging, commit, commit & push | **done** |
| **M4** | fetch/pull/push dialogs, askpass helper | **done** |
| M5 | search, filters, auto-refresh | light/dark and settings done; rest not started |
| **M6** | packaging (RPM) | **done** |
| **M7** | hunk/line staging, blame, file history, reflog, submodules | **done** |
| **M8** | interactive rebase, worktrees, bisect, patches, archive | **done** |

The window opens a repository and draws the graph with branch, tag and stash
labels on it. Clicking a commit shows its message, its changed files and their
diffs, unified or side by side. Right-clicking a commit, branch, tag, stash or
the uncommitted-changes row offers the git operations for it. Files can be
staged one at a time, by hunk, by line, or all at once, and committed —
optionally pushing in the same step.

Beyond that: blame and per-file history, comparison between any two commits,
the reflog, submodules, extra working trees, bisect, an interactive rebase
planner, patch export and import, and archive export.

## Layout

    crates/gg-core      git plumbing and graph layout. No GUI dependencies,
                        no third-party crates at all — std plus the git binary.
    crates/gg-app       the window (GTK4 + libadwaita).
    crates/gg-askpass   GIT_ASKPASS/SSH_ASKPASS helper. Forwards git's prompt
                        to the window over a unix socket, so a password lives
                        only in two processes' memory.

`gg-core` is deliberately GUI-free so the parts that are easy to get wrong — the
lane algorithm and every output parser — are testable with plain `cargo test`
and no display server.

## Building

    sudo dnf install rust cargo gtk4-devel libadwaita-devel gtksourceview5-devel
    cargo build --release

A clean build takes about 55 seconds and produces a single ~950 KB binary at
`target/release/nw-git-graph`, linked against the system GTK.

The core alone needs no system libraries at all:

    cargo test -p gg-core

## Trying the core

Two examples render and measure a repository without any GUI.

    cargo run --release -p gg-core --example dump -- /path/to/repo 40

prints the graph as text — meant to be read next to
`git log --graph --oneline --all` — followed by load timings and memory use.

    cargo run --release -p gg-core --example stages -- /path/to/repo

times reading, parsing and layout separately.

## Measurements

Against the git.git history: 85 361 commits, 1 016 refs, 280 concurrent lanes at
its widest.

| | |
|---|---|
| first rows on screen | 56 ms |
| whole history loaded | 650 ms |
| heap for loaded history | 14.7 MB (180 bytes/row) |
| heap, core only | 14.9 MB |
| process RSS, core only | 19.6 MB |
| window up and populated | 1.1 s |

Memory with the window open, measured from `/proc/<pid>/smaps_rollup`. PSS is
the fair figure — it charges each shared library page only in proportion to how
many processes have it mapped:

| | RSS | PSS | private |
|---|---|---|---|
| a small repository | 68 MB | 29 MB | 17 MB |
| git.git, 85 361 commits | 102 MB | 71 MB | 52 MB |

For scale, a running VS Code on the same machine was 1202 MB RSS / 917 MB PSS
across 17 processes.

`git log` alone takes 600 ms to emit that history, so loading is bounded by git
rather than by anything here; parsing and layout run inside the time already
spent waiting on the pipe.

Most of the window's resident size is GTK and its renderer rather than history:
the loaded repository itself accounts for about 15 MB of it.

## Installing

On this machine, into `~/.local`, no root needed:

    ./install.sh                # or: make install
    ./install.sh --uninstall

Add `--system` to put it in `/usr/local` instead, or `--prefix DIR` for anywhere
else.

## Sharing it with a team (Fedora)

    sudo dnf install rpm-build rpmdevtools
    ./packaging/build-rpm.sh

The RPM lands in `dist/`, and anyone on the team installs it with:

    sudo dnf install ./nw-git-graph-0.1.0-1.fc44.x86_64.rpm

The build script vendors every Rust dependency into the source tarball, so
`rpmbuild` runs with no network access and the package is built from exactly the
versions in `Cargo.lock`. `%check` runs the test suite and validates the desktop
entry and the AppStream metadata as part of packaging, so a broken build cannot
produce an RPM.

`rpmbuild` checks `BuildRequires` against installed *packages*, so a rustup
toolchain satisfies nothing even though it builds fine. The script notices and
skips that check; `sudo dnf install rust cargo` makes it a fully checked build.

## The window

The header carries the repository on the left — a switcher listing the ones
opened before, and the ways to open, clone or create another — beside a
switcher for the checked-out branch. The five everyday
actions sit together on the right next to Reload: Commit, Commit & Push, Fetch,
Pull and Push, the last two captioned with how far ahead of and behind the
upstream the branch is.

## Keys and settings

| | |
|---|---|
| `Ctrl+R`, `F5` | reload |
| `Ctrl+Shift+D` | switch between light and dark |

The main menu offers *Follow System*, *Light* and *Dark*. Settings live in
`$XDG_CONFIG_HOME/nw-git-graph/config` as `key=value` lines — not GSettings,
which would mean compiling and installing a schema before the application could
start.

One setting has no menu entry. `renderer=default` restores GTK's own choice of
GSK renderer; see below for why it is not the default here.

## Design notes

**git is invoked as a subprocess; libgit2 is not used.** The point is to behave
*exactly* like the user's git — their hooks run, their config applies, their
credential helper and ssh-agent are used, and worktrees, submodules and LFS keep
working. The price is parsing, so every command asks for a NUL-delimited machine
format.

**History is stored columnar.** The obvious `Vec<Commit>`, with a `Vec` of
parents and a boxed subject per commit, costs three allocations and ~320 bytes
each. Every variable-length field lives in a shared arena instead, and a commit
holds fixed-size offsets into it: 32 bytes per record, no per-commit allocation.

**A row stores its vertex, not its context.** Most lines crossing any given row
are just passing through, and git.git reaches 280 at once. One record per
passing line costs `rows × lanes` — measured at 65 MB for 85 000 commits, more
than everything else combined. A row instead keeps its vertex and the few edges
that *bend* into or out of it, while the lines merely crossing it are one bit per
lane. Same history, 6.3 MB.

**Colour is the lane index.** Because a line never changes column, keying colour
off the column gives each line one stable colour for its whole length — the
property that actually matters — while costing nothing to store and guaranteeing
neighbouring lanes never collide.

**The line HEAD is on stays solid; everything else fades.** Marked per *lane*
rather than per row: a branch that merely crosses a row belonging to HEAD's
history is still not part of it, and HEAD's own line stays solid all the way
down through rows that are not its ancestors. That costs one `git rev-list HEAD`
before the walk — about 50 ms on a history of 85 000 commits — and one bit per
lane per row.

**Lanes are never compacted.** A freed column is reused, but an active line is
never shifted sideways. Compaction would give a narrower graph at the price of
lines that wobble as you scroll, and legibility is the whole point.

**The cairo renderer is the default.** GTK picks Vulkan, which pulls in Mesa
and a 24 MB copy of LLVM to draw a window made of text and thin lines. Measured
on this interface, cairo uses about 50 MB less resident memory *and* draws a
frame in 3.0 ms against 3.9 ms: on geometry this simple a GPU path costs more in
upload and synchronisation than it saves. `GSK_RENDERER` in the environment
always wins, and `renderer=default` in the settings file restores GTK's choice
for anyone on a display large enough for the GPU path to pay off.

**Loading is streamed.** The layout only ever looks at the current lane set,
never at future commits, so rows are laid out and shown while `git log` is still
writing.

## Things git does that the parsers have to know

Verified against git 2.55 rather than assumed:

* `git diff-tree <merge>` prints **nothing** — it reports only hunks differing
  from *every* parent. A merge's changes come from diffing against its first
  parent explicitly.
* `--numstat -z` writes a rename as `add\tdel\t\0old\0new\0`: the path inside the
  record is empty and the two paths follow as their own fields.
* `--name-status -z` writes a rename as `R099\0old\0new\0`.
* Binary files report `-` for both counts.
* `git log --all` reaches only `stash@{0}`; older stashes live in the
  `refs/stash` reflog and must be named individually.
* A stash commit's second and third parents are its index and untracked-files
  snapshots. `git log --graph` shows them; they are noise, and are hidden here.
* `git rev-parse --show-toplevel` is fatal in a bare repository, and takes the
  rest of the invocation down with it.
* A folder that is itself a repository with no commits makes `git add -A` fail
  outright rather than skip it.
* `HEAD` is not a revision until the first commit exists. On a freshly created
  repository it names a branch that is not there yet, and passing it to
  `git log` makes git reject the entire command rather than skip it.
