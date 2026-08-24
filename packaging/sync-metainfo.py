#!/usr/bin/env python3
"""Regenerate the AppStream release list from the RPM changelog.

Two hand-kept lists of the same thing drift, and this one drifted silently:
the package said 0.6.4 while GNOME Software went on showing 0.2.1, because
nothing failed when the metainfo was left behind. The changelog is now the only
place a release is written down, and this derives the rest.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPEC = ROOT / "packaging" / "nw-git-graph.spec"
METAINFO = ROOT / "data" / "dev.nwgg.GitGraph.metainfo.xml"

MONTHS = {m: f"{i:02d}" for i, m in enumerate(
    "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec".split(), 1)}


def escape(text: str) -> str:
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def changelog_entries(spec: str):
    """(version, iso date, [bullet, ...]) newest first, as the spec has them."""
    body = spec[spec.index("%changelog"):]
    header = re.compile(
        r"^\* \w{3} (\w{3}) (\d{1,2}) (\d{4}) .*? - ([0-9.]+)-\d+$", re.M)
    marks = list(header.finditer(body))
    for index, mark in enumerate(marks):
        month, day, year, version = mark.groups()
        end = marks[index + 1].start() if index + 1 < len(marks) else len(body)
        bullets, current = [], ""
        for line in body[mark.end():end].splitlines():
            stripped = line.strip()
            if stripped.startswith("- "):
                if current:
                    bullets.append(current)
                current = stripped[2:]
            elif stripped and current:
                # A bullet wrapped onto the next line.
                current += " " + stripped
            elif not stripped and current:
                bullets.append(current)
                current = ""
        if current:
            bullets.append(current)
        yield version, f"{year}-{MONTHS[month]}-{int(day):02d}", bullets


def render(entries) -> str:
    out = ["  <releases>"]
    for version, date, bullets in entries:
        out.append(f'    <release version="{version}" date="{date}">')
        if bullets:
            out.append("      <description>")
            out.append("        <ul>")
            out.extend(f"          <li>{escape(b)}</li>" for b in bullets)
            out.append("        </ul>")
            out.append("      </description>")
        out.append("    </release>")
    out.append("  </releases>")
    return "\n".join(out)


def main() -> int:
    spec = SPEC.read_text()
    entries = list(changelog_entries(spec))
    if not entries:
        print("no changelog entries found", file=sys.stderr)
        return 1

    declared = re.search(r"^Version:\s+(\S+)", spec, re.M).group(1)
    if entries[0][0] != declared:
        print(
            f"the newest changelog entry is {entries[0][0]} but the spec builds "
            f"{declared}; add a changelog entry for {declared}",
            file=sys.stderr,
        )
        return 1

    text = METAINFO.read_text()
    updated = re.sub(
        r"  <releases>.*?  </releases>", render(entries), text, flags=re.S)
    if updated == text:
        print("metainfo already up to date")
        return 0
    METAINFO.write_text(updated)
    print(f"metainfo release list rewritten: {len(entries)} releases, newest {declared}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
