#!/usr/bin/env python3
"""Says what an image is, and signs it. A controller can only upgrade a gateway to an image that somebody signed whom the
gateway knows. pack.sh does both, if it has a key.

sign.py <image> <key>...                                             signs an image, with one key or with several.
sign.py --label <made> <version> <provider> [--system <file>] <image>  puts what it is behind it, without a signature.
sign.py --key <key>                                                  makes a key, and says what to put in a profile.

A key is a file, and is on the curve P-256. It needs `openssl` on this machine.
"""

import base64
import hashlib
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

MARK = b"dot1os image\n"


def openssl(*words):
    done = subprocess.run(["openssl", *map(str, words)], capture_output=True)
    if done.returncode:
        sys.exit(f"openssl: {done.stderr.decode(errors='replace').strip().splitlines()[-1]}")
    return done.stdout


def split(data):
    """The kernel FIT image, the label text, and any trailing system payload (decision 0043)."""
    if data[:4] != b"\xd0\x0d\xfe\xed":
        sys.exit("this is no image for a router with two systems")
    length = int.from_bytes(data[4:8], "big")
    image, behind = data[:length], data[length:]
    match = re.search(rb"^system_size (\d+)\n", behind, flags=re.M)
    if match:
        sys_size = int(match.group(1))
        if sys_size > len(behind):
            sys.exit("system payload is cut short")
        if sys_size > 0:
            return image, behind[:-sys_size], behind[-sys_size:]
    return image, behind, b""


def public(key):
    """The half of a key that everybody may know, as a gateway has it: on one line."""
    return "".join(openssl("pkey", "-in", key, "-pubout").decode().splitlines()[1:-1])


def label(path, made, version, provider, system_path=None):
    if not re.fullmatch(r"[\w.+-]{1,32}", version, re.A) or not re.fullmatch(r"[\w.-]{0,64}", provider, re.A):
        sys.exit("a version and the name of a provider are letters, digits, and . _ -")
    image, _, _ = split(path.read_bytes())
    system = Path(system_path).read_bytes() if system_path else b""
    lines = f"size {len(image)}\nsha256 {hashlib.sha256(image).hexdigest()}\n"
    if system:
        lines += f"system_size {len(system)}\nsystem_sha256 {hashlib.sha256(system).hexdigest()}\n"
    lines += f"made {int(made)}\nversion {version}\nprovider {provider}\n"
    path.write_bytes(image + MARK + lines.encode() + system)


def sign(path, keys):
    image, behind, system = split(path.read_bytes())
    if not behind.startswith(MARK):
        sys.exit(f"{path} does not say what it is. Make it with pack.sh")
    signed = re.split(rb"^signature ", behind, maxsplit=1, flags=re.M)[0]
    for key in keys:
        with tempfile.NamedTemporaryFile() as text:
            text.write(signed)
            text.flush()
            made = openssl("dgst", "-sha256", "-sign", key, text.name)
        behind += b"signature " + base64.b64encode(made) + b"\n"
    path.write_bytes(image + behind + system)


if __name__ == "__main__":
    words = sys.argv[1:]
    if len(words) >= 5 and words[0] == "--label":
        if len(words) == 5:
            label(Path(words[4]), *words[1:4])
        elif len(words) == 7 and words[4] == "--system":
            label(Path(words[6]), words[1], words[2], words[3], words[5])
        else:
            sys.exit(__doc__)
    elif len(words) == 2 and words[0] == "--key":
        if Path(words[1]).exists():
            sys.exit(f"{words[1]} is there already, and gateways may need it")
        os.umask(0o077)
        openssl("genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256", "-out", words[1])
        Path(f"{words[1]}.pub").write_bytes(openssl("pkey", "-in", words[1], "-pubout"))
        print(f"{words[1]} signs images. Keep it, and a copy of it, where nobody else can read it: without it, no gateway that knows only this key can be upgraded.")
        print(f'{words[1]}.pub is for everybody. In a profile: [images] keys = ["{Path(words[1]).name}.pub"]')
    elif len(words) >= 2 and not words[0].startswith("--"):
        sign(Path(words[0]), words[1:])
    else:
        sys.exit(__doc__)
