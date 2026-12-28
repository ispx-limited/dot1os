<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dot1os-dark.svg">
  <img alt="dot1os" src="docs/assets/dot1os-light.svg" width="360">
</picture>

**The tiny, fast operating system for broadband gateways.**

[Get started](#get-started) · [See it work](#see-it-work) · [Plan to 1.0](docs/plan.md) · [Reference](docs/reference.md) · [Decisions](docs/decisions/README.md)

</div>

> [!WARNING]
> **dot1os is early and will change a lot before 1.0.** It starts as the whole system on a first home router, and
> a USP controller manages it. A computer on its LAN port reaches the internet, so far in emulated routers only, and
> the link to the controller is not encrypted. **Use it in a lab.**

dot1os is the software inside the router that an internet provider puts in a home. It is the whole
system, from the kernel up, written in Rust and open source.

- **Up in a blink.** [One second](docs/goals.md#measured) after the kernel starts, the router has an address,
  its controller manages it and you can log in. That is at the speed of a 716 MHz home router, and not of a
  desktop.
- **Tiny.** The whole system is one file of 2.4 MB, with Linux, the control plane, SSH and a shell in it.
  It runs in 10 MB of memory, kernel included.
- **Tested in seconds, at a router's speed.** A fresh clone builds and passes its tests in 3 seconds on a fast
  machine. Whole images then start in emulated routers as slow as real ones, with limits on time and memory.
- **Hard to knock over.** Every feature is a process of its own. Kill one and it comes
  back by itself, with its state, while the rest carry on.
- **Every change is a commit.** It applies as a whole or not at all, it is on disk before anyone is told,
  and it survives a restart.
- **USP, and nothing older.** One live connection to the controller carries every change and event, both ways at
  once. The gateway listens for nothing. TR-181 is the data model inside, not a translation on top.
- **Safe by construction.** The compiler refuses unsafe code. What reads from the network has a user of its
  own and no rights, and each process gets only the settings and the data it was granted.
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

It introduces itself as `os::02D105-0001`. It is the same program a router runs, not a simulation. The
[reference](docs/reference.md) has every setting and everything a controller can read and change.

### Start the whole system

With Docker, this builds a kernel, puts dot1os inside, starts it in emulated 32-bit ARM routers as slow as
real ones, manages it and logs in to it. The first line takes a few minutes, once. The second takes under a
minute.

```sh
make image-parts
make image-test
```

## See it work

This code is from the repository, and a check keeps it that way.

### Kill a process, keep the gateway

The device manager is killed. The controller still gets an answer, because the bus keeps the last state,
and the USP manager never noticed.

```rust
let usp = manager(&gateway, "usp");
kill(&gateway, "device");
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

This is everything the device manager may do: publish under one path. It sees nothing of the others and
cannot change the configuration.

```rust
Manager {
    name: "device",
    owns: &["Device.DeviceInfo."],
    reads: &[],
    commits: false,
    user: Some(101),
    environment: device,
},
```

## How it fits together

```
  USP   local API   apps
   |        |        |
 ==+========+========+============  bus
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
| One image: kernel, dot1os, SSH | Works now | On a home router, a bench router, and emulated ones |
| It lasts | Next | 20 restarts in a row, and it always finds its way back |
| WAN, LAN, firewall | Then | A bad change undoes itself, with nobody sent out |
| Wi-Fi | Then | Settings from the provider and the subscriber, side by side |
| Encryption, signed upgrades | Then | Upgrades without a restart |
| Apps, an SDK | Then | Your own managers and apps |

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
