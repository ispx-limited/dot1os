# Architecture

How the parts fit together. Each choice has a [decision record](decisions/README.md)
with the reasons and what was turned down.

```mermaid
flowchart TB
    controller([controller]) <-->|USP over MQTT| usp
    subgraph gateway
        init -->|starts and watches| core[core: starts the managers, carries the bus, keeps the commits]
        core <--> usp & device & ssh & wan & dhcp & firewall & lan & dhcp-server
        linux[Linux: ports, addresses, routes, firewall, NAT]
        wan & firewall & lan -->|set up| linux
    end
    provider([provider and internet]) <-->|traffic| linux <-->|traffic| home([home])
```

This is what runs on a router today. `init`, the core and each manager around it are processes.

- **The core is the bus.** Every manager has one connection, to the core, and none to another manager.
- **`usp` is a manager like the rest.** It is the only one that may commit. It calls the controller through an MQTT
  broker, by way of Linux like any other program.
- **Managers tell Linux what to do, and Linux does it.** `wan`, `lan` and `firewall` set ports, addresses, routes and
  rules. The traffic of the home passes through the kernel and through none of our processes.
- **`init` is the first program.** It starts the core, and watches whether the start is good. A small manager that is
  not in the picture, `proof`, helps it.

Decided and not there yet: Wi-Fi, a local API, apps, and [a layer](#hardware-interface) between the managers and Linux.

## Configuration and commits

Everything a gateway should do is in one configuration. Every change, whichever way it
arrives, becomes a commit: checked as a whole, applied as a whole, and recorded.
([0003](decisions/0003-the-configuration-is-declarative-and-changes-are-commits.md),
[0007](decisions/0007-provider-and-subscriber-settings-are-separate-layers.md))

Today a commit is checked, applied, recorded and saved. The ports, and the addresses for them, are not in the
configuration yet. They come from [settings](reference.md#settings) in the image, which allow one port to the provider
and one network at home. Any number of each is [decided](decisions/0023-every-part-of-a-network-is-a-row.md) and next.

**Decided and not built:** a change that could cut the gateway off, such as one to the WAN, is applied and then watched.
If the controller cannot be reached, the gateway goes back to the settings before it and reports that. There is no step
for a person, because nobody sits at the command line of a gateway in a home.

## Who controls the gateway

The provider manages it, and the subscriber will have settings of their own. Layers are to settle which setting wins.
They are decided and not built, so today there is one. They will not be a lock, and root is not held back by a vendor.
([0010](decisions/0010-root-is-not-locked-behind-a-vendor.md),
[0011](decisions/0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md))

## Managers and the bus

A manager owns one domain, such as the WAN or Wi-Fi
([0017](decisions/0017-managers-are-domains.md)), and runs in its own process. It is given the part of the
configuration it owns, works out what must change, and makes the change.

Managers meet only on the bus. They publish state and listen for state. None of them waits
for another, so they all start at once and in any order, and one that crashes comes back
without the rest noticing. On a router they ship as one executable, to share memory.
([0008](decisions/0008-separate-managers-on-one-bus-in-one-executable.md))

The core never waits for the disk either. A commit is saved by a thread of its own, and is announced
only once it is safe. Status and everything else carry on in the meantime.

In a container it is saved in a file. On a router it goes to a part of the flash that both systems share, so it survives
an upgrade. There is no file system there. Each save is a record with a number and a checksum, after the last one, and
the highest one that is whole is the configuration. A test cuts the power after every byte of a save. It is not
encrypted yet, and somebody who takes the router apart can read it.

The core starts each manager with its end of the connection already in place. There is no
socket on disk to find, and a manager cannot claim to be another. What each one may own, see and
change is in a file of its own, in `crates/dot1os/managers`. A maker adds managers with files of the same kind, or
puts its own in the place of one of ours ([how](managers.md)). No two may own the same thing. The later one is left out.

A manager runs as a user of its own. What may change ports and rules has that one right, and is not root. `ssh` and
`proof` still are, and so are `init` and the core.

The core knows the shape of every value: numbers with a range, a choice of words, addresses, lists, and rows of other
tables. A commit that would leave a value pointing at a row that is not there is refused as a whole.

A commit goes past the managers that asked to be asked, and each looks at its own part. If one says no, nothing of the
commit applies, and the controller hears why. One that does not answer within two seconds counts as a no. They can share a table of status: `wan` answers for the first port, and `lan` for the rest.

The ports to the home are in a bridge, so they are one network, and the gateway has its address there. The DHCP client
hears and speaks on the port to the provider only, and the server in the home's network only. The gateway does not tell the provider's network where the
home's address is, and does not believe a computer in the home that says it is a router.

The firewall is closed before it is opened. Its first rules let in answers, pings and what DHCP and IPv6 need. The
rest follows as the ports appear, and each new set replaces the old one in one step. Only when both ports are in the
rules does the gateway start to forward, and only then does the DHCP server call it a router. The rules are in the
kernel, so they stay if the process dies. Only IPv4 is forwarded so far.

The first packets of a connection go through the rules. After that it is in the kernel's flowtable, and its packets go
straight between the home's network and the port to the provider, with NAT. A new set of rules empties the table, so connections that are open are
looked at again.

## The code

<!-- crates start -->
| Crate | What it is |
|---|---|
| `bus` | The messages, and how they are sent |
| `core` | Starts the managers, carries the bus, holds the commits |
| `device` | The device manager: identity, uptime, memory |
| `dhcp` | The DHCP manager: a client for the WAN and a server for the LAN. They read the network, so they have no rights |
| `dot1os` | The executable, its settings, and the tests of the whole |
| `firewall` | The firewall manager: what may pass, NAT, and forwarding, which it turns on last |
| `flash` | Reads, writes and erases raw flash. The one crate with unsafe code, for the call that erases |
| `init` | The first program: mounts, the watchdog, and the proof of a good start |
| `lan` | The LAN manager: the port to the home, and its address |
| `management` | The ways in: USP with its own MQTT client, and SSH for finding faults |
| `net` | What `wan` and `lan` share: a port, its state, and the calls to the kernel that change it |
| `speed` | Measures a processor by the work dot1os does, to set the emulated routers by. Never in an image |
| `wan` | The WAN manager: the port to the provider, its address and its routes |
<!-- crates end -->

`image/` holds the rest of the system
([0015](decisions/0015-the-kernel-is-openwrts-source-in-our-own-shape.md),
[0016](decisions/0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)):

| Folder | What it holds |
|---|---|
| `chips` | One folder for each chip family, with the configuration of its kernel |
| `routers` | One file for each router: its chip, device tree, memory, room and speed |
| `kernel` | How a kernel is built, and what every one of them has |
| `tools` | SSH and a shell, for images made to find faults with |
| `emulator` | An emulated router that is as fast as a real one |

`pack.sh` puts it all in one file for one router.

The settings and the data model are in [the reference](reference.md).

**Not there yet, and wanted before a home:** Wi-Fi, encryption to the broker, undoing a change that cuts the gateway off,
signed upgrades, IPv6 through the gateway, and fuzzing beyond the random
input that the unit tests use.

## How a router starts

1. The kernel starts `init`, which is dot1os. It mounts what programs expect and starts the hardware
   watchdog's clock.
2. `init` starts the core, and the core starts the managers.
3. The WAN manager brings the port up. The DHCP manager, which has no rights, asks for an address and puts it
   on the bus. The WAN manager uses it. At the same time the LAN manager makes the home's network and gives the gateway its address there,
   and the DHCP server, which has no rights either, starts to answer there. The firewall manager closes the
   gateway, opens what the ports need, and turns on forwarding.
4. The management process for USP calls the controller, and asks for an answer.
5. When the firewall is in place, SSH answers and the controller has too, the start is good. What has to be true is a
   setting, `DOT1OS_PROOF`. dot1os then sets the bootloader's count of starts back to zero. If the proof takes longer
   than allowed, the router restarts with the count one higher.

A router with two systems then looks after itself: after too many starts that were not good, its bootloader
uses the other one.

Root can choose as well. `/init slot` says which system the bootloader starts next, and `/init slot 2` changes it.
It changes that one setting and its checksum, reads them back, and writes nothing if the settings are not as
expected.

### A new image

`/init slot write FILE` puts a new image in the slot that the running system did **not** come from, and has the
bootloader try it next. The slots take turns, so the last system that worked is always whole:

```mermaid
flowchart LR
    running[runs from slot 1, proven good] -->|writes slot 2| try[starts from slot 2]
    try -->|proven good| new[runs from slot 2, slot 1 is the way back]
    try -->|three starts without proof| running
```

Before anything is written it checks that

- the running system is proven good, because it becomes the way back,
- the image is whole, and each part has the right checksum,
- the image was made for this router, by the name that the kernel has for it.

While it writes, the next start is still from the running system. The bootloader is told of the new one only after it was
read back. A system that starts and does not prove itself is ended by its own clock, or by the hardware's if it hangs.

**What this does not cover.** It does not check who made the image, so it is for root on a router in a lab. The signed
upgrade that a controller can ask for is in milestone 4. A fault that shows only after a start was proven good does not
go back by itself. The bootloader's settings are one block of flash, and if the power goes in the moment that it is
rewritten, the bootloader has only the settings it was built with. A kernel that hangs before it has started the watchdog
needs the power cut by hand.

## Hardware interface

**Decided, and only partly built.** It is to be the only way to touch the machine, with three kinds of back end. Today
the `net`, `firewall` and `flash` crates speak to Linux directly, and there is no simulated or chipset back end. The
tests use an emulated router with a real kernel instead.

| Back end | What it does | Used in |
|---|---|---|
| Simulated | Pretend ports, radios and clients, and faults on demand | Tests |
| Linux | The kernel's own interfaces, and hostapd for Wi-Fi | Containers and routers |
| Chipset | What a vendor's parts need beyond that | Routers |

([0005](decisions/0005-linux-and-its-drivers-stay.md))

## Where a change is tested

| Stage | Covers | Runs |
|---|---|---|
| `make test` | Data model, commits, protocols, faults, on any machine | Every change |
| `make image-test` | Our kernel, start time, memory, flash, DHCP, NAT and the firewall, in emulated routers with computers on their ports | Every change that goes in an image |
| `make mips` | The unit tests on a processor that keeps numbers the other way round | Before the bench router is used |
| A real router | Drivers, speed, the bootloader and the way back | By hand, when one of them could have changed |

`scripts/home.py` is for long runs on a router. `use` runs on a computer in the home and does what people do: pings,
names, pages and speed tests. `watch` reads the gateway's load, memory and counters meanwhile. `report` lays the two
together and says, for each minute with a fault, whether it was before, in or beyond the gateway.

Two of the image tests start one file, as a router does. The others give the emulator the kernel and our files apart,
because putting one inside the other links the kernel again and writes hundreds of megabytes to disk each time.

An emulator has other drivers than a router. It cannot show a driver fault, so the last stage is
not optional. ([0004](decisions/0004-the-control-plane-runs-as-an-ordinary-process.md))

## Open questions

- Which router is the reference hardware for the restart time? The first router is in
  [the plan](plan.md).
- What does the configuration file look like, and how does each part map to TR-181?
- How does a chipset vendor ship a back end it cannot open?
