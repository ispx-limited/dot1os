# Write a manager

A manager is a program that owns one part of the gateway. Built-in and vendor managers follow the exact same contract. Any language will do, and there is no library to link with. [An example in 90 lines of Python](https://github.com/ispx-limited/dot1os/blob/main/crates/dot1os/tests/maker/lights.py) is part of the tests.

> The messages may still change before 1.0. There is no version in them yet.

There are two ways. [In Rust](#in-rust) there is an SDK, which our managers are made with. In any other language it is
[the bus](#the-bus) itself.

## In Rust

Describe each object once, and say how it is. `crates/sdk` does the rest.

```rust
use dot1os_sdk::{Bus, Number, Object, Text, object};

object! {
    /// What somebody asks for, and what it is at first.
    pub config struct Lamp in "Device.X_02D105_Lamps.Lamp.{i}." by Name {
        Name: Text<16> = "",
        Brightness: Number<0, 100> = "50",
    }
}
object! {
    /// What the manager says.
    pub status struct LampState in "Device.X_02D105_Lamps.Lamp.{i}." { Heat: Option<u32> }
}

fn main() -> std::io::Result<()> {
    let defs = [Lamp::defs(), LampState::defs()].concat();
    let mut bus = Bus::<()>::open(defs, &["Device.X_02D105_Lamps."], || {})?;
    loop {
        for (row, lamp) in Lamp::all(&bus.values) {
            // Here a real one would set the light to lamp.Brightness.
            bus.say(&row, &LampState { Heat: Some(20 + lamp.Brightness.0 as u32 / 2) })?;
        }
        bus.next(std::time::Duration::from_secs(10))?;
    }
}
```

| To | Use |
|---|---|
| Add a value | One line in its object |
| See somebody else's object | `view` in the place of `status`, with the fields that you need |
| Point at another row | `Link`, which is the path of that row, or nothing |
| Add a field of your own to TR-181 | A name such as `X_EXAMPLE-COM_Signal`, with your domain or your OUI. `Signal as "X_EXAMPLE-COM_Signal": u32` |
| Say one thing | `bus.say`. Only what is new goes out |
| Say how everything is | `bus.show(picture)`. What is no longer in it is gone |
| Say what a row is known by | `by` and its keys, after the path. They are the unique keys of TR-181 |
| Have rows that come and go | `say_in` and `gone_from`. Each is known by its keys, and gets and keeps a number |
| Tell of something that happened | `bus.event` |
| Say when it was | `Time::now()`, which is nothing while the gateway does not know the time |
| Find a part of the hardware | `bus.find` |
| Offer a command | `command` in the definitions, then `Next::Run`, and `bus.ran` when it is done. `sync_command` for one that answers directly with `OperateResp` instead of `OperationComplete` (`async="false"` in TR-181). `slow_command` for one that may take more than five minutes |
| Refuse a change, with the reason | `Next::Check`, and `bus.answer` |
| Hear from your own threads | `bus.teller` |
| Hear every word as it comes, such as events and new rows of others, and keep no picture | `Bus::relay`, and `bus.hear` |
| Change the configuration, if your file says `commits` | `bus.commit`. The answer is a `Committed` |
| Have the command of another manager done, if your file says `commits` | `bus.run`. The answer is a `Ran` |
| Keep a small runtime-state record across restarts, written only when it changes | `bus.remember` and `bus.remembered` |

You never write the number of rows of a table. The core counts them all, as `LampNumberOfEntries`.

## The file

`/etc/dot1os/managers/<name>.json` says what it is and what it may do. Whatever is not in there, it cannot do.

| Field | Meaning |
|---|---|
| `name` | Small letters, digits and hyphens. With the name of one of ours, it takes its place |
| `program` | What to start. It gets the name as its argument |
| `user` or `root` | The number of the user it runs as, or `true` to stay root. One of them has to be there. No two managers may have the same user |
| `rights` | What it may do without being root: `network` to change ports, addresses, routes and the firewall, `packets` to send and read them as they are, `clock` to set the clock |
| `owns` | Paths that it answers for, such as `Device.X_02D105_Lights.`. Nobody else may have them |
| `extends` | Fields that it adds to somebody else's object, such as `Device.WiFi.Radio.{i}.X_02D105_`. They begin with `X_` and your number, or your domain in capitals with hyphens for dots |
| `reads` | Paths whose values it may see |
| `checks` | `true` to be asked before a change to what it owns is accepted |
| `link` | `true` if what it owns may be the way to the controller, or a list of the paths that may. A change to it that cuts the gateway off is undone |
| `commits` | `true` if it may change the configuration and run commands, as `usp` does. Few need it |
| `services` | `true` if it may register dynamic USP Service subtrees and answer proxied requests, as `broker` does |
| `settings` | Names from `dot1os.conf` that it is given in its environment |
| `when` | A setting that has to be there for it to run |

A file that is wrong, or that wants what another one has, is left out. The core says so on its console, and the gateway
goes on.

Put the files and the programs in a folder called `managers`, beside `dot1os.conf`, and `pack.sh` puts them in the image.

**One of ours** is the same file in `crates/dot1os/managers`, and one line in
[`managers.rs`](https://github.com/ispx-limited/dot1os/blob/main/crates/dot1os/src/managers.rs). `make docs` adds it to the reference and the pictures, and `pack.sh` makes
its user.

## The bus

Standard input is a socket to the core, open both ways. Each message is its length in four bytes, the largest first, and
then JSON, up to 1 MB. When the socket closes, the core has gone, and so should you.

**What you say**

| Message | Meaning |
|---|---|
| `{"Own": {"defs": [...], "first_rows": []}}` | The parameters you answer for. Say it first |
| `{"Watch": {"prefixes": ["Device.X."]}}` | What you want to see. The first answer has everything there is |
| `{"Publish": {"values": {"path": "value"}}}` | Status that changed. All values are text. For configuration of yours it is what is in use, such as the channel that was chosen. Others see that until the configuration changes |
| `{"Found": {"table": "Device.X.", "place": "left"}}` | A part of the hardware is there. If it has no row yet, the core makes one. The answer is a `Place` |
| `{"Event": {"path": "Device.X.Rang!", "values": {"By": "me"}}}` | Something happened. Whoever watches hears it, and a controller that subscribed to it. `core` also keeps recent events in a bounded RAM ring for replay |
| `{"Ran": {"id": 7, "values": {"Lamp.4.Times": "3"}}}` | A command is done, and this is what it gave. If it could not be, `wrong` says why |
| `{"Withdraw": {"prefixes": ["Device.X.2."]}}` | Status that is gone, such as the row of a client that left |
| `{"Checked": {"id": 7, "wrong": null}}` | A change is right. If not, `wrong` is `[path, why]`, and the controller sees why |
| `{"Validate": {"id": 7, "ops": [...]}}` | Checks a proposed commit without applying, saving, or announcing it (requires `commits: true`). The answer is a `Validated` |
| `{"Replay": {"id": 7, "since": 100, "until": 200}}` | Queries `core`'s in-memory event ring for events in an optional UTC second window (requires `commits: true`). The answer is a `Replayed` |
| `{"Register": {"prefix": "Device.X_APP.", "defs": [...], "creatable": [...]}}` | Registers a dynamic USP Service subtree (requires `services: true`). Never saved |
| `{"Deregister": {"prefix": "Device.X_APP."}}` | Removes a dynamic USP Service subtree |
| `{"ServiceRows": {"created": [...], "deleted": [...]}}` | Announces rows created (with unique keys) or deleted inside a dynamic service subtree |
| `{"Proxy": {"id": 7, "prefix": "Device.X_APP.", "msg_type": 1, "body": "..."}}` | Forwards a raw hex-encoded USP `Msg.body` to the owner of a dynamic service prefix (requires `commits: true`) |
| `{"Proxied": {"id": 7, "msg_type": 2, "code": 0, "body": "..."}}` | Answers a `Proxy`. When `code` is 0, `body` is hex-encoded USP `Msg.body`; otherwise it is an error message |

A parameter is `{"path": "Device.X.{i}.Name", "kind": {"Text": {"max": 16}}, "writable": true, "default": ""}`. One that is writable is configuration: the core keeps
its value and tells you when it changes. The others are status, and you publish them. With `"key": true` a row of the
table is known by it, and a controller is told it of each row. Every table should have one.

| Kind | A value |
|---|---|
| `"Bool"`, `"Uint"`, `"Ulong"`, `"DateTime"` | `true` or `false`, a number of 32 bits, one of 64, a date and time |
| `{"Int": {"min": 1, "max": 4094}}` | A whole number in this range |
| `{"Text": {"max": 64}}` | Text of so many characters |
| `{"Secret": {"max": 63}}` | The same, for a password. Only you are told it. A controller can set it, and reads nothing |
| `{"Hex": {"max": 255}}` | Up to so many bytes, as two hexadecimal digits each |
| `"Place"` | The `Alias` of a row that stands for a part of the hardware. See below |
| `{"Choice": ["Low", "High"]}` | One of these words |
| `"Ipv4"`, `"Ipv6"`, `"Mac"` | An address, or nothing |
| `{"Row": ["Device.IP.Interface."]}` | A row of one of these tables, such as `Device.IP.Interface.2`, or nothing |
| `{"Event": ["By"]}` | Not a value: something that can happen, with these fields. Its path ends with `!` |
| `{"Command": {"input": ["Times"], "output": ["Lamp.{i}.Times"]}}` | Not a value: something that can be done, with what it takes and gives. Its path ends with `()`. With `"longest": 1800` it may take that many seconds, and an hour at most |
| `{"List": {"of": "Ipv4", "most": 4}}` | Up to four of the same, with commas |

The core refuses a value that does not fit, before you hear of it. A `Row` has to exist, and it cannot be deleted while
something points at it. Both can be made in the same commit.

**Rows for hardware.** A table whose `Alias` has the kind `Place` holds what is built in, such as radios. Say
where each part is, and you are told its row. The number of the row says nothing: there can be a 2 and a 5 with
nothing between them, and a model can [choose them](routers.md#describe-a-model). A row stays when its part is gone, and a controller can
change its settings but not add or delete it.

**What you hear**

| Message | Meaning |
|---|---|
| `{"Changed": {"values": {"path": "value"}}}` | Values that you watch. `null` means that it is gone |
| `{"Rows": {"new": ["Device.X.4."], "gone": []}}` | Rows that came or went under what you watch. The values of a new one were in the `Changed` before |
| `{"Event": {"path": "Device.X.Rang!", "values": {...}}}` | Something happened under what you watch |
| `{"Check": {"id": 7, "values": {...}}}` | A change that somebody wants, before it is accepted. Answer within two seconds |
| `{"Validated": {"id": 7, "valid": true, "managers": [...], "reachability_trial": false, "refusals": []}}` | Result of a dry-run `Validate`, listing owning managers and whether a real commit starts a reachability trial, or every refusal with its operation index, path, and reason |
| `{"Replayed": {"id": 7, "buffer_start": 90, "events": [...]}}` | Result of a `Replay` query with the oldest retained timestamp (`buffer_start`) and matching buffered events |
| `{"Run": {"id": 7, "path": "Device.X.Blink()", "values": {"Times": "3"}}}` | Somebody wants this command done. Answer with `Ran`, now or later. It fails if you stop, or after five minutes, or after what the command says is its longest |
| `{"Prove": {"id": 7}}` | For one that commits. A change that it asked for may have cut the gateway off. Say `{"Proved": {"id": 7}}` once the controller answers, or the change is undone |
| `{"Undone": {"paths": ["Device.X.Colour"]}}` | That happened, and these are as they were |
| `{"Place": {"place": "left", "row": "Device.X.2."}}` | The row of a part that you found |
| `{"Known": {"defs": [...]}}` | Parameters that exist under what you watch |
| `{"Service": {"prefix": "Device.X_APP.", "defs": [...], "creatable": [...]}}` | A dynamic USP Service subtree is live under a watched prefix |
| `{"ServiceGone": {"prefix": "Device.X_APP."}}` | A dynamic USP Service subtree has been removed |
| `{"ServiceRows": {"created": [...], "deleted": [...]}}` | Rows created or deleted inside a dynamic service subtree |
| `{"Proxy": {"id": 7, "prefix": "Device.X_APP.", "msg_type": 1, "body": "..."}}` | A proxied USP request for a dynamic service prefix this manager owns |
| `{"Proxied": {"id": 7, "msg_type": 2, "code": 0, "body": "..."}}` | The reply to a `Proxy` |

## Who hears of it

Your table and your events work as ours do. Nothing in dot1os has to know what they are.

```mermaid
flowchart LR
    yours[your manager] -->|Publish, Withdraw, Event| core
    core -->|to whoever watches| other[another manager]
    core --> usp -->|to whoever subscribed| controller([controller])
```

- **In the gateway**, a manager names what it wants with `Watch`, as far as the `reads` in its file go.
- **A controller** adds a row to `Device.LocalAgent.Subscription.`: `ObjectCreation` or `ObjectDeletion` for the rows of a table,
  `ValueChange` for values, `Event` for events, and `OperationComplete` for what came of a command.
- **A row is new** when the first value in it is published, and gone when the last one is withdrawn. A new row is told with its
  keys, as far as they are known by then.
- **A secret** is told to nobody but its owner.

[The example](https://github.com/ispx-limited/dot1os/blob/main/crates/dot1os/tests/maker/lights.py) has a table, an event and a command, and a test in which a controller uses them.

## What you can count on

- `/run/managers/<name>` is a folder in memory that is yours, and that nobody else can look in.
- If you stop, you are started again, and your configuration is told to you from the start.
- Your settings are saved, and survive restarts and upgrades.
- If you are slow, only changes to what you own are slow.
- A controller sees your parameters beside the standard ones, with nothing to do on its side.
