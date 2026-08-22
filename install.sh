#!/usr/bin/env bash
# Install nw-git-graph, or take it back out again.
#
#   ./install.sh                    into ~/.local, no root needed
#   ./install.sh --system           into /usr/local, needs root
#   ./install.sh --prefix DIR       somewhere else
#   ./install.sh --uninstall        remove what was installed
#   ./install.sh --no-build         install an already-built binary
#   ./install.sh --no-post          skip desktop/icon cache updates (packaging)
set -euo pipefail

APP_ID=dev.nwgg.GitGraph
BIN=nw-git-graph
# The password helper git runs. Without it installed, an HTTPS remote with no
# credential helper simply fails instead of asking.
ASKPASS=nw-git-graph-askpass
PREFIX="${HOME}/.local"
BUILD=1
ACTION=install
POST=1

while [ $# -gt 0 ]; do
  case "$1" in
    --system)    PREFIX=/usr/local; shift ;;
    --prefix)    PREFIX="${2:?--prefix needs a directory}"; shift 2 ;;
    --prefix=*)  PREFIX="${1#*=}"; shift ;;
    --uninstall) ACTION=uninstall; shift ;;
    --no-build)  BUILD=0; shift ;;
    --no-post)   POST=0; shift ;;
    -h|--help)   sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *)           echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

root="$(cd "$(dirname "$0")" && pwd)"
bindir="$PREFIX/bin"
appdir="$PREFIX/share/applications"
icondir="$PREFIX/share/icons/hicolor"
metadir="$PREFIX/share/metainfo"

refresh_caches() {
  # Skipped when staging into a package buildroot, where the caches belong to
  # the installing system rather than to us.
  [ "$POST" = 1 ] || return 0
  # Both are best-effort: the desktop entry works without them, it just may not
  # appear until the next login.
  command -v update-desktop-database >/dev/null 2>&1 && \
    update-desktop-database -q "$appdir" 2>/dev/null || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 && \
    gtk-update-icon-cache -qtf "$icondir" 2>/dev/null || true
}

if [ "$ACTION" = uninstall ]; then
  rm -f "$bindir/$BIN" \
        "$bindir/$ASKPASS" \
        "$appdir/$APP_ID.desktop" \
        "$icondir/scalable/apps/$APP_ID.svg" \
        "$icondir/symbolic/apps/$APP_ID-symbolic.svg" \
        "$icondir/symbolic/apps/nwgg-"*"-symbolic.svg" \
        "$metadir/$APP_ID.metainfo.xml"
  refresh_caches
  echo "Removed nw-git-graph from $PREFIX"
  exit 0
fi

# rustup installs outside PATH unless the shell profile was modified, and a
# distro cargo lives in /usr/bin. Look in both before giving up.
find_cargo() {
  if command -v cargo >/dev/null 2>&1; then command -v cargo; return; fi
  for c in "$HOME/.cargo/bin/cargo" /usr/bin/cargo /usr/local/bin/cargo; do
    [ -x "$c" ] && { echo "$c"; return; }
  done
  return 1
}

if [ "$BUILD" = 1 ]; then
  if ! CARGO="$(find_cargo)"; then
    echo "cargo not found. Install it with:  sudo dnf install rust cargo" >&2
    exit 1
  fi
  echo "Building with $CARGO…"
  ( cd "$root" && "$CARGO" build --release --locked )
fi

binary="$root/target/release/$BIN"
if [ ! -x "$root/target/release/$ASKPASS" ]; then
  echo "No askpass helper at $root/target/release/$ASKPASS." >&2
  exit 1
fi
if [ ! -x "$binary" ]; then
  echo "No binary at $binary — run without --no-build, or build first." >&2
  exit 1
fi

install -Dm755 "$binary"                                        "$bindir/$BIN"
install -Dm755 "$root/target/release/$ASKPASS"                  "$bindir/$ASKPASS"
install -Dm644 "$root/data/$APP_ID.desktop"                     "$appdir/$APP_ID.desktop"
# Every icon in the tree, so adding one does not mean editing this list.
while IFS= read -r icon; do
  install -Dm644 "$icon" "$icondir/${icon#"$root/data/icons/hicolor/"}"
done < <(find "$root/data/icons/hicolor" -type f -name '*.svg')
install -Dm644 "$root/data/$APP_ID.metainfo.xml"                "$metadir/$APP_ID.metainfo.xml"
refresh_caches

echo "Installed to $PREFIX"
case ":$PATH:" in
  *":$bindir:"*) ;;
  *) echo
     echo "Note: $bindir is not on your PATH. Add it with:"
     echo "  echo 'export PATH=\"\$PATH:$bindir\"' >> ~/.bashrc" ;;
esac
