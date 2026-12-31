#!/usr/bin/env python3
"""Says what an image is, and signs it. A controller can only upgrade a gateway to an image that somebody signed whom the
gateway knows. pack.sh does both, if it has a key.

sign.py <image> <key>...                                               signs an image, with one key or with several.
sign.py --label <made> <version> <provider> [--system <file>] <image>  puts what it is behind it, without a signature.
sign.py --key <key>                                                    makes an ML-DSA-65 key, and says what to put in a profile.
sign.py --verify <pub-key> <message> <signature>                       checks a raw signature against a public key.

Keys are FIPS 204 ML-DSA-65 (default) or ECDSA P-384 (SHA-384). Uses OpenSSL 3.5+ when it supports ML-DSA-65, and
falls back to dot1os-sign on older OpenSSL builds.
"""

import base64
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
MARK = b"dot1os image\n"
ML_DSA_65_OID = bytes.fromhex("0609608648016503040312")
ML_DSA_65_SPKI_PREFIX = bytes.fromhex("308207b2300b0609608648016503040312038207a100")
ML_DSA_65_SPKI_LEN = len(ML_DSA_65_SPKI_PREFIX) + 1952
P384_SPKI_PREFIX = bytes.fromhex("3076301006072a8648ce3d020106052b8104002203620004")
P384_SPKI_LEN = 120
_HAS_OPENSSL_MLDSA = None


def openssl(*words):
    done = subprocess.run(["openssl", *map(str, words)], capture_output=True)
    if done.returncode:
        lines = done.stderr.decode(errors="replace").strip().splitlines()
        sys.exit(f"openssl: {lines[-1] if lines else 'failed'}")
    return done.stdout


def has_openssl_mldsa():
    global _HAS_OPENSSL_MLDSA
    if _HAS_OPENSSL_MLDSA is None:
        done = subprocess.run(
            ["openssl", "list", "-signature-algorithms"],
            capture_output=True,
            text=True,
        )
        _HAS_OPENSSL_MLDSA = done.returncode == 0 and "ML-DSA-65" in done.stdout
    return _HAS_OPENSSL_MLDSA


def dot1os_sign_bin():
    for candidate in (
        REPO / "target" / "debug" / "dot1os-sign",
        REPO / "target" / "release" / "dot1os-sign",
    ):
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    found = shutil.which("dot1os-sign")
    if found:
        return found
    done = subprocess.run(
        ["cargo", "build", "-q", "--locked", "-p", "dot1os-sign"],
        cwd=REPO,
        capture_output=True,
        text=True,
    )
    if done.returncode:
        sys.exit(f"dot1os-sign build failed: {done.stderr.strip()}")
    return str(REPO / "target" / "debug" / "dot1os-sign")


def dot1os_sign(*words):
    done = subprocess.run([dot1os_sign_bin(), *map(str, words)], capture_output=True)
    if done.returncode:
        lines = done.stderr.decode(errors="replace").strip().splitlines()
        sys.exit(f"dot1os-sign: {lines[-1] if lines else 'failed'}")
    return done.stdout


def pem_der(path, expected_label=None):
    try:
        lines = [line.strip() for line in Path(path).read_text().splitlines() if line.strip()]
    except (OSError, UnicodeDecodeError):
        return None, None
    if len(lines) < 3 or not lines[0].startswith("-----BEGIN ") or not lines[0].endswith("-----"):
        return None, None
    kind = lines[0][len("-----BEGIN ") : -len("-----")]
    if lines[-1] != f"-----END {kind}-----":
        return None, None
    if expected_label and kind != expected_label:
        return None, None
    try:
        return kind, base64.b64decode("".join(lines[1:-1]), validate=True)
    except ValueError:
        return None, None


def is_mldsa65_der(der):
    return len(der) == ML_DSA_65_SPKI_LEN and der.startswith(ML_DSA_65_SPKI_PREFIX)


def is_p384_der(der):
    return len(der) == P384_SPKI_LEN and der.startswith(P384_SPKI_PREFIX)


def is_supported_pub(b64_text):
    try:
        der = base64.b64decode(b64_text, validate=True)
    except ValueError:
        return False
    return is_mldsa65_der(der) or is_p384_der(der)


def is_mldsa65_key_file(path):
    _kind, der = pem_der(path)
    return bool(der and ML_DSA_65_OID in der)


def split(data):
    """The image (FIT or TRX), the label text, and any trailing system payload (decision 0043)."""
    if data[:4] == b"2RDH" and len(data) >= 12:
        length = int.from_bytes(data[8:12], "big")
        if length < 256 or length > len(data):
            sys.exit("TRX image is cut short")
        return data[:length], data[length:], b""
    if data[:4] == b"HDR2" and len(data) >= 12:
        length = int.from_bytes(data[8:12], "little")
        if length < 256 or length > len(data):
            sys.exit("TRX image is cut short")
        return data[:length], data[length:], b""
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
    kind, der = pem_der(key)
    if kind == "PUBLIC KEY" and der and (is_mldsa65_der(der) or is_p384_der(der)):
        return base64.b64encode(der).decode("ascii")
    if is_mldsa65_key_file(key):
        if has_openssl_mldsa():
            return "".join(openssl("pkey", "-in", key, "-pubout").decode().splitlines()[1:-1])
        return dot1os_sign("pub", key).decode("ascii").strip()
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
            if is_mldsa65_key_file(key):
                if has_openssl_mldsa():
                    made = openssl("pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", text.name)
                else:
                    made = dot1os_sign("sign", key, text.name)
            else:
                made = openssl("dgst", "-sha384", "-sign", key, text.name)
        behind += b"signature " + base64.b64encode(made) + b"\n"
    path.write_bytes(image + behind + system)


def verify(pub_path, msg_path, sig_path):
    kind, der = pem_der(pub_path, "PUBLIC KEY")
    if kind != "PUBLIC KEY" or not der:
        sys.exit(f"{pub_path} is not a public key PEM")
    if is_mldsa65_der(der):
        if has_openssl_mldsa():
            openssl("pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", pub_path, "-in", msg_path, "-sigfile", sig_path)
        else:
            dot1os_sign("verify", pub_path, msg_path, sig_path)
        return
    if is_p384_der(der):
        openssl("dgst", "-sha384", "-verify", pub_path, "-signature", sig_path, msg_path)
        return
    sys.exit(f"{pub_path} is neither ML-DSA-65 nor P-384")


def keygen(out_path):
    if Path(out_path).exists():
        sys.exit(f"{out_path} is there already, and gateways may need it")
    os.umask(0o077)
    if has_openssl_mldsa():
        openssl("genpkey", "-algorithm", "ML-DSA-65", "-out", out_path)
        Path(f"{out_path}.pub").write_bytes(openssl("pkey", "-in", out_path, "-pubout"))
    else:
        dot1os_sign("keygen", out_path)
    print(
        f"{out_path} signs images. Keep it, and a copy of it, where nobody else can read it: without it, no gateway that knows only this key can be upgraded."
    )
    print(f'{out_path}.pub is for everybody. In a profile: [images] keys = ["{Path(out_path).name}.pub"]')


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
        keygen(words[1])
    elif len(words) == 4 and words[0] == "--verify":
        verify(Path(words[1]), Path(words[2]), Path(words[3]))
    elif len(words) >= 2 and not words[0].startswith("--"):
        sign(Path(words[0]), words[1:])
    else:
        sys.exit(__doc__)
