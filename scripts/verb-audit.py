#!/usr/bin/env python3
"""Every menu entry must do something, and every handler must be reachable.

Menu items and buttons name an action by a short verb string; the window
dispatches on the same string. Nothing connects the two at compile time, so a
renamed verb leaves a menu entry that silently does nothing. That has happened
twice in this project, which is why this runs in the build.
"""
import re
import sys
from pathlib import Path

root = Path(__file__).resolve().parent.parent
sources = list((root / "crates/gg-app/src").rglob("*.rs"))

offered, handled = {}, set()

for path in sources:
    text = path.read_text()
    for i, line in enumerate(text.splitlines(), 1):
        # menu_item("Label", "verb") and item("Label", "verb", &target)
        for m in re.finditer(r'\b(?:menu_item|item)\(\s*(?:Some\()?"[^"]*"\)?\s*,\s*"([a-z0-9-]+)"', line):
            offered.setdefault(m.group(1), f"{path.relative_to(root)}:{i}")
        # set_action_target_value(Some(&("verb", ...
        for m in re.finditer(r'set_action_target_value\(Some\(&\("([a-z0-9-]+)"', line):
            offered.setdefault(m.group(1), f"{path.relative_to(root)}:{i}")

# The dispatch arms: "verb" => ..., including several patterns on one arm.
window = (root / "crates/gg-app/src/window.rs").read_text()
body = window[window.index('fn dispatch') if 'fn dispatch' in window else 0:]
for m in re.finditer(r'^\s*((?:"[a-z0-9-]+"\s*\|\s*)*"[a-z0-9-]+")\s*=>', body, re.M):
    handled.update(re.findall(r'"([a-z0-9-]+)"', m.group(1)))

dead = {v: where for v, where in offered.items() if v not in handled}

print(f"{len(offered)} verbs offered, {len(handled)} handled")
if dead:
    print("\nOffered but never handled — these do nothing when clicked:")
    for verb, where in sorted(dead.items()):
        print(f"  {verb:24s} {where}")
    sys.exit(1)
print("every offered verb is handled")
