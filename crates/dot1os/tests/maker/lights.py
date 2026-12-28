#!/usr/bin/env python3
"""A manager as a maker could write it, in 90 lines and without a library.

It adds two fields of its own to an object of ours: the colour of a light, which a controller
sets, and what the light shows. It says no to a colour that the light does not have.

It has a table of its own too, of the lamps that are plugged in, and says when one breaks. A
controller can subscribe to both, and nothing in dot1os knows what a lamp is. Here the colour
`party` plugs one in and `night` pulls it out, because a test has no hands.

And it has a command: a controller can have the lamps blink, and is told which did.
"""

import json
import socket

COLOUR = "Device.DeviceInfo.X_02D105_Colour"
SHOWS = "Device.DeviceInfo.X_02D105_Shows"
LAMPS = "Device.X_02D105_Lamps."

# The core gives each manager its end of the bus as standard input.
bus = socket.socket(fileno=0)


def say(message):
    body = json.dumps(message).encode()
    bus.sendall(len(body).to_bytes(4, "big") + body)


def take(count):
    data = b""
    while len(data) < count:
        part = bus.recv(count - len(data))
        if not part:
            raise SystemExit  # The core has gone, and so do we.
        data += part
    return data


def hear():
    return json.loads(take(int.from_bytes(take(4), "big")))


text = {"Text": {"max": 16}}
say({"Own": {"first_rows": [], "defs": [
    {"path": COLOUR, "kind": text, "writable": True, "default": "white"},
    {"path": SHOWS, "kind": text, "writable": False, "default": ""},
    {"path": LAMPS + "Lamp.{i}.Name", "kind": text, "writable": False, "default": "", "key": True},
    {"path": LAMPS + "Blink()", "kind": {"Command": {"input": ["Times"], "output": ["Lamp.{i}.Times"]}},
     "writable": False, "default": ""},
    {"path": LAMPS + "Broke!", "kind": {"Event": ["Name"]}, "writable": False, "default": ""},
]}})
say({"Watch": {"prefixes": [COLOUR]}})

while True:
    [(kind, body)] = hear().items()
    if kind == "Check":
        colour = body["values"].get(COLOUR)
        wrong = None if colour in ("white", "green", "slow", "party", "night") else [COLOUR, f"there is no {colour} light"]
        if colour != "slow":  # For the test: an owner that does not answer.
            say({"Checked": {"id": body["id"], "wrong": wrong}})
    elif kind == "Run":
        times = body["values"].get("Times", "1")
        if times != "forever":  # For the test: something that is never done.
            result = {"values": {"Lamp.4.Times": times}} if times.isdecimal() else {"wrong": f"{times} is not a number"}
            say({"Ran": {"id": body["id"], **result}})
    elif kind == "Changed" and body["values"].get(COLOUR):
        # Here a real one would turn on the light.
        say({"Publish": {"values": {SHOWS: body["values"][COLOUR]}}})
        if body["values"][COLOUR] == "party":
            say({"Publish": {"values": {LAMPS + "Lamp.4.Name": "disco"}}})
        elif body["values"][COLOUR] == "night":
            say({"Event": {"path": LAMPS + "Broke!", "values": {"Name": "disco"}}})
            say({"Withdraw": {"prefixes": [LAMPS + "Lamp.4."]}})
