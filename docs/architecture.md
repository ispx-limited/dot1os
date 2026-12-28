# Architecture

How the parts fit together. Each choice has a [decision record](decisions/README.md)
with the reasons and what was turned down.

```
   USP      TR-069     command line     local API
     \         |            |             /
      +--------+------------+------------+
      |     configuration and commits    |
      |     TR-181 data model            |
      +----------------------------------+
      |  modules: WAN, LAN, Wi-Fi, ...   |
      +----------------------------------+
      |     hardware interface           |
      +----------+-----------+-----------+
      | simulated|   Linux   |  chipset  |
      +----------+-----------+-----------+
```

## Configuration and commits

Everything a gateway should do is in one configuration. Every change, whichever way it
arrives, becomes a commit: checked as a whole, applied as a whole, recorded, and
reversible. ([0003](decisions/0003-the-configuration-is-declarative-and-changes-are-commits.md),
[0007](decisions/0007-provider-and-subscriber-settings-are-separate-layers.md))

```
gateway# set wifi home ssid "Smith Family"
gateway# compare
- ssid "Home-4821"
+ ssid "Smith Family"
gateway# commit confirmed 2m
```

With `commit confirmed` the gateway goes back to the last configuration unless the
change is confirmed in time. The syntax above is a sketch.

## Who controls the gateway

The provider manages it, and the subscriber can have root on it. Layers settle which
setting wins. They are not a lock.
([0010](decisions/0010-the-subscriber-can-have-root.md),
[0011](decisions/0011-the-gateway-does-not-watch-the-subscriber.md))

## Modules

A module owns one feature. It is given the part of the configuration it owns, works out
what must change, and makes the change through the hardware interface. It does not start
other modules, wait for them or read their files. The core knows what each one needs and
starts the rest at the same time.
([0008](decisions/0008-one-core-process-with-modules-behind-an-sdk.md))

## Hardware interface

The only way to touch the machine. It has three kinds of back end:

| Back end | What it does | Used in |
|---|---|---|
| Simulated | Pretend ports, radios and clients, and faults on demand | Tests |
| Linux | The kernel's own interfaces, and hostapd for Wi-Fi | Containers and routers |
| Chipset | What a vendor's parts need beyond that | Routers |

([0005](decisions/0005-linux-and-its-drivers-stay.md))

## Where a change is tested

| Stage | Covers | Runs |
|---|---|---|
| Process | Data model, commits, protocols, start order, faults | Every change |
| Container | Real DHCP, DNS, firewall and routing | Every change |
| Virtual machine | Our kernel, app containers, firmware upgrade | Before a merge |
| Router | Wi-Fi, switch chips, start time, flash | Every night |

A container shares its host's kernel. It cannot show a driver fault, so the last stage is
not optional. ([0004](decisions/0004-the-control-plane-runs-as-an-ordinary-process.md))

## Open questions

- Which router is the reference hardware?
- How are the kernel and the C programs built once and reused safely? Nix and OpenWrt's
  image builder are the two candidates.
- What does the configuration file look like, and how does each part map to TR-181?
- How does a chipset vendor ship a back end it cannot open?
