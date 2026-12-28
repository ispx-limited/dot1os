#!/usr/bin/env python3
"""Reads the description of a model of router, and checks it.

model.py <model> <settings folder> <output folder>   for pack.sh: model.sh, model.conf,
                                                     firmware.json and first.json
model.py <model> --shell                             the same model.sh, on standard output
model.py <model> --check                             only says what is wrong

A model is a folder with a file router.toml, by its path, or by its name if it is in
image/routers. A settings folder may have a router.toml too, for one gateway or one lab. What
it says is added, and takes the place of what the model says about the same thing.

Python's standard library only.
"""

import ipaddress
import json
import re
import shlex
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
REFERENCE = HERE.parent / "docs" / "reference.md"
PORTS, RADIOS = "Device.Ethernet.Interface.", "Device.WiFi.Radio."

# What each section may say: the type, and the name that pack.sh has for it.
KEYS = {
    "router": {
        "maker": (str, "DOT1OS_MANUFACTURER"),
        "model": (str, "DOT1OS_MODEL"),
        "class": (str, "DOT1OS_CLASS"),
        "hardware": (str, "DOT1OS_HARDWARE"),
        "oui": (str, "DOT1OS_OUI"),
        "chip": (str, "CHIP"),
        "device_tree": (str, "DEVICE_TREE"),
        "memory_mb": (int, "MEMORY"),
        "country": (str, None),
    },
    "wifi": {"firmware": (list, None)},
    "image": {"most_bytes": (int, "ROOM"), "fit": (str, "FIT"), "load": (int, "LOAD")},
    "flash": {
        "systems": (list, "SLOTS"),
        "settings": (str, "STATE"),
        "start_count": (str, "START_COUNT"),
        "bootloader_settings": (str, None),
        "bootloader_slot": (str, None),
    },
    "emulator": {"speed": (int, "SPEED")},
}
# What the gateway says about itself, and has to fit there. It goes in dot1os.conf.
SAYS = {
    "maker": "Manufacturer",
    "model": "ModelName",
    "class": "ProductClass",
    "hardware": "HardwareVersion",
    "oui": "ManufacturerOUI",
}
NEEDED = [("router", "maker"), ("router", "model"), ("router", "chip"), ("router", "memory_mb"), ("image", "most_bytes")]


class Model:
    def __init__(self, folder):
        self.file = Path(folder) / "router.toml"
        self.wrong = []
        try:
            self.text = self.file.read_text()
        except OSError as error:
            sys.exit(f"{self.file}: {error.strerror}")
        try:
            self.data = tomllib.loads(self.text)
        except tomllib.TOMLDecodeError as error:
            sys.exit(f"{self.file}: {error}")

    def line(self, section, *keys):
        """Where this is written, as well as text can tell."""
        lines = self.text.splitlines()
        at = next((n for n, line in enumerate(lines) if re.match(rf"\s*\[{{1,2}}{re.escape(section)}[\].]", line)), 0)
        for key in keys:
            same = re.compile(rf"(?<![\w.]){re.escape(str(key))}(?![\w.])")
            at = next((n for n in range(at, len(lines)) if same.search(lines[n].split("#")[0])), at)
        return at + 1

    def say(self, why, section, *keys):
        self.wrong.append(f"{self.file}:{self.line(section, *keys)}: {why}")


def parameters():
    """Every parameter of the data model that a commit can change, and its type in words."""
    rows = re.findall(r"^\| `(Device\.[^`]+)` \| (.+) \| (yes|no) \| .* \|$", REFERENCE.read_text(), re.M)
    return {path: (kind, change == "yes") for path, kind, change in rows}


def shape(path):
    return re.sub(r"\.\d+(?=\.|$)", ".{i}", path)


def text(value):
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, list):
        return ",".join(text(one) for one in value)
    return str(value)


def fits(kind, value):
    """Whether a value is of this kind. What cannot be told here, the gateway checks."""
    if kind == "boolean":
        return value in ("true", "false")
    if found := re.fullmatch(r"number, (-?\d+) to (-?\d+)", kind):
        return re.fullmatch(r"-?\d+", value) and int(found[1]) <= int(value) <= int(found[2])
    if kind in ("unsigned number", "large unsigned number"):
        return value.isdecimal()
    if found := re.match(r"(?:secret )?text, up to (\d+)", kind):
        return len(value) <= int(found[1])
    if kind.startswith("one of "):
        return value in re.findall(r"`([^`]*)`", kind)
    if found := re.match(r"bytes in hexadecimal, up to (\d+)", kind):
        return re.fullmatch(r"([0-9a-fA-F]{2})*", value) is not None and len(value) <= 2 * int(found[1])
    if kind in ("IPv4 address", "IPv6 address"):
        try:
            return ipaddress.ip_address(value).version == int(kind[3])
        except ValueError:
            return value == ""
    return True


def sections(model, known):
    """Checks everything but the rows, and returns the settings for pack.sh."""
    out = {}
    for section, keys in model.data.items():
        if section in ("ports", "radios", "start"):
            continue
        if section not in KEYS or not isinstance(keys, dict):
            model.say(f"there is no section [{section}]. There are {', '.join([*KEYS, 'ports', 'radios', 'start'])}", section)
            continue
        for key, value in keys.items():
            kind, name = KEYS[section].get(key, (None, None))
            if kind is None:
                model.say(f"[{section}] has no {key}. It has {', '.join(KEYS[section])}", section, key)
            elif type(value) is not kind:
                words = {str: "text in quotes", int: "a number", list: "a list in [ ]"}
                model.say(f"{key} is {words[kind]}", section, key)
            elif section == "router" and key in SAYS and (why := unfit(known, key, value)):
                model.say(f"{key} cannot be {value!r}. It is {why}", section, key)
            elif name:
                between = "," if key == "systems" else " "
                out[name] = between.join(value) if kind is list else hex(value) if key == "load" else str(value)
    flash = model.data.get("flash", {})
    if "bootloader_settings" in flash and "bootloader_slot" in flash:
        out["SLOT_SETTING"] = f"{flash['bootloader_settings']} {flash['bootloader_slot']}"
    return out


def unfit(known, key, value):
    """Why the gateway cannot say this about itself, or nothing."""
    kind, _ = known[f"Device.DeviceInfo.{SAYS[key]}"]
    if key == "oui":
        return None if re.fullmatch(r"[0-9A-F]{6}", value) else "six hexadecimal digits, in capitals"
    if not value.strip() or not value.isprintable():
        return "text on one line"
    return None if fits(kind, value) else kind


def firmware(model):
    """The files of [[wifi.firmware]], each with where it is from."""
    good = []
    for one in model.data.get("wifi", {}).get("firmware", []):
        if not isinstance(one, dict) or not all(isinstance(value, str) for value in one.values()):
            model.say('it is [[wifi.firmware]], with file, from and sha256 in quotes', "wifi", "firmware")
            continue
        say = lambda why, key: model.say(why, "wifi", *[one[key]] if key in one else ["firmware"])
        for key in one:
            if key not in ("file", "from", "sha256", "board"):
                model.say(f"[[wifi.firmware]] has no {key}. It has file, from, sha256, board", "wifi", key)
        name, source = one.get("file", ""), one.get("from", "")
        if not re.fullmatch(r"\w[\w.+-]*(/\w[\w.+-]*)*", name, re.A):
            say("file is where Linux looks for it in /lib/firmware, such as maker/radio.bin", "file")
        if not re.fullmatch(r"[0-9a-f]{64}", one.get("sha256", "")):
            say("sha256 is the checksum of the file, 64 hexadecimal digits", "sha256")
        if not source.startswith("https://"):
            # Beside the file that says so, which a maker can keep with its model.
            source = str((model.file.parent / source).resolve())
            if not Path(source).is_file():
                say("from is an https:// address, or a file beside router.toml", "from")
        good.append({**one, "from": source})
    return good


def number(model, section, key):
    if re.fullmatch(r"[1-9]\d{0,8}", key):
        return int(key)
    model.say(f"{key} is not a number from 1 up", section, key)


def hardware(model, section, table, known):
    """The rows of [ports] or [radios]."""
    rows, places = [], {}
    for key, about in model.data.get(section, {}).items():
        which = number(model, section, key)
        if which is None or not isinstance(about, dict) or not isinstance(about.get("at"), str):
            if which is not None:
                model.say(f"{key} has to say where it is: {key} = {{ at = \"...\" }}", section, key)
            continue
        if about["at"] in places:
            model.say(f"{key} is at the same place as {places[about['at']]}", section, key)
        places[about["at"]] = key
        fields = {name: value for name, value in about.items() if name not in ("at", "label")}
        if "label" in about:
            fields["Alias"] = f"cpe-{about['label']}"
        country = model.data.get("router", {}).get("country")
        if table == RADIOS and country:
            fields.setdefault("RegulatoryDomain", country)
        path = f"{table}{which}"
        values = check(model, known, path, fields, section, key)
        rows.append({"table": table, "number": which, "place": about["at"], "values": values})
    return rows


def check(model, known, path, fields, section, key):
    """The fields of a row as text. Says which are not in the data model or do not fit."""
    values = {}
    for name, value in fields.items():
        value = text(value)
        kind, change = known.get(f"{shape(path)}.{name}", (None, False))
        ours = not any(part.startswith("X_") for part in f"{path}.{name}".split("."))
        if kind is None and ours:
            model.say(f"{path.removeprefix('Device.')} has no {name}", section, key, name)
        elif kind and not change:
            model.say(f"{name} cannot be set. The gateway says it", section, key, name)
        elif kind and "row of" in kind:
            # A list has several, with commas between them.
            whole = [one if one.startswith("Device.") or not one else f"Device.{one}" for one in map(str.strip, value.split(","))]
            for one in whole:
                table, _, last = re.sub(r"\[[^]]*\]", "1", one).rstrip(".").rpartition(".")
                tables = re.findall(r"`([^`]+)`", kind)
                if one and not (last.isdecimal() and shape(table) + "." in tables):
                    could = " or ".join(one.removeprefix("Device.").replace("{i}", "1") + "1" for one in tables)
                    model.say(f"{name} cannot be {value}. It is a row, such as {could}", section, key, name)
            value = ",".join(whole)
        elif kind and not fits(kind, value):
            model.say(f"{name} cannot be {value!r}. It is {kind.replace('`', '')}", section, key, name)
        values[name] = value
    return values


def start(model, known, there):
    """The rows of [start]. Each has its number in its name, and stands on rows that are there."""
    rows = []
    for key, fields in model.data.get("start", {}).items():
        path = f"Device.{key}" if not key.startswith("Device.") else key
        table, _, last = path.rpartition(".")
        if not last.isdecimal() or int(last) == 0 or not isinstance(fields, dict):
            model.say(f'{key} is not a row. A row is "IP.Interface.1" = {{ ... }}', "start", key)
            continue
        if path.startswith((PORTS, RADIOS)):
            model.say(f"{key} is hardware, and belongs in [ports] or [radios]", "start", key)
            continue
        table += "."
        if not any(name.startswith(shape(path) + ".") for name in known) and "X_" not in path:
            model.say(f"there is no table {table.removeprefix('Device.')}", "start", key)
            continue
        there.add(path)
        rows.append((key, {"table": table, "number": int(last), "values": check(model, known, path, fields, "start", key)}))
    for key, row in rows:
        parent = re.match(r"(.+\.\d+)\.[^.]+\.$", row["table"])
        if parent and parent[1] not in there:
            model.say(f"{key} is inside {parent[1].removeprefix('Device.')}, which is not there", "start", key)
        for name, value in row["values"].items():
            kind, _ = known.get(f"{shape(row['table'] + '1')}.{name}", ("", False))
            for one in value.split(",") if "row of" in kind else []:
                if one and "[" not in one and one.rstrip(".") not in there:
                    model.say(f"{name} is {one.removeprefix('Device.')}, which is not there", "start", key, name)
    # What is inside another row comes after it.
    return [row for _, row in sorted(rows, key=lambda one: one[1]["table"].count("."))]


def merge(below, above):
    for key, value in above.items():
        if isinstance(value, dict) and isinstance(below.get(key), dict):
            merge(below[key], value)
        else:
            below[key] = value


def read(name, settings=None):
    """The settings for pack.sh, those of the gateway, the firmware and the first rows. Ends the program if something is wrong."""
    folder = Path(name) if "/" in name else HERE / "routers" / name
    model, known = Model(folder), parameters()
    if settings and (Path(settings) / "router.toml").exists():
        own = Model(settings)
        sections(own, known)
        model.wrong += own.wrong
        merge(model.data, own.data)
    out = sections(model, known)
    files = firmware(model)
    for section, key in NEEDED:
        if key not in model.data.get(section, {}):
            model.say(f"[{section}] has to say {key}", section)
    chips = sorted(path.name for path in (HERE / "chips").iterdir())
    if out.get("CHIP") and out["CHIP"] not in chips:
        model.say(f"there is no chip {out['CHIP']}. There are {', '.join(chips)}", "router", "chip")
    rows = hardware(model, "ports", PORTS, known) + hardware(model, "radios", RADIOS, known)
    there = {f"{row['table']}{row['number']}" for row in rows}
    rows += start(model, known, there)
    if model.wrong:
        sys.exit("\n".join(model.wrong))
    out["MODEL"] = folder.resolve().name
    conf = "".join(f"{name}={value}\n" for name, value in out.items() if name.startswith("DOT1OS_"))
    shell = "".join(f"{name}={shlex.quote(value)}\n" for name, value in sorted(out.items()) if not name.startswith("DOT1OS_"))
    return shell, conf, json.dumps(files), "[\n" + ",\n".join(f"  {json.dumps(row)}" for row in rows) + "\n]\n"


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    if sys.argv[2] in ("--shell", "--check"):
        shell, *_ = read(sys.argv[1])
        print(shell if sys.argv[2] == "--shell" else "ok", end="\n" if sys.argv[2] == "--check" else "")
    else:
        shell, conf, files, first = read(sys.argv[1], sys.argv[2])
        (Path(sys.argv[3]) / "model.sh").write_text(shell)
        (Path(sys.argv[3]) / "model.conf").write_text(conf)
        (Path(sys.argv[3]) / "firmware.json").write_text(files)
        (Path(sys.argv[3]) / "first.json").write_text(first)
