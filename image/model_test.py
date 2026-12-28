#!/usr/bin/env python3
"""Tests of model.py. Run by `make test`."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
GOOD = """
[router]
name = "Test"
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

for old, new, line, why in [
    ("[ports]", "[ports", 8, "line 8"),
    ('chip = "virt"', 'chip = "vlrt"', 4, "there is no chip vlrt"),
    ('chip = "virt"', "", 2, "has to say chip"),
    ("memory_mb = 64", 'memory_mb = "64"', 5, "is a number"),
    ("memory_mb = 64", "memory = 64", 5, "has no memory"),
    ("[image]", "[imag]", 15, "no section [imag]"),
    ('at = "virtio2"', 'at = "virtio0"', 10, "same place as 5"),
    ('2 = { at = "virtio2" }', "2 = { }", 10, "where it is"),
    ("2 = {", "0 = {", 10, "not a number from 1"),
    ('"Ethernet.Interface.5" }', '"Ethernet.Interface.3" }', 20, "is not there"),
    ('"Ethernet.Interface.5" }', '"WiFi.Radio.6" }', 20, "It is a row, such as Ethernet.Interface.1"),
    ('IPAddress = "192.0.2.1"', 'IPAddress = "192.0.2"', 19, "It is IPv4 address"),
    ('IPAddress = "192.0.2.1"', 'Address = "192.0.2.1"', 19, "has no Address"),
    ('SSID = "Main"', 'SSID = "Main", Status = "Up"', 21, "cannot be set"),
    ('"IP.Interface.10" =', '"IP.Interface.11" =', 19, "is inside IP.Interface.10"),
    ('"WiFi.SSID.6" =', '"WiFi.SSID" =', 21, "is not a row"),
    ('"WiFi.SSID.6" =', '"WiFi.Name.6" =', 21, "no table WiFi.Name."),
    ('"WiFi.SSID.6" =', '"WiFi.Radio.7" =', 21, "belongs in [ports] or [radios]"),
]:
    assert old in GOOD, old
    said, _, _ = run(GOOD.replace(old, new, 1))
    assert why in said and (f"router.toml:{line}: " in said or "line " in why), f"{new}: {said}"

# The example that people begin with is right.
page = (HERE.parent / "docs" / "routers.md").read_text()
said, rows, _ = run(page.split("```toml\n")[1].split("```")[0])
assert not said and rows["Device.WiFi.Radio.5"]["values"]["Channel"] == "36", said

print("ok: models")
