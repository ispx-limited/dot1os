#!/usr/bin/env python3
"""Check what a machine can check of the rules in docs/decisions.

check.py          say what is wrong, and fail if anything is
check.py --write  write the parts of the documents that are generated here

Standard library only.
"""

import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DECISIONS = ROOT / "docs" / "decisions"
SECTIONS = ["Context", "Decision", "Consequences", "Alternatives"]
STATUS = re.compile(r"Proposed|Accepted|Rejected|Superseded by \d{4}")
LINK = re.compile(r"\]\((?!\w+:|#)([^)#\s]+)(?:#[^)]*)?\)|(?:src|srcset)=\"(?!\w+:)([^\"]+)\"")
VENDORS = re.compile(r"airoha|ath1\dk|broadcom|econet|intel\b|lantiq|marvell|maxlinear|mediatek|qualcomm|realtek", re.I)

errors = []


def git(*args):
    out = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)
    return out.stdout.strip() if out.returncode == 0 else ""


def generated(page, name, lines):
    """Keep the part of a page between two markers the same as `lines`."""
    start, end = f"<!-- {name} start -->", f"<!-- {name} end -->"
    old = page.read_text()
    new = re.sub(f"{start}.*{end}", lambda _: "\n".join([start, *lines, end]), old, flags=re.S)
    if start not in old:
        errors.append(f"{page.relative_to(ROOT)}: the marker {start} is gone")
    elif new != old and "--write" in sys.argv:
        page.write_text(new)
    elif new != old:
        errors.append(f"{page.relative_to(ROOT)}: out of date, run make docs")


def decisions():
    rows = ["| No. | Decision | Status |", "|---|---|---|"]
    for number, path in enumerate(sorted(DECISIONS.glob("[0-9]*.md")), 1):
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
    generated(DECISIONS / "README.md", "index", rows)


def crates():
    rows = ["| Crate | What it is |", "|---|---|"]
    for path in sorted(ROOT.glob("crates/*/Cargo.toml")):
        about = tomllib.loads(path.read_text())["package"].get("description")
        if not about:
            errors.append(f"{path.relative_to(ROOT)}: needs a description")
        rows.append(f"| `{path.parent.name}` | {about} |")
        if path.parent.name.startswith("chipset-"):
            continue
        for source in path.parent.rglob("*.rs"):
            for number, line in enumerate(source.read_text().splitlines(), 1):
                if VENDORS.search(line):
                    errors.append(f"{source.relative_to(ROOT)}:{number}: names a chipset vendor, see decision 0013")
    generated(ROOT / "docs" / "architecture.md", "crates", rows)


def dependencies():
    lines = (ROOT / "Cargo.toml").read_text().splitlines()
    listed = lines[lines.index("[workspace.dependencies]") + 1:]
    for before, line in zip(["", *listed], listed):
        if line.startswith("["):
            break
        if line and not line.startswith(("#", "dot1os-")) and not before.startswith("#"):
            errors.append(f"Cargo.toml: {line.split()[0]} needs a comment above it that says what needs it")


def secrets():
    """No private key is in the repository, and nothing that a running lab wrote."""
    for name in git("ls-files").splitlines():
        if "/clab-" in name:
            errors.append(f"{name}: containerlab wrote this, and it does not belong here")
        elif (ROOT / name).is_file() and re.search(rb"^-----BEGIN [A-Z ]*PRIVATE KEY-----", (ROOT / name).read_bytes(), re.M):
            errors.append(f"{name}: is a private key")


def links():
    skip = {".worktrees", "target"}
    docs = (ROOT / "docs").resolve()
    for page in ROOT.rglob("*.md"):
        if skip & set(page.relative_to(ROOT).parts):
            continue
        in_docs = docs in page.resolve().parents
        for found in LINK.findall(page.read_text()):
            target = page.parent / "".join(found)
            if not target.exists():
                errors.append(f"{page.relative_to(ROOT)}: broken link {''.join(found)}")
            elif in_docs and docs not in target.resolve().parents and target.resolve() != docs:
                errors.append(f"{page.relative_to(ROOT)}: link leaves docs/ (use a GitHub URL): {''.join(found)}")


def examples():
    """The Rust in the documents is in the code, whatever its indentation."""
    squeeze = lambda text: "".join(text.split())
    code = "".join(squeeze(path.read_text()) for path in sorted(ROOT.glob("crates/**/*.rs")))
    for page in ("README.md", "docs/managers.md"):
        for example in re.findall(r"```rust\n(.*?)```", (ROOT / page).read_text(), re.S):
            if squeeze(example) not in code:
                errors.append(f"{page}: this example is not in the code: {example.strip().splitlines()[0]}")


def readme_is_for_everyone():
    """The README names no router and no chip. Those are in docs/routers.md."""
    names = {part for path in ROOT.glob("image/routers/*/") for part in path.name.split("-")} - {"small", "container"}
    names |= {"whw03", "velop", "unifi"}
    text = (ROOT / "README.md").read_text()
    for number, line in enumerate(text.splitlines(), 1):
        if VENDORS.search(line) or any(re.search(rf"\b{name}", line, re.I) for name in names):
            errors.append(f"README.md:{number}: names a router or a chip, which belongs in docs/routers.md")


def managers_use_the_sdk():
    """A manager says objects, and not text on the bus. The one that carries the bus to a
    controller hears it word by word."""
    without = {"bus", "core", "sdk", "speed"}
    for path in sorted(ROOT.glob("crates/*/src/**/*.rs")):
        name = path.relative_to(ROOT)
        code = path.read_text().split("#[cfg(test)]")[0]
        if name.parts[1] in without:
            continue
        for number, line in enumerate(code.splitlines(), 1):
            if re.search(r"collect::<(std::collections::)?BTree|BTree(Map|Set)::from\(", line):
                errors.append(f"{name}:{number}: sorts first, which costs 4 KB for each type. Use `gather`, see crates/bus")
            by_hand = r"\bSay::|\bDef::(config|status)\(" + ("" if "usp" in name.parts else r"|\bHear::")
            if re.search(by_hand, line):
                errors.append(f"{name}:{number}: speaks to the bus by hand. Describe an object and use `Bus`, see crates/sdk")


def models():
    """The models in this repository are right."""
    for path in sorted(ROOT.glob("image/routers/*/")):
        out = subprocess.run([sys.executable, ROOT / "image" / "model.py", path, "--check"], capture_output=True, text=True)
        if out.returncode:
            errors.extend(out.stderr.replace(f"{ROOT}/", "").strip().splitlines())


def pictures():
    """The managers in the two pictures are the ones that the code starts, and those that set
    up Linux are the ones with the right to."""
    managers = [json.loads(path.read_text()) for path in sorted(ROOT.glob("crates/dot1os/managers/*.json"))]
    for page, left_out in [("README.md", {"dhcp-server", "ssh", "proof"}), ("docs/architecture.md", {"proof"})]:
        drawn = [manager for manager in managers if manager["name"] not in left_out]
        names = lambda some: " & ".join(manager["name"] for manager in some)
        page = ROOT / page
        old = new = page.read_text()
        for row, wanted in [
            (r"^( +core <--> ).+$", names(drawn)),
            (r"^( +)\S.*( -->\|set up\| linux)$", names(one for one in drawn if "network" in one.get("rights", []))),
        ]:
            new, found = re.subn(row, lambda at: at[1] + wanted + "".join(at.groups()[1:]), new, flags=re.M)
            if found != 1:
                errors.append(f"{page.relative_to(ROOT)}: the picture has no row of managers")
        if new != old and "--write" in sys.argv:
            page.write_text(new)
        elif new != old:
            errors.append(f"{page.relative_to(ROOT)}: the picture and the managers differ, run make docs")


def numbers():
    """Keep the README and home page in step with the measurements."""
    readme, goals = (ROOT / "README.md").read_text(), (ROOT / "docs" / "goals.md").read_text()
    figures = {}
    for about, there, here in [
        ("start time", r"kernel-to-ready boot in under (\d+) seconds", r"\*\*Online in under (\d+) seconds"),
        ("memory", r"Memory in use, kernel included \| (\d+) MB", r"runs in (\d+) MB"),
        ("size", r"Emulated OS image \| ([\d.]+) MB", r"one file of ([\d.]+) MB"),
        ("speed", r"Hardware-offloaded NAT, 8 streams \| (\d+) Mbps", r"\[(\d+) Mbps\]"),
    ]:
        measured, said = re.search(there, goals), re.search(here, readme)
        if measured:
            figures[about] = measured[1]
        if not measured or not said or measured[1] != said[1]:
            errors.append(f"README.md: the {about} is not what docs/goals.md says")

    container = re.search(r"router in a container of ([\d.]+) MB", (ROOT / "docs/containers.md").read_text())
    if not container:
        errors.append("docs/containers.md: missing the size of the router container")
    elif "size" in figures and "memory" in figures:
        generated(ROOT / "docs/index.md", "measurements", [
            '<div class="dot1os-metrics" markdown="span">',
            f'[**{figures["size"]} <span>MB</span>** OS image in the emulator](goals.md#measured)',
            f'[**{figures["memory"]} <span>MB</span>** Emulated RAM use including Linux](goals.md#measured)',
            f'[**{container[1]} <span>MB</span>** A complete router in a container](containers.md)',
            '</div>',
        ])


def documents_move_with_code():
    base = git("merge-base", "HEAD", "origin/main")
    if not base:
        return
    changed = git("diff", "--name-only", base).splitlines() + git("ls-files", "-o", "--exclude-standard").splitlines()
    code = [name for name in changed if name.startswith("crates/")]
    documents = [name for name in changed if name.endswith(".md")]
    said = git("log", "--format=%B", f"{base}..HEAD")
    reason = re.search(r"^Docs-unchanged: \S", said, re.M)
    if code and not documents and not reason:
        errors.append("The code changed and no document did. See decision 0014.")
    feature = re.search(r"^feat(\(.*\))?!?: ", git("log", "--format=%s", f"{base}..HEAD"), re.M)
    if feature and "README.md" not in changed and not re.search(r"^Readme-unchanged: \S", said, re.M):
        errors.append("There is a new feature and the README is as it was. See decision 0014.")


def schema():
    """Validate docs/schema.json structure, secrets, reference parity, and freshness."""
    path = ROOT / "docs" / "schema.json"
    if not path.is_file():
        errors.append("docs/schema.json: missing, run make docs")
        return
    try:
        data = json.loads(path.read_text())
    except json.JSONDecodeError as exc:
        errors.append(f"docs/schema.json: invalid JSON ({exc})")
        return

    objects = data.get("objects")
    if data.get("schema_version") != 1 or not isinstance(data.get("data_model"), str) or not data.get("data_model"):
        errors.append("docs/schema.json: missing schema_version=1 or data_model")
        return
    if not isinstance(objects, dict) or not objects:
        errors.append("docs/schema.json: objects must be a non-empty object")
        return

    schema_paths = set()
    for obj_path, obj in objects.items():
        if not obj_path.startswith("Device.") or not obj_path.endswith("."):
            errors.append(f"docs/schema.json: invalid object path {obj_path}")
            continue
        for name, param in obj.get("parameters", {}).items():
            if param.get("type") == "secret" and "default" in param:
                errors.append(f"docs/schema.json: secret {obj_path}{name} must not include default")
            schema_paths.add(f"{obj_path}{name}")
        for name in obj.get("commands", {}):
            schema_paths.add(f"{obj_path}{name}")
        for name in obj.get("events", {}):
            full = f"{obj_path}{name}"
            if full != "Device.Boot!":
                schema_paths.add(full)

    ref_text = (ROOT / "docs" / "reference.md").read_text()
    dm_match = re.search(r"## Data model\n.*?\n\| Parameter \|[^\n]*\n\|---\|[^\n]*\n(.*?)(?:\n## |\Z)", ref_text, re.S)
    if not dm_match:
        errors.append("docs/reference.md: missing Data model table")
    else:
        ref_paths = set(re.findall(r"^\| `(Device\.[^`]+)` \|", dm_match[1], re.M))
        if schema_paths != ref_paths:
            only_schema = sorted(schema_paths - ref_paths)[:5]
            only_ref = sorted(ref_paths - schema_paths)[:5]
            errors.append(f"docs/schema.json: differs from docs/reference.md (extra={only_schema}, missing={only_ref})")

    if "--write" not in sys.argv:
        out = subprocess.run(
            ["cargo", "test", "-q", "--locked", "-p", "dot1os", "--test", "docs", "--", "the_schema_is_up_to_date"],
            cwd=ROOT,
            env=os.environ,
            capture_output=True,
            text=True,
        )
        if out.returncode != 0:
            errors.append("docs/schema.json: out of date, run make docs")


decisions()
crates()
dependencies()
links()
secrets()
examples()
numbers()
managers_use_the_sdk()
models()
pictures()
readme_is_for_everyone()
documents_move_with_code()
schema()
print("\n".join(errors) or "ok: decisions, crates, dependencies, links and documents")
sys.exit(bool(errors))
