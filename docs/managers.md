# Write a manager

A manager is a program that has a part of the gateway. Ours and yours are the same kind of thing
([0024](decisions/0024-whoever-writes-a-manager-describes-it-the-same-way.md)). Any language will do, and there is no
library to link with. [An example in 60 lines of Python](../crates/dot1os/tests/maker/lights.py) is part of the tests.

> The messages may still change before 1.0. There is no version in them yet.

## The file

`/etc/dot1os/managers/<name>.json` says what it is and what it may do. Whatever is not in there, it cannot do.

| Field | Meaning |
|---|---|
| `name` | Small letters, digits and hyphens. With the name of one of ours, it takes its place |
| `program` | What to start. It gets the name as its argument |
| `user` or `root` | The number of the user it runs as, or `true` to stay root. One of them has to be there |
| `owns` | Paths that it answers for, such as `Device.X_02D105_Lights.`. Nobody else may have them |
| `extends` | Fields that it adds to somebody else's object, such as `Device.WiFi.Radio.{i}.X_02D105_`. They begin with `X_` and your number |
| `reads` | Paths whose values it may see |
| `checks` | `true` to be asked before a change to what it owns is accepted |
| `commits` | `true` if it may change the configuration, as `usp` does. Few need it |
| `settings` | Names from `dot1os.conf` that it is given in its environment |
| `when` | A setting that has to be there for it to run |

A file that is wrong, or that wants what another one has, is left out. The core says so on its console, and the gateway
goes on.

Put the files and the programs in a folder called `managers`, beside `dot1os.conf`, and `pack.sh` puts them in the image.

## The bus

Standard input is a socket to the core, open both ways. Each message is its length in four bytes, the largest first, and
then JSON, up to 1 MB. When the socket closes, the core has gone, and so should you.

**What you say**

| Message | Meaning |
|---|---|
| `{"Own": {"defs": [...], "first_rows": []}}` | The parameters you answer for. Say it first |
| `{"Watch": {"prefixes": ["Device.X."]}}` | What you want to see. The first answer has everything there is |
| `{"Publish": {"values": {"path": "value"}}}` | Status that changed. All values are text |
| `{"Checked": {"id": 7, "wrong": null}}` | A change is right. If not, `wrong` is `[path, why]`, and the controller sees why |

A parameter is `{"path": "Device.X.{i}.Name", "kind": {"Text": {"max": 16}}, "writable": true, "default": ""}`. The kinds are
`"Bool"`, `"Uint"`, `"Ulong"`, `"DateTime"` and `{"Text": {"max": n}}`. One that is writable is configuration: the core keeps
its value and tells you when it changes. The others are status, and you publish them.

**What you hear**

| Message | Meaning |
|---|---|
| `{"Changed": {"values": {"path": "value"}}}` | Values that you watch. `null` means that it is gone |
| `{"Check": {"id": 7, "values": {...}}}` | A change that somebody wants, before it is accepted. Answer within two seconds |
| `{"Known": {"defs": [...]}}` | Parameters that exist under what you watch |

## What you can count on

- If you stop, you are started again, and your configuration is told to you from the start.
- Your settings are saved, and survive restarts and upgrades.
- If you are slow, only changes to what you own are slow.
- A controller sees your parameters beside the standard ones, with nothing to do on its side.
