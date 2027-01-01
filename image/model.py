#!/usr/bin/env python3
"""Reads the description of a model of router, and checks it.

model.py <model> <settings folder> <output folder> [profile]   for pack.sh: model.sh, model.conf,
                                                               firmware.json and first.json
model.py <model> --shell                                       the same model.sh, on standard output
model.py <model> --check [profile]                             only says what is wrong

A model is a folder with a file router.toml, by its path, or by its name if it is in
image/routers. A profile is the file isp.toml of a provider, or its folder: what all of its gateways
start with, whatever their model. A settings folder may have a router.toml too, for one gateway or
one lab. Each is laid over the one before, and takes the place of what that says about the same thing.

Python's standard library only.
"""

import datetime
import ipaddress
import json
import os
import re
import shlex
import sys
import tomllib
from pathlib import Path

import sign

HERE = Path(__file__).resolve().parent
REFERENCE = HERE.parent / "docs" / "reference.md"
PORTS, RADIOS, LEDS = "Device.Ethernet.Interface.", "Device.WiFi.Radio.", "Device.LEDs.LED."
IMAGE_KEYS = "Device.DeviceInfo.X_ISPX-CO_ImageKey."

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
    "image": {
        "most_bytes": (int, "ROOM"),
        "most_system_bytes": (int, "SYSTEM_ROOM"),
        "fit": (str, "FIT"),
        "uimage": (str, "UIMAGE"),
        "trx": (str, "TRX"),
        "load": (int, "LOAD"),
    },
    "flash": {
        "systems": (list, "SLOTS"),
        "single_slot": (str, "SINGLE_SLOT"),
        "system": (str, "SYSTEM"),
        "settings": (str, "STATE"),
        "apps": (str, "APPS"),
        "erase_cycles": (int, "DOT1OS_FLASH_CYCLES"),
        "start_count": (str, "START_COUNT"),
        "bootloader_settings": (str, None),
        "bootloader_slot": (str, None),
        "factory": (str, None),
        "factory_serial": (str, None),
    },
    "emulator": {"speed": (int, "SPEED")},
    "bulkdata": {
        "max_profiles": (int, "DOT1OS_BULKDATA_MAX_PROFILES"),
        "max_parameter_references": (int, "DOT1OS_BULKDATA_MAX_PARAMS"),
        "min_reporting_interval": (int, "DOT1OS_BULKDATA_MIN_INTERVAL"),
    },
}
# What the gateway says about itself, and has to fit there. It goes in dot1os.conf.
SAYS = {
    "maker": "Manufacturer",
    "model": "ModelName",
    "class": "ProductClass",
    "hardware": "HardwareVersion",
    "oui": "ManufacturerOUI",
}
# What a provider says, for every model.
PROFILE = {
    "trust": {"authority": (str, "AUTHORITY")},
    # What an image is, and who may replace it (docs/profile.md).
    "images": {"provider": (str, "DOT1OS_PROVIDER"), "version": (str, "DOT1OS_VERSION"), "oldest": (str, None), "keys": (list, None)},
    "router": {"country": (str, None)},
    "bulkdata": {
        "max_profiles": (int, "DOT1OS_BULKDATA_MAX_PROFILES"),
        "max_parameter_references": (int, "DOT1OS_BULKDATA_MAX_PARAMS"),
        "min_reporting_interval": (int, "DOT1OS_BULKDATA_MIN_INTERVAL"),
    },
}
NEEDED = [("router", "maker"), ("router", "model"), ("router", "chip"), ("router", "memory_mb"), ("image", "most_bytes")]


class Model:
    """One file. The model has those that are laid over it in `above`, the last one first."""

    def __init__(self, path, name="router.toml", rows="start"):
        self.file = Path(path) / name if Path(path).is_dir() or name == "router.toml" else Path(path)
        # What the section with the rows is called.
        self.rows = rows
        self.wrong, self.above = [], []
        # What was written, by what it means: a name has become a number.
        self.lines = {}
        try:
            self.text = self.file.read_text()
        except OSError as error:
            sys.exit(f"{self.file}: {error.strerror}")
        try:
            self.data = tomllib.loads(self.text)
        except tomllib.TOMLDecodeError as error:
            sys.exit(f"{self.file}: {error}")
        # As it is written, because `data` gets what is laid over it.
        self.said = tomllib.loads(self.text)

    def has(self, section, keys):
        at = self.said.get(self.rows if section == "start" else section)
        for key in keys:
            if not isinstance(at, dict) or key not in at:
                return False
            at = at[key]
        return at is not None

    def line(self, section, *keys):
        """Where this is written, as well as text can tell."""
        lines = self.text.splitlines()
        keys = [self.lines.get(key, key) for key in keys]
        at = next((n for n, line in enumerate(lines) if re.match(rf"\s*\[{{1,2}}{re.escape(section)}[\].]", line)), 0)
        for key in keys:
            same = re.compile(rf"(?<![\w.]){re.escape(str(key))}(?![\w.])")
            at = next((n for n in range(at, len(lines)) if same.search(lines[n].split("#")[0])), at)
        return at + 1

    def where(self, section, *keys):
        """The file and line of the one that said it last."""
        file = next((file for file in self.above if file.has(section, keys)), self)
        return f"{file.file}:{file.line(file.rows if section == 'start' else section, *keys)}"

    def say(self, why, section, *keys):
        self.wrong.append(f"{self.where(section, *keys)}: {why}")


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


def sections(model, known, allowed=KEYS, rows=("ports", "radios", "leds", "start")):
    """Checks everything but the rows, and returns the settings for pack.sh."""
    out = {}
    for section, keys in model.data.items():
        if section in rows:
            continue
        if section not in allowed or not isinstance(keys, dict):
            model.say(f"there is no section [{section}]. There are {', '.join([*allowed, *rows])}", section)
            continue
        for key, value in keys.items():
            kind, name = allowed[section].get(key, (None, None))
            if kind is None:
                model.say(f"[{section}] has no {key}. It has {', '.join(allowed[section])}", section, key)
            elif type(value) is not kind:
                words = {str: "text in quotes", int: "a number", list: "a list in [ ]"}
                model.say(f"{key} is {words[kind]}", section, key)
            elif section == "router" and key in SAYS and (why := unfit(known, key, value)):
                model.say(f"{key} cannot be {value!r}. It is {why}", section, key)
            elif section == "image" and key == "trx" and value not in ("be", "le"):
                model.say("trx must be 'be' or 'le'", section, key)
            elif section == "flash" and key == "settings" and value.startswith("ubi:") and (
                len(parts := value.split(":")) != 3 or not parts[1] or not parts[2]
            ):
                model.say("settings starting with 'ubi:' must be 'ubi:<partition>:<volume>'", section, key)
            elif name:
                between = "," if key == "systems" else " "
                out[name] = between.join(value) if kind is list else hex(value) if key == "load" else str(value)
    flash = model.data.get("flash", {})
    if "bootloader_settings" in flash and "bootloader_slot" in flash:
        out["SLOT_SETTING"] = f"{flash['bootloader_settings']} {flash['bootloader_slot']}"
    if "factory" in flash and "factory_serial" in flash:
        out["DOT1OS_FACTORY_SERIAL"] = f"{flash['factory']} {flash['factory_serial']}"
    for one, other in [("factory", "factory_serial"), ("factory_serial", "factory")]:
        if one in flash and other not in flash:
            model.say(f"{one} needs {other} beside it", "flash", one)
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
        if isinstance(value, dict):
            model.say(f"{name} is a value, or where it is: {{ env = \"NAME\" }} or {{ file = \"name\" }}", section, key, name)
            continue
        value = text(value)
        kind, change = known.get(f"{shape(path)}.{name}", (None, False))
        ours = not any(part.startswith("X_") for part in f"{path}.{name}".split("."))
        if kind is None and ours:
            model.say(f"{path.removeprefix('Device.')} has no {name}", section, key, name)
        elif kind and not change:
            model.say(f"{name} cannot be set. The gateway says it", section, key, name)
        elif kind and "row of" in kind:
            # A list has several, with commas between them.
            whole = [named(model, kind, one) for one in map(str.strip, value.split(","))]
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


def named(model, kind, value):
    """The row that a value points at. A word without a dot is the name of one, such as `internet` or the label of a socket."""
    if not value or "." in value:
        return value if not value or value.startswith("Device.") else f"Device.{value}"
    rows = [names[value] for table, names in model.names.items() if f"`{table}`" in kind and value in names]
    return rows[0] if len(rows) == 1 else value


def names(data):
    """The rows of each table by their name: what they are called in `Alias`, or what is printed beside a socket."""
    found = {}
    for section, table in (("ports", PORTS), ("radios", RADIOS), ("leds", LEDS)):
        for key, about in data.get(section, {}).items():
            if isinstance(about, dict) and isinstance(about.get("label"), str):
                found.setdefault(table, {})[about["label"]] = f"{table}{key}"
    for key, fields in data.get("start", {}).items():
        table, _, last = f"Device.{key.removeprefix('Device.')}".rpartition(".")
        if last.isdecimal() and isinstance(fields, dict) and isinstance(fields.get("Alias"), str):
            found.setdefault(f"{table}.", {})[fields["Alias"]] = f"{table}.{last}"
    return found


def numbered(file, below, known):
    """The rows of a file that is laid over `below`, each with its number in the place of its name. A single value is
    a field of the object that it is in."""
    # A name may be of a row in this file as well.
    own = {key.removeprefix("Device."): fields for key, fields in file.data.get(file.rows, {}).items() if isinstance(fields, dict)}
    there, out = names({**below, "start": {**own, **below.get("start", {})}}), {}
    for key, fields in file.data.pop(file.rows, {}).items():
        path = f"Device.{key.removeprefix('Device.')}"
        if any(name == path for name in known) and not is_table(path, known):
            path, _, field = path.rpartition(".")
            fields = {field: fields}
        parts = path.split(".")
        for at in range(1, len(parts)):
            table = ".".join(parts[:at]) + "."
            if is_table(table.rstrip("."), known) and not parts[at].isdecimal():
                row = there.get(table, {}).get(parts[at])
                if row is None:
                    could = ", ".join(sorted(there.get(table, {}))) or "none with a name"
                    file.say(f"there is no {table.removeprefix('Device.')}{parts[at]} here. There is {could}", "start", key)
                    break
                parts[at] = row.rpartition(".")[2]
        path = ".".join(parts).removeprefix("Device.")
        if isinstance(fields, dict):
            fields = flat(fields)
        # Where it was written, for what is wrong with it.
        said = file.said.setdefault(file.rows, {})
        said[path] = {**said.get(path, {}), **fields} if isinstance(fields, dict) else fields
        if path != key:
            file.lines[path] = key
        if isinstance(fields, dict) and isinstance(out.get(path), dict):
            out[path] = {**out[path], **fields}
        else:
            out[path] = fields
    file.data["start"] = out


def is_table(path, known):
    return any(name.startswith(f"{shape(path)}.{{i}}.") for name in known)


def flat(fields):
    """The fields of a row, where `MQTT.Reference = "x"` is a table in a table for TOML, and one name for us."""
    out = {}
    for name, value in fields.items():
        if isinstance(value, dict) and set(value) not in ({"env"}, {"file"}):
            out |= {f"{name}.{inner}": one for inner, one in flat(value).items()}
        else:
            out[name] = value
    return out


def fetch(file, known, warn):
    """Gets each value that is not in the file itself: `{ env = "NAME" }` is a variable of whoever makes the image, and
    `{ file = "name" }` a file beside this one."""
    for key, fields in file.data.get("start", {}).items():
        for name, value in fields.items() if isinstance(fields, dict) else []:
            kind, _ = known.get(f"{shape(f'Device.{key}')}.{name}", ("", False))
            if isinstance(value, dict) and set(value) == {"env"}:
                if (found := os.environ.get(str(value["env"]))) is None:
                    file.say(f"{name} is in the variable {value['env']}, which is not set", "start", key, name)
                fields[name] = found or ""
            elif isinstance(value, dict) and set(value) == {"file"}:
                try:
                    fields[name] = (file.file.parent / str(value["file"])).read_text().rstrip("\r\n")
                except (OSError, UnicodeDecodeError) as error:
                    file.say(f"{name} is in the file {value['file']}, which cannot be read: {error}", "start", key, name)
                    fields[name] = ""
            elif warn and kind.startswith("secret") and value:
                print(
                    f"{file.where('start', key, name)}: warning: {name} is written here, and every gateway with this image has it. "
                    f'It can be in a variable or a file of whoever makes the image: {{ env = "NAME" }} or {{ file = "name" }}',
                    file=sys.stderr,
                )


def start(model, known, there):
    """The rows of [start]. Each has its number in its name, and stands on rows that are there. What is in no table
    comes without a number."""
    rows, single = [], []
    for key, fields in model.data.get("start", {}).items():
        if isinstance(fields, dict) and "{i}" not in shape(key) and any(re.fullmatch(rf"Device\.{re.escape(key)}\.\w[\w-]*", name) for name in known):
            single.append({"table": f"Device.{key}.", "values": check(model, known, f"Device.{key}", fields, "start", key)})
            continue
        path = f"Device.{key}" if not key.startswith("Device.") else key
        table, _, last = path.rpartition(".")
        if not last.isdecimal() or int(last) == 0 or not isinstance(fields, dict):
            model.say(f'{key} is not a row. A row is "IP.Interface.1" = {{ ... }}', "start", key)
            continue
        if path.startswith((PORTS, RADIOS)) or (path.startswith(LEDS) and re.fullmatch(rf"{re.escape(LEDS)}\d+", path)):
            model.say(f"{key} is hardware, and belongs in [ports], [radios] or [leds]", "start", key)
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
    return [row for _, row in sorted(rows, key=lambda one: one[1]["table"].count("."))] + single


def signers(isp):
    """Whose signature under an image counts: the name of each file, and the key in it."""
    keys = []
    for name in isp.data.get("images", {}).get("keys", []):
        lines = readable(isp.file.parent / str(name)).strip().splitlines()
        body = "".join(lines[1:-1]) if len(lines) >= 3 else ""
        if len(lines) < 3 or lines[0] != "-----BEGIN PUBLIC KEY-----" or not sign.is_supported_pub(body):
            isp.say(f"{name} is not the public half of a key from sign.py --key, beside this file", "images", "keys")
            continue
        keys.append((Path(str(name)).name.split(".")[0], body))
    return keys


def readable(path):
    try:
        return Path(path).read_text()
    except (OSError, UnicodeDecodeError):
        return ""


def merge(below, above):
    for key, value in above.items():
        if isinstance(value, dict) and isinstance(below.get(key), dict):
            merge(below[key], value)
        else:
            below[key] = value


def read(name, settings=None, profile=None):
    """The settings for pack.sh, those of the gateway, the firmware and the first rows. Ends the program if something is wrong."""
    folder = Path(name) if "/" in name else HERE / "routers" / name
    model, known, out, keys = Model(folder), parameters(), {}, []
    numbered(model, model.data, known)
    fetch(model, known, False)
    over = []
    if profile:
        isp = Model(profile, "isp.toml", "defaults")
        out = sections(isp, known, PROFILE, ("defaults",))
        about, keys = isp.data.get("images", {}), signers(isp)
        for name in ("provider", "version"):
            if not re.fullmatch(r"[\w.+-]{1,32}", str(about.get(name, "1")), re.A):
                isp.say(f"{name} is up to 32 letters, digits, and . _ + -", "images", name)
        if "oldest" in about:
            try:
                day = datetime.datetime.strptime(str(about["oldest"]), "%Y-%m-%d").replace(tzinfo=datetime.timezone.utc)
                out["DOT1OS_OLDEST"] = str(int(day.timestamp()))
            except ValueError:
                isp.say('oldest is a day, such as "2027-01-31"', "images", "oldest")
        isp.data = {section: isp.data[section] for section in ("router", "defaults") if section in isp.data}
        if "AUTHORITY" in out:
            out["AUTHORITY"] = str((isp.file.parent / out["AUTHORITY"]).resolve())
            if "-----BEGIN CERTIFICATE-----" not in readable(out["AUTHORITY"]):
                isp.say("authority is a file beside this one, with the certificates of those who may vouch for the brokers", "trust", "authority")
        over.append(isp)
    if settings and (Path(settings) / "router.toml").exists():
        own = Model(settings)
        sections(own, known)
        over.append(own)
    for file in over:
        numbered(file, model.data, known)
        fetch(file, known, file.rows == "defaults")
        model.wrong += file.wrong
        merge(model.data, file.data)
        model.above.insert(0, file)
    model.names = names(model.data)
    if settings and (Path(settings) / "authorized_keys").exists() and "SSH.Server.1" not in model.data.get("start", {}):
        # Whoever is in the main network at home, and nobody else. Another row can open more.
        home = model.names.get("Device.IP.Interface.", {}).get("home")
        if home:
            who = {"Interface": home, "AllowAllIPv4": True, "AllowAllIPv6": True, "AllowRootLogin": True}
            model.data.setdefault("start", {})["SSH.Server.1"] = {"Alias": "home", "Enable": True, **who}
        else:
            print("warning: no network is called home, so nobody can log in over SSH without a row of SSH.Server", file=sys.stderr)
    out |= sections(model, known)
    files = firmware(model)
    for section, key in NEEDED:
        if key not in model.data.get(section, {}):
            model.say(f"[{section}] has to say {key}", section)
    chips = sorted(path.name for path in (HERE / "chips").iterdir())
    if out.get("CHIP") and out["CHIP"] not in chips:
        model.say(f"there is no chip {out['CHIP']}. There are {', '.join(chips)}", "router", "chip")
    rows = hardware(model, "ports", PORTS, known) + hardware(model, "radios", RADIOS, known) + hardware(model, "leds", LEDS, known)
    there = {f"{row['table']}{row['number']}" for row in rows}
    rows += start(model, known, there)
    # A lab that has a key signs with it, and its gateways know it, without another word about it.
    if settings and (Path(settings) / "signing.pem").exists():
        own = ("signing", sign.public(Path(settings) / "signing.pem"))
        keys += [own] if own[1] not in [key for _, key in keys] else []
    for number, (name, key) in enumerate(keys, 1):
        rows.append({"table": IMAGE_KEYS, "number": number, "values": {"Alias": f"cpe-{name}", "Key": key}})
    out["KEYS"] = str(len(keys))
    if model.wrong:
        sys.exit("\n".join(model.wrong))
    out["MODEL"] = folder.resolve().name
    conf = "".join(f"{name}={value}\n" for name, value in out.items() if name.startswith("DOT1OS_"))
    shell = "".join(f"{name}={shlex.quote(value)}\n" for name, value in sorted(out.items()) if not name.startswith("DOT1OS_"))
    return shell, conf, json.dumps(files), "[\n" + ",\n".join(f"  {json.dumps(row)}" for row in rows) + "\n]\n"


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4, 5):
        sys.exit(__doc__)
    if sys.argv[2] in ("--shell", "--check"):
        shell, *_ = read(sys.argv[1], profile=sys.argv[3] if len(sys.argv) > 3 else None)
        print(shell if sys.argv[2] == "--shell" else "ok", end="\n" if sys.argv[2] == "--check" else "")
    else:
        shell, conf, files, first = read(sys.argv[1], sys.argv[2], sys.argv[4] if len(sys.argv) > 4 else None)
        (Path(sys.argv[3]) / "model.sh").write_text(shell)
        (Path(sys.argv[3]) / "model.conf").write_text(conf)
        (Path(sys.argv[3]) / "firmware.json").write_text(files)
        (Path(sys.argv[3]) / "first.json").write_text(first)
