<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dot1os-dark.svg">
  <img alt="dot1os" src="docs/assets/dot1os-light.svg" width="360">
</picture>

**The tiny, fast operating system for broadband gateways.**

[Get started](#get-started) · [See it work](#see-it-work) · [Roadmap](https://github.com/ispx-limited/dot1os/milestones) · [Reference](docs/reference.md) · [Decisions](docs/decisions/README.md)

</div>

> [!WARNING]
> **dot1os is early and will change a lot before 1.0.** It runs a home router, with several networks, and puts computers online by cable and over Wi-Fi.
> Upgrades are not signed yet, and a gateway cannot prove which one it is. **Use it in a lab.**

dot1os is the software inside the router that an internet provider puts in a home. It is the whole
system, from the kernel up, written in Rust and open source.

- **Fast.** Up to [922 Mbps](docs/goals.md#measured) through a home router, with NAT and the firewall on.
- **As many networks as you like.** Main, guests, things, cameras: each with its own VLAN, addresses and rules. A
  controller adds one to a running gateway in a single request, and the others go on.
- **Wi-Fi that asks the radio.** Bands, channels and widths come from the hardware and not from a list, with WPA3 from the
  start. Any number of radios, and any number of names on each. In the tests a phone connects in every band, 6 GHz included.
- **Wi-Fi that looks after itself.** Each radio listens to the neighbours and takes a quiet channel. A phone that holds on
  to a weak signal is moved to the radio that suits it better, and every move is logged with its reason and what came of it.
- **A bad change undoes itself.** If a change cuts the gateway off from its controller, it goes back to the settings that
  worked, by itself, in about a minute and a half. Then it reports what it undid. Nobody has to visit.
- **Online in under 10 seconds.** That is a real home router, from the start of its kernel until its controller manages it over an encrypted link
  and its Wi-Fi is on the air in both bands. The cable takes three of them to agree on its speed. [How it was measured](docs/goals.md#measured)
- **Tiny.** The whole system is one file of 4.6 MB, with Linux, the control plane, Wi-Fi, SSH and a shell in it.
  It runs in 12 MB of memory, kernel included.
- **Online by the book, over PPPoE or DHCP.** Both clients are our own and are written from the RFCs. [One page](docs/standards.md)
  says which ones they follow, and the few points where they do something else, with the reason. They are tested against
  servers that others wrote.
- **IPv6 for the home.** The gateway asks the provider for a prefix, over PPPoE and DHCP alike, and gives each network a part of
  it, and each router that somebody has at home. When the provider changes the prefix, every computer hears within seconds that the old one is gone. Nobody gets in from
  outside, as with IPv4.
- **PPPoE that comes back.** It works on a VLAN and with full packets of 1500 bytes. When the provider goes away without a word it
  notices, and after a power cut it ends the session from before, so that a provider that allows one lets it in again.
- **Closed from the first moment.** The firewall drops what no rule lets in, and the gateway forwards nothing until
  the rules are in place. A test plays a neighbour on the provider's side who tries to get in, over SSH as well.
- **More than one controller.** Several manage a gateway at the same time, each over its own brokers. If one broker is gone, the next is used, and nobody else notices. Roles
  say what each may see and change, down to a single value, and what one may not see does not exist for it.
- **It knows who it talks to.** With an `mqtts://` address the link to the controller is encrypted. The broker then has to show a certificate that your own authority vouches
  for, or a public one. In the tests five others try to pose as it, and hear nothing, not even a password.
- **It knows what time it is.** It asks the servers that the provider names, or yours. In a test one of three says that it is tomorrow, and is not
  believed. What asks may set the clock and nothing else.
- **A new system in 25 seconds.** Send an image, restart, and it is [running and proven](docs/goals.md#measured).
- **Upgrades that are signed.** Your controller sends them, now or at night. The gateway takes only what somebody signed whom it knows, for this provider and this router. [You hold the key](docs/upgrades.md),
  and you can change to images of your own without asking anybody.
- **A bad upgrade undoes itself.** A new system goes beside the one that works, never over it. If it does not prove
  itself in three starts, the router is back on the last good one, with nobody touching it.
- **Hard to knock over.** Every feature is a process of its own. Kill one and it comes
  back by itself, with its state, while the rest carry on.
- **Tested at a router's speed.** Whole images start in emulated routers as slow as real ones, with computers on their
  ports. What makes the start slower than its limit fails the tests.
- **Yours to ship.** One [profile](docs/profile.md) has your controllers, your brokers, your login and any other default, for every model of router. A new image brings its new defaults to gateways in use, but never over something that was changed on one of them.
- **One image for all of a model.** Each router reads its own serial number and addresses from where the factory wrote them. Your controller can then give each one a password of
  its own, and if that does not work, the router goes back to the one that did.
- **Every change is a commit.** It applies as a whole or not at all, and it is saved before anyone is told. It survives
  restarts and upgrades, and a power cut in the middle of a save leaves the settings from before.
- **USP, and nothing older.** One live connection to the controller carries every change, event and command, both ways at
  once. A controller sees devices join and leave as it happens, and can ask who else is on the air. No port has to be open for it. TR-181 is the data model inside, not a translation on top.
- **Safe by construction.** The compiler refuses unsafe code in every crate but four small ones, which hold a few calls to the kernel and to hostapd, and nothing else. What
  reads from the network has a user of its own and no rights, what changes the network can do that and nothing else, and each process gets only the settings and the data it
  was granted. A fuzzer throws made-up input at the code that reads what strangers send.
- **Built for AI, and people.** Small parts, clear rules and a test loop in seconds. The checks catch a
  change that forgets its documents.

## Get started

You need git, make, [Rust](https://rustup.rs/), and OpenSSL to build with: `apt install libssl-dev pkg-config` on Debian and Ubuntu. The right
version of Rust fetches itself.

```sh
git clone https://github.com/ispx-limited/dot1os && cd dot1os
make test
```

That starts whole gateways, manages them, kills their processes one by one and restarts them.

Or paste this into your coding agent:

```text
Clone https://github.com/ispx-limited/dot1os, read AGENTS.md and docs/plan.md, and run make lint test.
```

### Run a whole router, in a container

It takes 8 MB. With [containerlab](https://containerlab.dev), this starts a provider, a router and a computer at home, and
the computer is online through PPPoE, IPv4 and IPv6:

```sh
make image-parts
make lab LAB=pppoe
docker exec -it clab-dot1os-pppoe-home ping 198.51.100.80
```

It is the same program that a real router runs, and it does not know the difference. Put it in
[a lab of your own](docs/containers.md), next to your BNG.

### Run the control plane alone

It needs no rights at all. Point it at your USP controller and its MQTT broker. `mqtts://` is for a broker with TLS, and `mqtt://` for one without:

```sh
docker build -t dot1os .
docker run --rm --init \
  -e DOT1OS_OUI=02D105 -e DOT1OS_SERIAL=0001 \
  -e DOT1OS_USP_BROKER=mqtts://broker.example:8883 \
  -e DOT1OS_USP_CONTROLLER=self::controller \
  dot1os
```

It introduces itself as `os::02D105-0001`. The
[reference](docs/reference.md) has every setting and everything a controller can read and change.

### Start the whole system

With Docker, this builds the kernels, puts dot1os inside, and starts it in emulated routers as slow as
real ones. It manages them, puts computers on their ports, sends one online and has another try to break in. The
first line takes a few minutes, once. The second takes a minute or two.

```sh
make image-parts
make image-test
```

### Ship it with your own defaults

For an internet provider: [one file](docs/profile.md) for all your gateways, whatever their model. [What opens a gateway, and how to keep it shut](docs/hardening.md)

### Put it on a router

[The routers page](docs/routers.md) says which ones it runs on, what works on each, and how to do it without breaking
one.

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

### Say it once, and get the rest free

This is all that there is to an object of the data model. Being checked, saved, readable, counted, told to whoever
subscribed, and in the documents follows from it. To add a value is one more line.

```rust
object! {
    /// Somebody who is connected.
    pub status struct Device in "Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}." by MACAddress {
        MACAddress: Mac,
        Active: bool,
        /// In dBm.
        SignalStrength: Option<Number<-200, 0>>,
        /// In kbps, towards the device and from it.
        LastDataDownlinkRate: Option<u32>,
        LastDataUplinkRate: Option<u32>,
    }
}
```

Our managers are made with [the same SDK](docs/managers.md#in-rust) that yours gets.

### Grant only what is needed

This file is everything the device manager may do: publish under one path, and read six settings. It sees nothing of
the others and cannot change the configuration.

```json
{
  "name": "device",
  "user": 101,
  "owns": ["Device.DeviceInfo."],
  "settings": ["DOT1OS_OUI", "DOT1OS_SERIAL", "DOT1OS_MANUFACTURER", "DOT1OS_MODEL", "DOT1OS_CLASS", "DOT1OS_HARDWARE"]
}
```

Yours is written the same way, in any language, and nothing of ours has to change. It can add its own fields to a standard
object, or take the place of a manager of ours. [How to write one](docs/managers.md)

## How it fits together

```mermaid
flowchart TB
    controller([controller]) <-->|USP| usp
    subgraph gateway
        core[core: the bus and the commits]
        core <--> device & dhcp & firewall & network & ppp & time & usp & wifi
        linux[Linux: ports, radios, routes, firewall, NAT]
        firewall & network & ppp & wifi -->|set up| linux
    end
    internet([internet]) <-->|traffic| linux <-->|traffic| home([home])
```

Around the core are the managers, one process for each job. They never talk to each other. Each one tells the core what it
knows and hears from the core what it needs, so they all start at once and in any order. `usp` is the one that a
controller speaks to. The home's traffic goes through Linux alone, and none of our processes is in its way.
[Architecture](docs/architecture.md)

## Where it is going

| | | |
|---|---|---|
| Control plane, commits, USP | Works now | In a container, and on a router |
| A whole router in a container | Works now | For labs, with a provider and a home beside it |
| One image: kernel, dot1os, SSH | Works now | On real routers, and in emulated ones |
| Networks, VLANs, DHCP, NAT, firewall | Works now | Any number of each |
| PPPoE to the provider | Works now | In emulated routers, not yet on a real one |
| Wi-Fi | Works now | WPA3, any number of radios and names. Tested in every band, and on a router in 2.4 and 5 GHz |
| A quiet channel, and devices on the better radio | Works now | On a router too, with a phone carried through a house |
| A bad change undoes itself | Works now | On a router too, with nobody sent out |
| IPv6 | Works now | For the home in emulated routers. A real one has an address, and no prefix yet. SLAAC, and DHCPv6 with a prefix from the provider |
| DHCPv6 with addresses, and prefixes for routers at home | Works now | In a lab, with one dot1os behind another |
| The time, over NTP | Works now | In emulated routers, not yet on a real one |
| Several controllers and brokers, each controller with its roles | Works now | Tested with two controllers, one of them with a second broker |
| An encrypted link to the controller | Works now | TLS 1.2 and 1.3, for an `mqtts://` address. A broker that cannot show who it is hears nothing |
| Signed upgrades | Then | Upgrades without a restart |
| Your own managers | Works now | In any language, as part of an image |
| Apps in containers | Then | Installed by the provider, with rights that it can see |
| Mesh, for homes that need more than one access point | Then | |

The [roadmap](https://github.com/ispx-limited/dot1os/milestones) says what comes in each version, and the [goals](docs/goals.md) put numbers on it: 20
seconds from power to Wi-Fi is one of them.

## Made for the people who use it

A subscriber can see any service that inspects their traffic, and it works on the router in their home.
Root needs no vendor code and no secret key. These are [decisions](docs/decisions/README.md), written down
and open to challenge, not promises.

## Join in

The best thing you can bring is experience with real gateways: tell us where a
[decision](docs/decisions/README.md) will not survive them. [CONTRIBUTING.md](CONTRIBUTING.md) has the rest.

dot1os is under the [Apache License 2.0](LICENSE). A firmware image also holds software under other
licences, such as Linux under GPL-2.0, and the firmware of its radios, which comes from their maker.
