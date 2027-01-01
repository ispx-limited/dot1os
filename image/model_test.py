#!/usr/bin/env python3
"""Tests of model.py. Run by `make test`."""

import base64
import hashlib
import json
import os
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

# Where the factory wrote the serial number takes two lines.
assert not run(GOOD + '[flash]\nfactory = "devinfo"\nfactory_serial = "serial"\n')[0]
assert "factory needs factory_serial beside it" in run(GOOD + '[flash]\nfactory = "devinfo"\n')[0]
# UBI persistent settings require partition and volume names.
assert not run(GOOD + '[flash]\nsettings = "ubi:ubi:config"\n')[0]
assert "ubi:<partition>:<volume>" in run(GOOD + '[flash]\nsettings = "ubi:ubi"\n')[0]
assert "ubi:<partition>:<volume>" in run(GOOD + '[flash]\nsettings = "ubi:ubi:a:b"\n')[0]

# Whoever is at home can log in, in an image with SSH, and nobody else without a row for it.
HOUSE = GOOD.replace('"IP.Interface.10" = { LowerLayers', '"IP.Interface.10" = { Alias = "home", LowerLayers')
with tempfile.TemporaryDirectory() as folder:
    here = Path(folder)
    for name in ("model", "own", "out"):
        (here / name).mkdir()

    def logins(model, settings=""):
        (here / "model" / "router.toml").write_text(model)
        (here / "own" / "router.toml").write_text(settings)
        done = subprocess.run([sys.executable, HERE / "model.py", here / "model", here / "own", here / "out"], capture_output=True, text=True)
        assert not done.returncode, done.stderr
        rows = json.loads((here / "out" / "first.json").read_text())
        return done.stderr, {row["number"]: row["values"] for row in rows if row["table"] == "Device.SSH.Server."}

    assert logins(HOUSE)[1] == {}, "there is no SSH in it"
    (here / "own" / "authorized_keys").write_text("key")
    mine = logins(HOUSE)[1]
    assert mine[1]["Interface"] == "Device.IP.Interface.10" and mine[1]["AllowAllIPv6"] == "true" and len(mine) == 1, mine
    office = '[start]\n"SSH.Server.2" = { Enable = true, AllowRootLogin = true, IPv4AllowedSourcePrefix = ["192.0.2.0/24"] }\n'
    assert sorted(logins(HOUSE, office)[1]) == [1, 2]
    assert logins(HOUSE, office.replace("Server.2", "Server.1"))[1][1].get("Interface") is None, "it takes the place of ours"
    said, mine = logins(GOOD)
    assert "nobody can log in" in said and not mine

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
    ('"WiFi.SSID.6" =', '"WiFi.Radio.7" =', 22, "belongs in [ports], [radios] or [leds]"),
]:
    assert old in GOOD, old
    said, _, _ = run(GOOD.replace(old, new, 1))
    assert why in said and (f"router.toml:{line}: " in said or "line " in why), f"{new}: {said}"

# LEDs are hardware rows in [leds], while CycleElement rows may live in [start].
LEDS_MODEL = GOOD.replace(
    "[image]",
    '[leds]\n1 = { label = "power", at = "green:power", Name = "Power", X_ISPX-CO_Trigger = "default-on" }\n'
    '2 = { label = "wan", at = "blue:wan", Name = "WAN", X_ISPX-CO_Trigger = "wan" }\n\n[image]',
).replace(
    '"X_02D105_Lights.1" = { Colour = "green" }',
    '"X_02D105_Lights.1" = { Colour = "green" }\n"LEDs.LED.1.CycleElement.1" = { Alias = "boot", Order = 1, Duration = 200 }',
)
said, rows, _ = run(LEDS_MODEL)
assert not said, said
assert rows["Device.LEDs.LED.1"]["place"] == "green:power"
assert rows["Device.LEDs.LED.1"]["values"] == {
    "Alias": "cpe-power",
    "Name": "Power",
    "X_ISPX-CO_Trigger": "default-on",
}
assert rows["Device.LEDs.LED.2"]["place"] == "blue:wan"
assert rows["Device.LEDs.LED.1.CycleElement.1"]["values"]["Alias"] == "boot"
said, _, _ = run(LEDS_MODEL + '\n"LEDs.LED.3" = { Name = "Bad" }\n')
assert "belongs in [ports], [radios] or [leds]" in said, said

# diag-leds walks LEDs, prints a [leds] block, and restores saved triggers and brightness.
with tempfile.TemporaryDirectory() as folder:
    led_root = Path(folder)
    for name, max_b, trig, bright in [
        ("green:power", "255", "none [default-on] timer\n", "255"),
        ("blue:wan", "1", "[none] default-on netdev\n", "1"),
        ("green:wlan", "1", "none timer [phy0tpt]\n", "0"),
    ]:
        d = led_root / name
        d.mkdir()
        (d / "max_brightness").write_text(f"{max_b}\n")
        (d / "trigger").write_text(trig)
        (d / "brightness").write_text(f"{bright}\n")
        if "timer" in trig:
            (d / "delay_on").write_text("500\n")
            (d / "delay_off").write_text("500\n")
    done = subprocess.run(
        ["sh", str(HERE / "diag" / "leds.sh"), "--auto", "0"],
        env={**os.environ, "LEDS_DIR": str(led_root)},
        capture_output=True,
        text=True,
    )
    assert done.returncode == 0, done.stderr
    assert "[leds]" in done.stdout
    assert 'at = "green:power"' in done.stdout
    assert 'at = "blue:wan"' in done.stdout
    assert 'at = "green:wlan"' in done.stdout
    assert (led_root / "green:power" / "trigger").read_text().strip() == "default-on"
    assert (led_root / "blue:wan" / "trigger").read_text().strip() == "none"
    assert (led_root / "blue:wan" / "brightness").read_text().strip() == "1"
    assert (led_root / "green:wlan" / "trigger").read_text().strip() == "phy0tpt"

# The example that people begin with is right.
page = (HERE.parent / "docs" / "routers.md").read_text()
said, rows, _ = run(page.split("```toml\n")[1].split("```")[0])
assert not said and rows["Device.WiFi.Radio.5"]["values"]["Channel"] == "36", said

# A profile is for every model. It names what differs from one to the other, and its mistakes are said with its own lines.
ISP = """[trust]
authority = "ca.pem"
[defaults]
"MQTT.Client.4" = { Alias = "main", BrokerAddress = "usp.isp.example", TransportProtocol = "TLS" }
"LocalAgent.Controller.acs.MTP.1" = { MQTT.Reference = "main" }
"LocalAgent.Controller.7" = { Alias = "acs", EndpointID = "self::isp" }
"DeviceInfo.ProvisioningCode" = "isp"
"DeviceInfo" = { FriendlyName = "Router" }
"PPP.Interface.1" = { Alias = "login", LowerLayers = "WAN", Password = { env = "TEST_PASSWORD" } }
"IP.Interface.out" = { LowerLayers = "login" }
"IP.Interface.home.IPv4Address.1" = { IPAddress = { file = "address" } }
"""
NAMED = GOOD.replace('"IP.Interface.10" = {', '"IP.Interface.3" = { Alias = "out" }\n"IP.Interface.10" = { Alias = "home",')


def profile(text, model=NAMED, settings="", **variables):
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        for name, content in [("router.toml", model), ("isp.toml", text), ("ca.pem", "-----BEGIN CERTIFICATE-----"), ("address", "10.0.0.1\n")]:
            (folder / name).write_text(content)
        (folder / "own").mkdir()
        (folder / "own" / "router.toml").write_text(settings)
        (folder / "out").mkdir()
        call = [sys.executable, HERE / "model.py", folder, folder / "own", folder / "out", folder / "isp.toml"]
        done = subprocess.run(call, capture_output=True, text=True, env={**os.environ, **variables})
        if done.returncode:
            return done.stderr, {}, ""
        rows = {f"{row['table']}{row.get('number', '')}": row["values"] for row in json.loads((folder / "out" / "first.json").read_text())}
        return done.stderr, rows, (folder / "out" / "model.conf").read_text() + (folder / "out" / "model.sh").read_text()


said, rows, conf = profile(ISP, TEST_PASSWORD="s3cret")
assert not said, said
assert rows["Device.DeviceInfo."] == {"ProvisioningCode": "isp", "FriendlyName": "Router"}
assert rows["Device.PPP.Interface.1"] == {"Alias": "login", "LowerLayers": "Device.Ethernet.Interface.5", "Password": "s3cret"}
assert rows["Device.IP.Interface.3"] == {"Alias": "out", "LowerLayers": "Device.PPP.Interface.1"}
assert rows["Device.IP.Interface.10.IPv4Address.1"] == {"IPAddress": "10.0.0.1", "SubnetMask": "255.255.255.0"}
assert "/ca.pem" in conf, conf
assert rows["Device.LocalAgent.Controller.7.MTP.1"] == {"MQTT.Reference": "Device.MQTT.Client.4"}
said, rows, _ = profile(ISP, settings='[start]\n"DeviceInfo.ProvisioningCode" = "one"', TEST_PASSWORD="x")
assert rows["Device.DeviceInfo."]["ProvisioningCode"] == "one", "one gateway says something else"
said, rows, _ = profile(ISP.replace('{ env = "TEST_PASSWORD" }', '"open"'))
assert "isp.toml:9: warning: Password is written here" in said and rows, said
for old, new, line, why in [
    ("", "", 9, "in the variable TEST_PASSWORD, which is not set"),
    ('file = "address"', 'file = "nothing"', 11, "which cannot be read"),
    ('"WAN"', '"FIBRE"', 9, "It is a row"),
    ("IP.Interface.out", "IP.Interface.in", 10, "there is no IP.Interface.in here. There is home, out"),
    ("ProvisioningCode", "Provisioning", 7, "is not a row"),
    ("FriendlyName", "UpTime", 8, "cannot be set"),
    ('"TLS"', '"SSL"', 4, "It is one of TCP/IP, TLS"),
    ('"main" }', '"spare" }', 5, "It is a row"),
    ("ca.pem", "address", 2, "the certificates of those"),
    ("[defaults]", "[ports]", 3, "there is no section [ports]"),
]:
    variables = {"TEST_PASSWORD": "x"} if new else {}
    said, _, _ = profile(ISP.replace(old, new, 1) if new else ISP, **variables)
    assert why in said and f"isp.toml:{line}: " in said, f"{new}: {said}"

# The example that providers begin with is right for every model that has names.
page = (HERE.parent / "docs" / "profile.md").read_text().split("```toml\n")[1].split("```")[0]
for model, wan in (("linksys-whw03v2", 2), ("container", 1)):
    with tempfile.TemporaryDirectory() as folder:
        (Path(folder) / "isp.toml").write_text(page)
        call = [sys.executable, HERE / "model.py", HERE / "routers" / model, folder, folder, folder]
        done = subprocess.run(call, capture_output=True, text=True, env={**os.environ, "PPPOE_PASSWORD": "x"})
        assert not done.returncode and not done.stderr, done.stderr
        rows = json.loads((Path(folder) / "first.json").read_text())
        login = next(row["values"] for row in rows if row["table"] == "Device.PPP.Interface.")
        assert login["LowerLayers"] == f"Device.Ethernet.Interface.{wan}", login
        assert sum(row["table"] == "Device.MQTT.Client." for row in rows) == 2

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

# Whose signature counts is in the profile. A key is made, signs, and is known to the image.
with tempfile.TemporaryDirectory() as folder:
    here = Path(folder)
    for name in ("model", "own", "out"):
        (here / name).mkdir()
    (here / "model" / "router.toml").write_text(GOOD)

    def tool(*words):
        return subprocess.run([sys.executable, *map(str, words)], capture_output=True, text=True)

    def profile(text):
        (here / "isp.toml").write_text(f"[images]\n{text}\n")
        return tool(HERE / "model.py", here / "model", here / "own", here / "out", here / "isp.toml")

    assert tool(HERE / "sign.py", "--key", here / "ours.pem").returncode == 0
    assert (here / "ours.pem").stat().st_mode & 0o77 == 0, "nobody else can read it"
    assert "there already" in tool(HERE / "sign.py", "--key", here / "ours.pem").stderr
    done = profile('keys = ["ours.pem.pub"]\nprovider = "isp-a"\nversion = "1.2.0"\noldest = "2027-01-31"')
    assert not done.returncode, done.stderr
    row = json.loads((here / "out" / "first.json").read_text())[-1]
    public = "".join((here / "ours.pem.pub").read_text().splitlines()[1:-1])
    assert row == {"table": "Device.DeviceInfo.X_ISPX-CO_ImageKey.", "number": 1, "values": {"Alias": "cpe-ours", "Key": public}}, row
    conf = (here / "out" / "model.conf").read_text()
    assert "DOT1OS_PROVIDER=isp-a\n" in conf and "DOT1OS_VERSION=1.2.0\n" in conf and "DOT1OS_OLDEST=1801353600\n" in conf, conf
    for text, why in [
        ('keys = ["ours.pem"]', "public half"),
        ('keys = ["nobody"]', "public half"),
        ('provider = "a b"', "letters, digits"),
        ('oldest = "soon"', "a day, such as"),
        ("key = 1", "[images] has no key"),
    ]:
        done = profile(text)
        assert done.returncode and why in done.stderr, done.stderr
    # What is signed is what the image is, and can be verified with ML-DSA-65 or P-384.
    image = here / "image"
    image.write_bytes(b"\xd0\x0d\xfe\xed" + (100).to_bytes(4, "big") + bytes(92) + b"\xff" * 20)
    assert "Make it with pack.sh" in tool(HERE / "sign.py", image, here / "ours.pem").stderr
    assert tool(HERE / "sign.py", "--label", 5, "1.2.0", "isp-a", image).returncode == 0
    assert tool(HERE / "sign.py", image, here / "ours.pem", here / "ours.pem").returncode == 0
    lines = image.read_bytes()[100:].decode().splitlines()
    assert lines[1] == "size 100" and [line.split()[0] for line in lines[-2:]] == ["signature", "signature"], lines
    (here / "text").write_text("\n".join(lines[:-2]) + "\n")
    (here / "signature").write_bytes(base64.b64decode(lines[-1].split()[1]))
    done = tool(HERE / "sign.py", "--verify", here / "ours.pem.pub", here / "text", here / "signature")
    assert done.returncode == 0, done.stderr
    (here / "tampered").write_text("\n".join(lines[:-2]) + "x\n")
    assert tool(HERE / "sign.py", "--verify", here / "ours.pem.pub", here / "tampered", here / "signature").returncode != 0
    # P-384 keys are also accepted for compatibility.
    p384_key = here / "p384.pem"
    p384_pub = here / "p384.pem.pub"
    assert subprocess.run(["openssl", "genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-384", "-out", p384_key], capture_output=True).returncode == 0
    p384_pub.write_bytes(subprocess.run(["openssl", "pkey", "-in", p384_key, "-pubout"], capture_output=True, check=True).stdout)
    assert not profile('keys = ["p384.pem.pub"]\nprovider = "isp-a"\nversion = "1.2.0"').returncode
    p384_img = here / "p384-image"
    p384_img.write_bytes(b"\xd0\x0d\xfe\xed" + (100).to_bytes(4, "big") + bytes(92) + b"\xff" * 20)
    assert tool(HERE / "sign.py", "--label", 5, "1.2.0", "isp-a", p384_img).returncode == 0
    assert tool(HERE / "sign.py", p384_img, p384_key).returncode == 0
    p384_lines = p384_img.read_bytes()[100:].decode().splitlines()
    (here / "p384-text").write_text("\n".join(p384_lines[:-1]) + "\n")
    (here / "p384-sig").write_bytes(base64.b64decode(p384_lines[-1].split()[1]))
    assert tool(HERE / "sign.py", "--verify", p384_pub, here / "p384-text", here / "p384-sig").returncode == 0

# TRX image header packing matches tclinux-trx.sh (2RDH, 256-byte header, JAMCRC32, 0xff pad).
assert "trx must be 'be' or 'le'" in run(GOOD.replace("most_bytes = 6291456", 'most_bytes = 6291456\ntrx = "xx"'))[0]
assert not run(GOOD.replace("most_bytes = 6291456", 'most_bytes = 6291456\ntrx = "be"'))[0]
sys.path.insert(0, str(HERE))
import lzma
import struct
import trx
import zlib

raw_k = b"K" * 100
sample_k = trx.compress_lzma(raw_k)
assert sample_k[:5] == bytes.fromhex("6d00008000"), sample_k[:5].hex()
assert struct.unpack("<Q", sample_k[5:13])[0] == len(raw_k)
assert lzma.decompress(sample_k, format=lzma.FORMAT_ALONE) == raw_k
sample_r = b"hsqs" + b"R" * 60
blob = trx.build_trx(sample_k, sample_r, "1.2.3", endian="be", model="DX3301-T0", loadaddr=0x80020000, rootfs_offset=4096)
assert len(blob) == 4096 + len(sample_r)
magic, hdrlen, total, crc = struct.unpack(">4sIII", blob[:16])
assert (magic, hdrlen, total) == (b"2RDH", 256, len(blob))
assert crc == (zlib.crc32(blob[256:]) ^ 0xFFFFFFFF)
klen, rlen, romlen = struct.unpack(">III", blob[80:92])
assert (klen, rlen, romlen) == (len(sample_k), 4096 - 256 - len(sample_k) + len(sample_r), 0)
assert blob[124:128] == struct.pack(">I", 0x80020000)
assert blob[256 + len(sample_k) : 4096] == b"\xff" * (4096 - 256 - len(sample_k))
assert blob[4096:] == sample_r

# TRX images can be labeled and signed with ML-DSA-65 without disturbing TRX header or CRC.
with tempfile.TemporaryDirectory() as folder:
    here = Path(folder)
    assert subprocess.run([sys.executable, str(HERE / "sign.py"), "--key", str(here / "t.pem")], capture_output=True).returncode == 0
    for endian in ("be", "le"):
        trx_path = here / f"img-{endian}.trx"
        trx_blob = trx.build_trx(sample_k, sample_r, "1.2.3", endian=endian, model="zyxel-dx3301-t0", loadaddr=0x80020000, rootfs_offset=4096)
        trx_path.write_bytes(trx_blob)
        assert subprocess.run([sys.executable, str(HERE / "sign.py"), "--label", "5", "1.2.3", "isp-a", str(trx_path)], capture_output=True).returncode == 0
        assert subprocess.run([sys.executable, str(HERE / "sign.py"), str(trx_path), str(here / "t.pem")], capture_output=True).returncode == 0
        data = trx_path.read_bytes()
        assert data[: len(trx_blob)] == trx_blob
        lines = data[len(trx_blob) :].decode().splitlines()
        assert lines[0] == "dot1os image" and lines[1] == f"size {len(trx_blob)}"
        (here / "txt").write_text("\n".join(lines[:-1]) + "\n")
        (here / "sig").write_bytes(base64.b64decode(lines[-1].split()[1]))
        assert subprocess.run([sys.executable, str(HERE / "sign.py"), "--verify", str(here / "t.pem.pub"), str(here / "txt"), str(here / "sig")], capture_output=True).returncode == 0

# Real dual-slot TRX and single-slot UBI board descriptions validate cleanly.
for model_name in ("zyxel-dx3301-t0", "cudy-wr3000h-v1"):
    chk = subprocess.run([sys.executable, str(HERE / "model.py"), model_name, "--check"], capture_output=True, text=True)
    assert chk.returncode == 0, f"{model_name}: {chk.stderr}"

# [bulkdata] section emits DOT1OS_BULKDATA_* settings into model.conf (including -1 and 0).
with tempfile.TemporaryDirectory() as folder:
    here = Path(folder)
    model_dir = here / "m"
    model_dir.mkdir()
    (model_dir / "router.toml").write_text(GOOD + '\n[bulkdata]\nmax_profiles = 4\nmax_parameter_references = 64\nmin_reporting_interval = 15\n')
    out_dir = here / "o"
    out_dir.mkdir()
    res = subprocess.run([sys.executable, str(HERE / "model.py"), str(model_dir), str(here), str(out_dir)], capture_output=True, text=True)
    assert res.returncode == 0, res.stderr
    conf = (out_dir / "model.conf").read_text()
    assert "DOT1OS_BULKDATA_MAX_PROFILES=4" in conf, conf
    assert "DOT1OS_BULKDATA_MAX_PARAMS=64" in conf, conf
    assert "DOT1OS_BULKDATA_MIN_INTERVAL=15" in conf, conf

    (model_dir / "router.toml").write_text(GOOD + '\n[bulkdata]\nmax_profiles = -1\nmax_parameter_references = -1\nmin_reporting_interval = 0\n')
    res2 = subprocess.run([sys.executable, str(HERE / "model.py"), str(model_dir), str(here), str(out_dir)], capture_output=True, text=True)
    assert res2.returncode == 0, res2.stderr
    conf2 = (out_dir / "model.conf").read_text()
    assert "DOT1OS_BULKDATA_MAX_PROFILES=-1" in conf2, conf2
    assert "DOT1OS_BULKDATA_MAX_PARAMS=-1" in conf2, conf2
    assert "DOT1OS_BULKDATA_MIN_INTERVAL=0" in conf2, conf2

print("ok: models, users and firmware")
