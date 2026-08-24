#!/usr/bin/env bash
# Build an installable RPM.
#
# Rust dependencies are vendored into the source tarball, so rpmbuild needs no
# network and the package is reproducible from exactly the versions in
# Cargo.lock. The finished RPM lands in dist/.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
name=nw-git-graph
version="$(grep -m1 '^version' "$root/Cargo.toml" | cut -d'"' -f2)"

for tool in rpmbuild cargo; do
  command -v "$tool" >/dev/null 2>&1 || {
    case "$tool" in
      rpmbuild) echo "Missing rpmbuild.  sudo dnf install rpm-build rpmdevtools" >&2 ;;
      cargo)    echo "Missing cargo.     sudo dnf install rust cargo" >&2 ;;
    esac
    exit 1
  }
done

# The AppStream release list is what GNOME Software shows. Deriving it from the
# changelog here means it cannot be forgotten; the script also refuses to build
# when the newest changelog entry does not match the version being packaged.
python3 "$root/packaging/sync-metainfo.py"
# A menu entry that dispatches nowhere is invisible until someone clicks it.
python3 "$root/scripts/verb-audit.py"

# A version bump edits Cargo.toml but leaves Cargo.lock recording the old one,
# and `cargo vendor --locked` then refuses to proceed. Refreshing the workspace
# entries first costs nothing and needs no network.
( cd "$root" && cargo update --workspace --offline --quiet )

top="$root/build/rpm"
stage="$top/stage/$name-$version"
rm -rf "$top"
mkdir -p "$top"/{SOURCES,SPECS,BUILD,BUILDROOT,RPMS,SRPMS} "$stage"

echo "Staging sources…"
tar -C "$root" -cf - \
    --exclude=./target --exclude=./build --exclude=./dist --exclude=./.git \
    . | tar -C "$stage" -xf -

echo "Vendoring dependencies…"
( cd "$stage" && cargo vendor --locked vendor >/dev/null )
mkdir -p "$stage/.cargo"
cat > "$stage/.cargo/config.toml" <<'CFG'
# Points cargo at the vendored copies shipped in this tarball, so the build
# needs no network.
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
CFG

tar -C "$top/stage" -czf "$top/SOURCES/$name-$version.tar.gz" "$name-$version"
cp "$root/packaging/$name.spec" "$top/SPECS/"

# rpmbuild checks BuildRequires against installed *packages*, so a toolchain
# from rustup satisfies nothing even though it builds perfectly well. The
# declarations stay in the spec — they are correct for a clean build host — and
# the check is skipped here instead.
nodeps=()
if ! rpm -q cargo >/dev/null 2>&1; then
  echo
  echo "note: cargo is not installed as an RPM (rustup toolchain?), so"
  echo "      BuildRequires cannot be verified. Building with --nodeps."
  echo "      For a fully checked build: sudo dnf install rust cargo"
  echo
  nodeps=(--nodeps)
fi

echo "Building…"
rpmbuild --define "_topdir $top" "${nodeps[@]}" -ba "$top/SPECS/$name.spec"

mkdir -p "$root/dist"
find "$top/RPMS" "$top/SRPMS" -name '*.rpm' -exec cp {} "$root/dist/" \;

echo
echo "Built:"
ls -1 "$root/dist"/*.rpm
echo
echo "Install with:  sudo dnf install ./dist/$name-$version-*.$(uname -m).rpm"
