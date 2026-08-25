%global appid dev.nwgg.GitGraph

Name:           nw-git-graph
Version:        0.11.0
Release:        1%{?dist}
Summary:        Native commit-graph browser for Git

License:        GPL-3.0-or-later
URL:            https://github.com/thuanhoang/nw-git-graph
# Built by packaging/build-rpm.sh, which vendors the Rust dependencies into the
# tarball so this builds with no network access.
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust >= 1.85
BuildRequires:  gcc
BuildRequires:  pkgconfig(gtk4)
BuildRequires:  pkgconfig(libadwaita-1)
BuildRequires:  pkgconfig(gtksourceview-5)
BuildRequires:  desktop-file-utils
BuildRequires:  appstream

# The application drives the git command itself rather than linking libgit2, so
# git is a hard runtime requirement rather than an incidental one.
Requires:       git-core
# The GTK stack is picked up automatically from the ELF, but naming the minimum
# versions keeps a too-old system from installing something that cannot start.
Requires:       gtk4 >= 4.14
Requires:       libadwaita >= 1.5

%description
A commit-graph browser for Git with one window and no ceremony: pick a
repository and the graph is there, with branches, tags and stashes labelled on
it and uncommitted changes at the top.

It drives the git command directly, so hooks, config, credential helpers and
ssh-agent all apply as usual, and worktrees, submodules and LFS keep working.
There is no account, no cloud service and no forge dashboard.

%prep
%autosetup

%build
# --offline because the vendored sources are in the tarball; --locked so the
# package is built from exactly the resolved versions that were tested.
cargo build --release --offline --locked

%install
./install.sh --prefix %{buildroot}%{_prefix} --no-build --no-post

%check
cargo test --release --offline --locked
desktop-file-validate %{buildroot}%{_datadir}/applications/%{appid}.desktop
appstreamcli validate --no-net \
    %{buildroot}%{_datadir}/metainfo/%{appid}.metainfo.xml

%files
%license LICENSE
%doc README.md
%{_bindir}/%{name}
%{_bindir}/%{name}-askpass
%{_datadir}/applications/%{appid}.desktop
%{_datadir}/icons/hicolor/scalable/apps/%{appid}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{appid}-symbolic.svg
# Globbed rather than listed: install.sh installs whatever is in the icon tree,
# so a hand-kept list here only fails the build the next time one is added.
%{_datadir}/icons/hicolor/symbolic/apps/nwgg-*-symbolic.svg
%{_datadir}/metainfo/%{appid}.metainfo.xml

%changelog
* Tue Aug 25 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.11.0-1
- The Actions tab holds the five most recent runs, so the build that just broke
  can be read. Narrowed to the branch in hand, with a way to widen it. A run
  already finished when opened is never announced as news, and logs are fetched
  when someone looks at one rather than downloaded wholesale
- Repository Settings: which account a repository belongs to - the name on the
  commit, the SSH key that pushes, and the gh account the Actions tab looks
  through, set together and written to the repository's own .git/config so the
  terminal agrees. It says whether each value is set here or inherited

* Sun Aug 23 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.10.0-1
- Reset the current branch onto another branch, from the branch itself rather
  than only from a commit. Soft, mixed and hard, on local branches and on
  remote ones, and each submenu is named with the branch that moves - on a
  remote chip it sits beside a reset that moves a different branch, and only
  the label tells them apart

* Sun Aug 23 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.9.1-1
- Check for a Run and Run Workflow move up beside the tab switcher, giving the
  log back a row of the window. They appear and disappear with the Actions tab

* Sun Aug 23 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.9.0-1
- Run Workflow in the Actions tab: pick a workflow, check the ref, fill in the
  inputs its own file declares, and GitHub runs it. A field asking for a commit
  is filled in with the tip of the upstream branch, and the commit selected in
  the graph is one click away, so redeploying an existing build or rolling back
  to an older one is typing nothing. The run it creates is then followed to the
  end like any other. A workflow with no workflow_dispatch trigger, or with
  inputs written in a form this window cannot read, is refused rather than
  dispatched with fields silently missing
- Push joins Commit and Commit & Push as one group; Reload sits next to Fetch.
  A split button in a linked group no longer leaves a ten-pixel hole beside its
  neighbour

* Sun Aug 23 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.8.0-1
- An Actions tab that follows one GitHub Actions run. Press Check for a Run and
  it finds what is going on this branch, shows each job and step as it happens,
  collects each job's log as that job finishes, and sends a desktop
  notification when the run ends - urgent if it did not pass. Then it stops.
  The tab appears only where gh is logged in
- Pull is a split button: merge, rebase, or fast-forward only, one click each,
  instead of three clicks into a dialog
- After a fetch or reload brings something in above HEAD, the list lands on the
  top instead of jumping to HEAD and leaving it above the edge. That counts the
  uncommitted-changes row too, which is drawn above HEAD and used to hide the
  same way. A refresh that changes nothing leaves the selection where it was,
  following the commit rather than the row number

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.7.2-1
- Fetch and Reload move to the left, beside the repository and branch pickers.
  Neither writes anything, so they no longer sit among the actions that do.
  Pull and Push stay on the right as a pair

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.7.1-1
- Fix a leak that cost about 7 MB every time the graph refreshed. A gesture on
  a row held its own list item, so the item, its cells and its widgets could
  never be freed; a long session ended near a gigabyte resident. Refreshing is
  now flat, and scripts/leak-check.sh keeps it that way

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.7.0-1
- Fetch is a split button. Clicking it only brings refs in; pruning, which
  deletes them, is now an explicit choice in the dropdown, alongside pruning
  tags and fetching one named remote

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.6.6-1
- Report the right version in GNOME Software. The AppStream release list was
  written by hand and had been left at 0.2.1 since; it is now derived from
  this changelog, and packaging refuses to run when the two disagree

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.6.5-1
- Return the pages left over from loading a history to the operating system,
  which is a few megabytes on a large repository

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.6.4-1
- Failures that git states precisely but unhelpfully now come with a note
  saying what to do, above git's own message rather than instead of it

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.6.3-1
- Landing on HEAD when a repository opens no longer races the list: selecting
  before the rows were bound sometimes left the highlight on a nearby commit

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.6.2-1
- Open a repository that has no commits yet instead of refusing it. HEAD is
  not a revision until something has been committed, and naming it made git
  reject the whole query
- The branch switcher shows a branch that has no commits yet

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.6.1-1
- The repository switcher lists what was opened before, naming each by its
  folder and adding the parent only where two would otherwise read the same

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.6.0-1
- Opening a repository lands on the commit HEAD points at, not on whichever
  commit happens to be newest across every branch
- Work HEAD cannot reach is drawn faintly, marked per lane so a branch that
  merely crosses HEAD's history is not mistaken for part of it

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.5.1-1
- The branch switcher marks the branch that is checked out, and refuses to
  treat the detached-HEAD placeholder as somewhere to go

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.5.0-1
- Clone and create repositories from the window
- A branch switcher in the header, showing the checked-out branch
- The five everyday actions moved together beside Reload
- Tools and Repository menus, which the previous release left unreachable

* Sat Aug 22 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.4.0-1
- Stage and unstage by hunk or by individual line
- Blame and per-file history; comparison between any two commits
- Reflog, submodules and additional working trees
- Interactive rebase planner: reorder, squash, fixup, reword, drop
- Bisect, patch export and import, archive export, repacking
- Push and pull dialogs with remote, refspec and mode
- A password helper, so an HTTPS remote with no credential helper can be
  answered from the window instead of failing

* Fri Aug 21 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.3.0-1
- Staging: per file from the list or its menu, or the whole tree at once,
  with staged and pending changes told apart at a glance
- Commit and Commit & Push, with a multi-line message and an amend option
- Discard changes to a single file
- Header buttons carry a caption under the icon

* Fri Aug 21 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.2.3-1
- A remote branch whose local counterpart already exists no longer offers a
  checkout that git is certain to refuse; it offers that local branch, or
  resetting it onto the remote one
- Any branch or tag can start a new branch, not just a commit

* Fri Aug 21 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.2.2-1
- Default to the cairo GSK renderer: about 50 MB less resident memory and a
  faster frame than the Vulkan path on an interface of text and thin lines.
  Set renderer=default in the settings file to get GTK's choice back.

* Fri Aug 21 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.2.1-1
- Fetch, pull and push are buttons in the header rather than menu entries,
  and show how far the current branch is ahead of and behind its upstream
- Purpose-drawn icons for those three and for reload
- The commit message scrolls on its own so a long one cannot push the list of
  changed files out of the window

* Fri Aug 21 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.2.0-1
- Commit details pane with the list of changed files
- Diff viewer, unified and side by side, with line numbers from both sides
- Right-click operations on commits, branches, tags, stashes and the
  uncommitted-changes row
- Confirmation prompts before anything that can lose work
- Second launch opens a second window instead of raising the first

* Fri Aug 21 2026 nw-git-graph <vibecode.nws@gmail.com> - 0.1.0-1
- Graph rendering with branch, tag and stash labels
- Uncommitted-changes row
- Light and dark themes
