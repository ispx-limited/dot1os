#!/usr/bin/env python3
"""Keeps the data of one board in a file that has it for hundreds: board.py <board-2.bin> <variant>"""

import struct
import sys

MAGIC = b"QCA-ATH10K-BOARD\0"


def parts(data):
    """Pieces of a type, a length and a body that is filled up to four bytes."""
    at = 0
    while at + 8 <= len(data):
        kind, length = struct.unpack_from("<II", data, at)
        end = at + 8 + (length + 3) // 4 * 4
        yield kind, data[at + 8 : at + 8 + length], data[at:end]
        at = end


name, variant = sys.argv[1], sys.argv[2].encode()
data = open(name, "rb").read()
start = (len(MAGIC) + 3) // 4 * 4
if not data.startswith(MAGIC):
    sys.exit(f"{name}: not a file of boards")
kept = [
    whole
    for _, body, whole in parts(data[start:])
    if any(kind == 0 and text.endswith(b"variant=" + variant) for kind, text, _ in parts(body))
]
if not kept:
    sys.exit(f"{name}: no data for {variant.decode()}")
open(name, "wb").write(data[:start] + b"".join(kept))
print(f"{len(kept)} boards kept, {start + sum(map(len, kept))} bytes")
