#!/usr/bin/env python3
"""Tests of drop-old-cache.sh, with a stand-in for docker. Run by `make test`."""

import os
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent

# Created, id, tag, and how many tags name the image.
IMAGES = [
    ("2026-01-05 10:00:00 +0000 UTC", "sha256:e", "virt-eeeeeeeeeeeeeeee", 2),
    ("2026-01-04 10:00:00 +0000 UTC", "sha256:d", "virt-dddddddddddddddd", 1),
    ("2026-01-03 10:00:00 +0000 UTC", "sha256:c", "virt-cccccccccccccccc", 1),
    ("2026-01-02 10:00:00 +0000 UTC", "sha256:b", "virt-bbbbbbbbbbbbbbbb", 2),
    ("2026-01-01 10:00:00 +0000 UTC", "sha256:a", "virt-aaaaaaaaaaaaaaaa", 1),
    ("2026-01-01 09:00:00 +0000 UTC", "sha256:f", "filogic-ffffffffffffffff", 1),
    ("2026-01-01 08:00:00 +0000 UTC", "sha256:g", "virtual-0000000000000000", 1),
]

DOCKER = """#!/bin/sh
case "$1 $2" in
"image ls") cat "$FAKE/list" ;;
"image inspect") for id; do :; done; cat "$FAKE/tags-${id#sha256:}" ;;
"image rm") echo "$3" >>"$FAKE/removed" ;;
*) exit 1 ;;
esac
"""


def dropped(key):
    with tempfile.TemporaryDirectory() as fake:
        fake = Path(fake)
        (fake / "docker").write_text(DOCKER)
        (fake / "docker").chmod(0o755)
        # Not in order of age, as nothing promises that docker lists them so.
        (fake / "list").write_text("".join(f"{at}\t{i}\t{tag}\n" for at, i, tag, _ in reversed(IMAGES)))
        for _, i, _, tags in IMAGES:
            (fake / f"tags-{i.removeprefix('sha256:')}").write_text(f"{tags}\n")
        (fake / "removed").write_text("")
        env = dict(os.environ, PATH=f"{fake}:{os.environ['PATH']}", FAKE=str(fake))
        subprocess.run([HERE / "drop-old-cache.sh", "dot1os-cache-kernel", key], env=env, check=True, capture_output=True)
        return (fake / "removed").read_text().split()


# The two newest stay. Of the rest, the one a tree still uses stays, and no other chip is touched.
assert dropped("virt") == ["dot1os-cache-kernel:virt-cccccccccccccccc", "dot1os-cache-kernel:virt-aaaaaaaaaaaaaaaa"], dropped("virt")
assert dropped("filogic") == []

print("ok: old cache images")
