#!/usr/bin/env python3
"""Tests of model.py. Run by `make test`."""

import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
GOOD = """
[router]
maker = "Somebody"
model = "Test"
chip = "virt"
memory_mb = 64
country = "GB"

[ports]
5 = { label = "WAN", at = "virtio0" }
2 = { at = "virtio2" }

[radios]
6 = { at = "hwsim0", OperatingFrequencyBand = "6GHz" }

[image]
most_bytes = 6291456

[start]
"IP.Interface.10.IPv4Address.1" = { IPAddress = "192.0.2.1", SubnetMask = "255.255.255.0" }
"IP.Interface.10" = { LowerLayers = "Ethernet.Interface.5" }
"WiFi.SSID.6" = { SSID = "Main", LowerLayers = "WiFi.Radio.6" }
"X_02D105_Lights.1" = { Colour = "green" }
"""


def run(text, settings=None):
    """What model.py says about this file, and the rows it makes."""
    with tempfile.TemporaryDirectory() as folder:
        model, own, out = (Path(folder) / name for name in ("model", "own", "out"))
        for path in (model, own, out):
            path.mkdir()
        (model / "router.toml").write_text(text)
        if settings:
            (own / "router.toml").write_text(settings)
        done = subprocess.run([sys.executable, HERE / "model.py", model, own, out], capture_output=True, text=True)
        rows = json.loads((out / "first.json").read_text()) if done.returncode == 0 else []
        return done.stderr, {f"{row['table']}{row['number']}": row for row in rows}, [row["table"] for row in rows]


said, rows, order = run(GOOD)
assert not said, said
assert rows["Device.Ethernet.Interface.5"]["place"] == "virtio0"
assert rows["Device.Ethernet.Interface.5"]["values"] == {"Alias": "cpe-WAN"}
assert rows["Device.WiFi.Radio.6"]["values"] == {"OperatingFrequencyBand": "6GHz", "RegulatoryDomain": "GB"}
assert rows["Device.IP.Interface.10"]["values"] == {"LowerLayers": "Device.Ethernet.Interface.5"}
assert order.index("Device.IP.Interface.") < order.index("Device.IP.Interface.10.IPv4Address.")

# One gateway says what is different.
said, rows, _ = run(GOOD, '[router]\ncountry = "DE"\n[start]\n"IP.Interface.10.IPv4Address.1" = { IPAddress = "198.51.100.1" }')
assert not said, said
assert rows["Device.WiFi.Radio.6"]["values"]["RegulatoryDomain"] == "DE"
assert rows["Device.IP.Interface.10.IPv4Address.1"]["values"] == {"IPAddress": "198.51.100.1", "SubnetMask": "255.255.255.0"}

# Firmware is named by where Linux looks for it, and comes from anywhere.
FIRMWARE = f"""[[wifi.firmware]]
file = "maker/radio.bin"
from = "https://firmware.example/radio.bin"
sha256 = "{"ab" * 32}"

[image]"""
WITH = GOOD.replace("[image]", FIRMWARE)
assert not run(WITH)[0], run(WITH)[0]
for old, new, line, why in [
    ('"maker/radio.bin"', '"../radio.bin"', 17, "where Linux looks for it"),
    ('from = "https:', 'from = "http:', 18, "an https:// address, or a file beside"),
    ("abab", "xyz", 19, "64 hexadecimal digits"),
    ("sha256 =", "sha =", 19, "has no sha"),
]:
    said, _, _ = run(WITH.replace(old, new, 1))
    assert why in said and f"router.toml:{line}: " in said, f"{new}: {said}"

for old, new, line, why in [
    ("[ports]", "[ports", 9, "line 9"),
    ('chip = "virt"', 'chip = "vlrt"', 5, "there is no chip vlrt"),
    ('chip = "virt"', "", 2, "has to say chip"),
    ("memory_mb = 64", 'memory_mb = "64"', 6, "is a number"),
    ("memory_mb = 64", "memory = 64", 6, "has no memory"),
    ('maker = "Somebody"', "", 2, "has to say maker"),
    ('maker = "Somebody"', 'maker = "Some\\nbody"', 3, "text on one line"),
    ('model = "Test"', f'model = "{"x" * 65}"', 4, "up to 64"),
    ('model = "Test"', 'model = "Test"\noui = "2d105"', 5, "six hexadecimal digits"),
    ("[image]", "[imag]", 16, "no section [imag]"),
    ('at = "virtio2"', 'at = "virtio0"', 11, "same place as 5"),
    ('2 = { at = "virtio2" }', "2 = { }", 11, "where it is"),
    ("2 = {", "0 = {", 11, "not a number from 1"),
    ('"Ethernet.Interface.5" }', '"Ethernet.Interface.3" }', 21, "is not there"),
    ('"Ethernet.Interface.5" }', '"WiFi.Radio.6" }', 21, "It is a row, such as Ethernet.Interface.1"),
    ('IPAddress = "192.0.2.1"', 'IPAddress = "192.0.2"', 20, "It is IPv4 address"),
    ('IPAddress = "192.0.2.1"', 'Address = "192.0.2.1"', 20, "has no Address"),
    ('SSID = "Main"', 'SSID = "Main", Status = "Up"', 22, "cannot be set"),
    ('"IP.Interface.10" =', '"IP.Interface.11" =', 20, "is inside IP.Interface.10"),
    ('"WiFi.SSID.6" =', '"WiFi.SSID" =', 22, "is not a row"),
    ('"WiFi.SSID.6" =', '"WiFi.Name.6" =', 22, "no table WiFi.Name."),
    ('"WiFi.SSID.6" =', '"WiFi.Radio.7" =', 22, "belongs in [ports] or [radios]"),
]:
    assert old in GOOD, old
    said, _, _ = run(GOOD.replace(old, new, 1))
    assert why in said and (f"router.toml:{line}: " in said or "line " in why), f"{new}: {said}"

# The example that people begin with is right.
page = (HERE.parent / "docs" / "routers.md").read_text()
said, rows, _ = run(page.split("```toml\n")[1].split("```")[0])
assert not said and rows["Device.WiFi.Radio.5"]["values"]["Channel"] == "36", said

# Each manager has a user of its own, and a maker's takes the place of ours.
with tempfile.TemporaryDirectory() as folder:
    ours, theirs = Path(folder) / "ours", Path(folder) / "theirs"
    for path in (ours, theirs):
        path.mkdir()

    def users(*files):
        for path, name, about in files:
            (path / name).write_text(about)
        return subprocess.run([sys.executable, HERE / "users.py", ours, theirs], capture_output=True, text=True)

    lines = users(
        (ours, "a.json", '{"name": "a", "user": 101}'),
        (ours, "b.json", '{"name": "b", "root": true}'),
        (theirs, "x.json", '{"name": "a", "user": 200}'),
        (theirs, "wrong.json", "nonsense"),
    ).stdout.splitlines()
    assert lines == ["root:x:0:0:root:/root:/bin/sh", "a:x:200:200::/:"], lines
    done = users((theirs, "y.json", '{"name": "y", "user": 200}'))
    assert done.returncode and "a and y have the same user, 200" in done.stderr, done.stderr

# It is what the model says it is, or there is no image. A folder is made before what is in it.
with tempfile.TemporaryDirectory() as folder:
    here = Path(folder)
    (here / "radio.bin").write_bytes(b"for a radio")

    def firmware(**about):
        one = {"file": "maker/a/radio.bin", "from": str(here / "radio.bin"), **about}
        (here / "list").write_text(json.dumps([one]))
        return subprocess.run([sys.executable, HERE / "firmware.py", here / "list", here / "out"], capture_output=True, text=True)

    right = hashlib.sha256(b"for a radio").hexdigest()
    done = firmware(sha256=right)
    assert done.stdout.splitlines() == [
        "dir /lib/firmware/maker 755 0 0",
        "dir /lib/firmware/maker/a 755 0 0",
        "file /lib/firmware/maker/a/radio.bin /work/firmware/maker/a/radio.bin 644 0 0",
    ], done
    assert (here / "out" / "maker" / "a" / "radio.bin").read_bytes() == b"for a radio"
    done = firmware(sha256="0" * 64)
    assert done.returncode and right in done.stderr, done
    done = firmware(sha256=right, board="mine")
    assert done.returncode and "not a file of boards" in done.stderr, done

print("ok: models, users and firmware")
