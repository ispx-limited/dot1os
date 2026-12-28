<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dot1os-dark.svg">
  <img alt="dot1os" src="docs/assets/dot1os-light.svg" width="360">
</picture>

**The tiny, fast operating system for broadband gateways.**

[Get started](#get-started) · [See it work](#see-it-work) · [Plan to 1.0](docs/plan.md) · [Reference](docs/reference.md) · [Decisions](docs/decisions/README.md)

</div>

> [!WARNING]
> **dot1os is early and will change a lot before 1.0.** The control plane works and a USP controller can
> manage it. It carries no traffic yet, there is no image to put on a router, and the link to the
> controller is not encrypted. **Use it in a lab.**

dot1os is the software inside the router that an internet provider puts in a home. It is the whole
system, from the kernel up, written in Rust and open source.

- **Up in a blink.** A gateway is up and known to its controller
  [a tenth of a second](docs/goals.md#measured) after its container starts.
- **Tiny.** The control plane is one file of less than a megabyte. All of it runs in under 2 MB of memory.
- **Tested in seconds.** From a fresh clone, 3 seconds builds it and runs every test, on a 24-core
  machine. No board, no virtual machine, no cross-compiler.
- **Hard to knock over.** Every feature is a process of its own. Kill one and it is back in under a
  tenth of a second, with its state, while the rest carry on.
- **Every change is a commit.** It applies as a whole or not at all, it is on disk before anyone is told,
  and it survives a restart.
- **Speaks the standards.** TR-181 is the data model inside, not a translation on top. USP manages it
  today, with TR-069 to come.
- **Safe by construction.** The compiler refuses unsafe code, nothing needs root, and each process gets
  only the settings and the data it was granted.
- **Built for AI, and people.** Small parts, clear rules and a test loop in seconds. The checks catch a
  change that forgets its documents.

## Get started

You need git, make and [Rust](https://rustup.rs/). The right version of Rust fetches itself.

```sh
git clone https://github.com/ispx-limited/dot1os && cd dot1os
make test
```

That starts whole gateways, manages them, kills their processes one by one and restarts them.

Or paste this into your coding agent:

```text
Clone https://github.com/ispx-limited/dot1os, read AGENTS.md and docs/plan.md, and run make lint test.
```

### Run a gateway

Point it at your MQTT broker and your USP controller:

```sh
docker build -t dot1os .
docker run --rm --init \
  -e DOT1OS_OUI=02D105 -e DOT1OS_SERIAL=0001 \
  -e DOT1OS_USP_BROKER=broker.example:1883 \
  -e DOT1OS_USP_CONTROLLER=self::controller \
  dot1os
```

It introduces itself as `os::02D105-0001`. It is the same program a router runs, not a simulation. The [reference](docs/reference.md) has every setting and everything a controller can
read and change.

### Build it for a router

```sh
make arm
```

One file for 32-bit ARM, linked by Rust alone. It has run on a real home router, with a real controller.

## See it work

This code is from the repository, and a check keeps it that way.

### Kill a process, keep the gateway

The system manager is killed. The controller still gets an answer, because the bus keeps the last state,
and the USP manager never noticed.

```rust
let usp = manager(&gateway, "usp");
kill(&gateway, "system");
assert_eq!(controller.read("Device.DeviceInfo.SerialNumber"), "T1", "its last state is kept");
assert_eq!(manager(&gateway, "usp"), usp);
```

### Say what you own, and get the rest free

A manager lists its parameters. Being readable, writable, checked, saved, and in the documents follows
from that.

```rust
number("UpTime"),
number("MemoryStatus.Total"),
number("MemoryStatus.Free"),
Def::config("Device.DeviceInfo.FriendlyName", Kind::Text { max: 32 }, ""),
Def::config("Device.DeviceInfo.ProvisioningCode", Kind::Text { max: 64 }, ""),
```

### Grant only what is needed

This line is everything the system manager may do: publish under one path. It sees nothing of the others and
cannot change the configuration.

```rust
Manager { name: "system", owns: &["Device.DeviceInfo."], reads: &[], commits: false, environment: system },
```

## How it fits together

```
  USP   TR-069   local API   apps
   |      |          |        |
 ==+======+==========+========+===  bus
   |         |        |       |
 core:      WAN      LAN    Wi-Fi ...
 commits,    |        |       |
 TR-181      |        |       |
      +------+--------+-------+---+
      |     hardware interface    |
      +---------------------------+
```

Managers publish what they know and listen for what they need. None of them waits for another, so they
all start at once and in any order. [Architecture](docs/architecture.md)

## Where it is going

| | | |
|---|---|---|
| Control plane, commits, USP | Works now | In a container, and on a home router |
| One image: kernel, dot1os, SSH | Next | Starts on a real router, and always finds its way back |
| WAN, LAN, firewall | Then | A bad change undoes itself, with nobody sent out |
| Wi-Fi | Then | Settings from the provider and the subscriber, side by side |
| Encryption, signed upgrades | Then | Upgrades without a restart |
| TR-069, apps, an SDK | Then | Your own managers and apps |

The [plan](docs/plan.md) says what each step must prove, and the [goals](docs/goals.md) put numbers on it: 20
seconds from power to Wi-Fi is one of them.

## Made for the people who use it

A subscriber can see any service that inspects their traffic, and it works on the router in their home.
Root needs no vendor code and no secret key. These are [decisions](docs/decisions/README.md), written down
and open to challenge, not promises.

## Join in

The best thing you can bring is experience with real gateways: tell us where a
[decision](docs/decisions/README.md) will not survive them. [CONTRIBUTING.md](CONTRIBUTING.md) has the rest.

dot1os is under the [Apache License 2.0](LICENSE). A firmware image also holds software under other
licences, such as Linux under GPL-2.0.
