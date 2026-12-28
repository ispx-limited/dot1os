# 0022: A model is a description that its maker owns

Status: Accepted
Date: 2026-12-28

## Context

A maker wants to sell a router with dot1os on it. Today that takes a change to this repository: a file in `image/routers`,
and things that our code takes for granted. It assumes one port to the provider and one to the home, and that the home is
192.168.1.0/24. A maker with four ports, a fibre module and three radios cannot say so.

Much about a router can be found out by asking it. Linux knows its ports, radios, memory and flash, from the device tree
or from the bus they are on. Some things nobody can find out by asking: what is printed beside a socket, where a light is
and what it means, or which button resets.

## Decision

**Discover what the hardware can tell, and describe only what it cannot.**

| Discovered | Described |
|---|---|
| Which ports and radios there are | What is printed beside each socket, where it is, and its colour |
| Speeds, bands, channels, widths | Which port is for the provider at first, until dot1os has worked it out |
| Chip, memory, flash | Lights and buttons: where they are, and what they mean |
| | Name of the maker and the model |
| | Where the factory's data is ([0020](0020-one-image-for-every-unit-and-each-proves-who-it-is.md)), and which firmware the radios need |
| | Antennas and limits of power that the approval of the product asks for |
| | The configuration it starts with, such as the address of the home's network |

- **A model is a folder of data, and it can be anywhere.** `pack.sh` is given its path. A maker keeps it in a repository
  of its own, and changes nothing in ours. The ones in this repository are examples that we test, and have no rights that
  a maker's does not.
- **A description never repeats what can be discovered.** Two sources for one fact will differ one day.
- **It may say what must be there**, such as four ports and three radios. If one is missing, dot1os reports a fault. A
  factory can use that as a test of each unit.
- **It names hardware by where it is**, the path that Linux gives it in the device tree or on the bus. Names such as
  `eth0` depend on the order in which things start.
- **It works without one.** A computer or a virtual machine with no description gets every port and radio that is found,
  under plain names.
- **It is checked.** The format has a version. A wrong description fails when the image is made, and says which line.
- **What a maker adds is code only when it has to be.** A chip that Linux does not cover gets a `chipset-*` crate
  ([0013](0013-an-image-holds-only-what-its-router-needs.md)). A parameter that TR-181 lacks starts with `X_` and the
  maker's number, as TR-181 asks.
- **The controller sees it.** Lights go in `Device.LEDs.`, which has their place on the case. TR-181 has nothing for what
  is printed beside a socket. That goes in the `Alias` of the port, after the `cpe-` that TR-181 puts before a name
  which the gateway gave. A provider's support can read it there.

**Nothing about a home is fixed in the code.** Addresses, ranges, leases, ports and what each is for are
configuration. The
description gives the first values, and a commit changes them.

## Consequences

- The support desk of a provider can say "the yellow socket marked WAN", because the controller knows it.
- What is fixed today has to move: the address of the home, its range and lease, and one port on each side. That comes
  before Wi-Fi is finished, because Wi-Fi joins the same network.
- The format is an interface that makers depend on. It changes with care, and an old one is still read.
- Settings must survive a restart for any of this to be useful, so that moves up in the plan.
- A description can be wrong in ways that no check finds, such as a wrong colour. Its maker answers for it.

## Alternatives

- **Discover everything.** It is what a computer does, and is right for one. No computer knows that its light is green
  because the line is up.
- **Describe everything.** What many router systems do. Each model then repeats what the hardware says, and is wrong when
  a maker changes a part.
- **Put it all in the device tree.** Linux reads it from there for what it drives, and we use that. It is part of the
  kernel's build, has no place for a colour or a first configuration, and an x86 router has none.
- **Keep every model in this repository.** One place to look. A maker would wait for us to sell its product.
