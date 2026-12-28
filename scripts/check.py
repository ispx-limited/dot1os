#!/usr/bin/env python3
"""Check the links and the decision records.

check.py          fail if a link is broken, a record is malformed or the index is old
check.py --write  rebuild the index

Standard library only.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DECISIONS = ROOT / "docs" / "decisions"
SECTIONS = ["Context", "Decision", "Consequences", "Alternatives"]
STATUS = re.compile(r"Proposed|Accepted|Rejected|Superseded by \d{4}")
LINK = re.compile(r"\]\((?!\w+:|#)([^)#\s]+)(?:#[^)]*)?\)")
START, END = "<!-- index start -->", "<!-- index end -->"


def main():
    errors, rows = [], ["| No. | Decision | Status |", "|---|---|---|"]
    records = sorted(DECISIONS.glob("[0-9]*.md"))
    for number, path in enumerate(records, 1):
        text = path.read_text()
        head = re.match(r"# (\d{4}): (.+)\n\nStatus: (.+)\nDate: \d{4}-\d\d-\d\d\n", text)
        if not head:
            errors.append(f"{path.name}: needs a title, a status and a date")
            continue
        if not (path.name[:4] == head[1] == f"{number:04}"):
            errors.append(f"{path.name}: number is out of order or differs from its title")
        if not STATUS.fullmatch(head[3]):
            errors.append(f"{path.name}: unknown status {head[3]}")
        if re.findall(r"^## (.+)$", text, re.M) != SECTIONS:
            errors.append(f"{path.name}: sections must be {', '.join(SECTIONS)}")
        rows.append(f"| {head[1]} | [{head[2]}]({path.name}) | {head[3]} |")

    index = DECISIONS / "README.md"
    old = index.read_text()
    new = re.sub(f"{START}.*{END}", lambda _: "\n".join([START, *rows, END]), old, flags=re.S)
    if "--write" in sys.argv:
        index.write_text(new)
    elif new != old:
        errors.append("docs/decisions/README.md is out of date, run make index")

    pages = [p for p in ROOT.rglob("*.md")
             if not {".worktrees", "target"} & set(p.relative_to(ROOT).parts)]
    for page in pages:
        for link in LINK.findall(page.read_text()):
            if not (page.parent / link).exists():
                errors.append(f"{page.relative_to(ROOT)}: broken link {link}")

    print("\n".join(errors) or f"ok: {len(records)} decisions, {len(pages)} pages")
    return bool(errors)


sys.exit(main())
