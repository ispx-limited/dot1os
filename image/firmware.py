#!/usr/bin/env python3
"""Gets the firmware that the radios of a model need: firmware.py <list> <output folder>

The list is what model.py made of [[wifi.firmware]]. What comes from the internet is kept in
~/.cache/dot1os by its checksum, so it is fetched once. On standard output is what the kernel's
gen_init_cpio needs to put the files in an image, with the output folder as /work/firmware.

Python's standard library only.
"""

import hashlib
import json
import os
import struct
import sys
import urllib.request
from pathlib import Path

CACHE = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "dot1os"
MAGIC = b"QCA-ATH10K-BOARD\0"


def get(source, wanted):
    """The bytes of a file here or on the internet. They have to be the ones with this checksum."""
    kept = CACHE / wanted
    online = source.startswith("https://")
    if online and kept.exists():
        source, online = str(kept), False
    if online:
        with urllib.request.urlopen(source, timeout=60) as answer:
            data = answer.read()
    else:
        data = Path(source).read_bytes()
    found = hashlib.sha256(data).hexdigest()
    if found != wanted:
        sys.exit(f"{source}: its sha256 is {found}, and the model says {wanted}")
    if online:
        CACHE.mkdir(parents=True, exist_ok=True)
        part = kept.with_suffix(f".{os.getpid()}")
        part.write_bytes(data)
        part.rename(kept)
    return data


def parts(data):
    """Pieces of a type, a length and a body that is filled up to four bytes."""
    at = 0
    while at + 8 <= len(data):
        kind, length = struct.unpack_from("<II", data, at)
        end = at + 8 + (length + 3) // 4 * 4
        yield kind, data[at + 8 : at + 8 + length], data[at:end]
        at = end


def only(data, board, name):
    """Keeps the data of one board in a file that has it for hundreds."""
    start = (len(MAGIC) + 3) // 4 * 4
    if not data.startswith(MAGIC):
        sys.exit(f"{name}: not a file of boards, so leave out `board`")
    ending = b"variant=" + board.encode()
    kept = [
        whole
        for _, body, whole in parts(data[start:])
        if any(kind == 0 and text.endswith(ending) for kind, text, _ in parts(body))
    ]
    if not kept:
        sys.exit(f"{name}: no data for {board}")
    return data[:start] + b"".join(kept)


def main(wanted, output):
    folders = []
    for one in json.loads(Path(wanted).read_text()):
        name = one["file"]
        data = get(one["from"], one["sha256"])
        if "board" in one:
            data = only(data, one["board"], name)
        place = Path(output) / name
        place.parent.mkdir(parents=True, exist_ok=True)
        place.write_bytes(data)
        for folder in reversed(Path(name).parents[:-1]):
            if folder not in folders:
                folders.append(folder)
                print(f"dir /lib/firmware/{folder} 755 0 0")
        print(f"file /lib/firmware/{name} /work/firmware/{name} 644 0 0")


if __name__ == "__main__":
    main(*sys.argv[1:])
