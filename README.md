<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dot1os-dark.svg">
    <img alt="dot1os" src="docs/assets/dot1os-light.svg" width="360">
  </picture>
</h1>

An open source operating system for broadband gateways: the router an internet
provider puts in a home. It is the whole system, from the kernel up, and
not an app on another one. The name comes from the address such a router usually has, the
one that ends in `.1`.

**Status: early.** The control plane runs in a container and a USP controller can manage
it. It moves no traffic yet, and there is no image yet that a router can start.

- [The plan](docs/plan.md): where it is going, and what is next.
- [The goals](docs/goals.md), [the architecture](docs/architecture.md) and
  [the decisions behind them](docs/decisions/README.md), all open to challenge.

## Why

Much of the software on today's gateways has been built up over many years, with
stacks from different eras joined together to make each feature work. It has served
a lot of homes. It is also slow to change:

- **The build is heavy.** Yocto, which RDK-B is built with, asks for
  [140 GB of free disk](https://docs.yoctoproject.org/ref-manual/system-requirements.html).
  A build of an OpenWrt-based gateway system for one router took 12 GB when we
  measured it.
- **The test loop is long.** Seeing a small change work can mean building an image
  and booting a virtual machine or a router.
- **State is spread out.** Settings live in many services and files, so it is hard to
  say what a gateway will do, or to undo a change that cut it off.

That is a cost for people, and a larger one for AI tools, which work best when they
can make a small change and see the result in seconds.

## What it is

- **Small to build.** Work on the control plane needs a Rust toolchain and nothing
  else. No cross-compiler, no kernel source.
- **Runs anywhere.** The same control plane runs as a program on a laptop, in a
  container and on a router.
- **Declarative.** One configuration describes the whole gateway. A change is
  compared, committed and, if it cuts the gateway off, undone.
- **Modular, with an SDK.** A feature is a manager in its own process, on one internal bus.
  It can be written, tested and restarted without the rest.
- **Made for the standards.** TR-181 is the data model. USP (TR-369) and TR-069
  manage it.
- **Not built against its users.** Root needs no vendor code and no secret key. Anything
  that inspects traffic, such as parental controls or malware blocking, is visible to the
  subscriber and works on the gateway.
- **Built with AI, checked by machines and people.** See
  [how AI is used](CONTRIBUTING.md#using-ai).

## Try it

You need Docker, an MQTT broker and a USP controller that uses it.

```
docker build -t dot1os .
docker run --rm --init \
  -e DOT1OS_OUI=02D105 -e DOT1OS_SERIAL=0001 \
  -e DOT1OS_USP_BROKER=broker.example:1883 \
  -e DOT1OS_USP_CONTROLLER=self::controller \
  dot1os
```

It introduces itself as `os::02D105-0001`. Every setting, and what a
controller can read and change, is in [the reference](docs/reference.md). The configuration is
kept in `/var/lib/dot1os`.

What works: reading and changing `Device.DeviceInfo.`, subscriptions to changed values, and
saved commits. **The connection to the broker is not encrypted yet, so use it in a lab only.**

## What it is not

- **Not a new kernel.** It runs on Linux and uses the drivers that exist.
- **Not a replacement for OpenWrt** on hobbyist routers. The user is an internet
  provider that manages gateways by the thousand.
- **Not a fork** of OpenWrt, prplOS or RDK-B.
- **Not NixOS on a router.** It borrows the idea that one configuration describes the
  system. [Liminix](https://www.liminix.org/) is the project to look at if you want Nix
  itself.
- **Not managed by NETCONF or YANG.**

## Contributing

The most useful thing now is an argument against one of the
[decisions](docs/decisions/README.md), above all from people who have shipped
gateways. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

[Apache License 2.0](LICENSE). A firmware image will also hold software under other
licences, such as the Linux kernel under GPL-2.0.
