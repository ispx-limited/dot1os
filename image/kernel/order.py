#!/usr/bin/env python3
"""Checks that every module in `dir` is signed and writes `modules.order` in dependency order."""

import glob
import os
import re
import sys

mod_dir = sys.argv[1]
mods = {}
for path in sorted(glob.glob(os.path.join(mod_dir, "*.ko"))):
    name = os.path.basename(path)[:-3].replace("-", "_")
    raw = open(path, "rb").read()
    assert raw.endswith(b"~Module signature appended~\n"), f"unsigned module: {path}"
    deps = []
    for m in re.finditer(rb"depends=([^\x00]*)", raw):
        for dep in m.group(1).decode("ascii", "ignore").split(","):
            dep = dep.strip().replace("-", "_")
            if dep:
                deps.append(dep)
    mods[name] = (os.path.basename(path), deps)

order, seen = [], set()


def visit(mod):
    if mod in seen or mod not in mods:
        return
    seen.add(mod)
    for dep in mods[mod][1]:
        visit(dep)
    order.append(mods[mod][0])


for mod in sorted(mods):
    visit(mod)

with open(os.path.join(mod_dir, "modules.order"), "w") as out:
    for filename in order:
        out.write(filename + "\n")
print("Signed modules:", ", ".join(order))
