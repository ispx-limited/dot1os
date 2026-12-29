# Plan to 1.0.0

[The roadmap](roadmap.md) says what comes in each version. This page has what was done, and how.

Start here. This page says what we are building towards, where we are, and what is next. A pull
request that finishes a step updates it.

## Where we are

**Next: a DNS server, and PPPoE and IPv6 for a home on a real router**, which are what is left of [milestone 2](#steps-1). The steps of [milestone 3](#milestone-3-wi-fi) are built, and all of
them have run on a WHW03 V2. What is left of it is a phone that stays connected all day. How fast it is, is [measured](goals.md#measured).
Milestone 1 has one thing left, 20 restarts of the WHW03 V2 in a row. Nothing else waits for them.

Which socket is for the provider is in the rows of the model. Working it out is part of milestone 2: the one with a
default route that is not the gateway itself and that leads somewhere. An answer from a DHCP server alone proves nothing,
because there may be one in the home.

Done:

- Milestone 0. The control plane runs in a container and a USP controller can manage it.
- Milestone 1, step 1, on 28 December 2026. `make arm` builds a program of 0.75 MB. On a WHW03 V2 it ran
  from memory as an ordinary user, on the system the router already had. A controller knew it within half a
  second of the start and managed it as it does the container. All processes together used 1 MB. The USP
  manager was killed and was back in under a second. Nothing was written to flash.

- Milestone 1, step 2, on 28 December 2026. One file with Linux 6.12, dot1os as the first program, SSH and
  a shell. `make image-test` starts it in an emulated 32-bit ARM router on every change to it, manages it,
  logs in, and checks that a start which is not proven good ends itself. The emulated router is set to the speed
  of the real one, and started in 1.1 s then.

- The first start on a real router, on 28 December 2026: a Ubiquiti USG, for the bench only
  ([0019](decisions/0019-an-old-mips-router-is-on-the-bench.md)). dot1os was the whole system, loaded into memory
  over the network. It took an address, answered SSH, was managed by a controller, and brought its USP process
  back after it was killed. It was good 9.4 s after the kernel started, and used 17 MB. The first try found that
  a bootloader's words reach the first program as arguments. The emulated routers now do that too.

- The port to the home, on 28 December 2026. A laptop on the LAN port of the USG got an address from it and logged
  in over that port. The image was then built again from a clean clone, with the kernel, the tools and the program
  made anew, and written to the router's USB stick. The router started from the stick by itself, and the laptop got
  a new lease and logged in again. In an emulated router, a client on the port to the provider gets no answer from
  that DHCP server.

- Milestone 1, step 3, on 28 December 2026. On the WHW03 V2, an image that can never be good was written to the spare
  slot and the bootloader was told to use it. It started three times, for a minute each. In the third one we logged in,
  19 s after the kernel started, with 13 MB in use. A controller heard from it as well. The bootloader counted to three,
  then started the other slot and kept that as its choice. The old system was back 5 minutes and 48 seconds after
  the test began, with nobody touching the router. The count of starts in the flash is as `init` expects it: 1, 2, 3, and then 1 and 0 from
  the system that was good. The port that the device tree calls `wan` is the one to the provider.

- Milestone 1, step 4, on 28 December 2026. dot1os is the whole system on a WHW03 V2, a home router. The start was
  marked good less than 9.6 s after the kernel started, and the bootloader's count went back to zero. We logged in over
  both ports, a laptop on the LAN port got an address, and a controller read it and changed a setting. It used 14 MB.
  After a normal restart it was good again within 22 s of the command, the bootloader included. Then `/init slot 2` and
  a restart brought the old system back.

- Milestone 2, steps 1 to 3, on 28 December 2026. A computer behind the WHW03 V2 is online, through NAT and a firewall
  that lets nobody in to the home, and lost no ping in runs of a minute. A script used the internet from it and read the gateway's
  counters meanwhile. Open connections take the kernel's flowtable, and [the speed](goals.md#measured) was measured
  before and after.

- Milestone 3, steps 1 to 9, on 28 December 2026. In emulated routers, phones connect over Wi-Fi in every band. A WHW03 V2 has a main
  network and one for guests on a VLAN, which a controller added while it ran. It chooses its channels by the neighbours, tells a controller
  who is nearby, and moved a phone between its radios, both ways, while somebody carried it through a house.

- Milestone 2, step 4, on 28 December 2026. A controller turned off the network that the WHW03 V2 reaches it by. The router was cut off after
  3 s and back 92 s after the change, with only that change undone and nobody touching it. A harmless change stayed.

## What 1.0.0 means

**dot1os is the whole operating system.** The router starts our kernel, our kernel starts dot1os, and
nothing of another system is underneath. Running it as a program on somebody else's was a test of the
code, and is over.

An internet provider can put dot1os on one supported router, in a real home, and leave it there.

- The router carries the home's traffic, wired and over Wi-Fi.
- The provider manages and upgrades it from its own controller.
- A bad change or a bad upgrade undoes itself.
- The [targets](goals.md) are met, measured on that router.
- It has run for 30 days in more than one home without a visit or a power cut to fix it.

## Milestones

| | Milestone | Done when |
|---|---|---|
| 0 | Control plane in a container | Done |
| 1 | It runs on a real router | We can SSH in, a controller manages it, and it always finds its way back. **All but the 20 restarts** |
| 2 | It carries traffic | A laptop on the LAN port has working internet, and a bad WAN change undoes itself. **Done**, but for IPv6 and PPPoE on a real router |
| 3 | Wi-Fi | A phone stays connected all day, with settings from the provider and the subscriber. **All steps are built**. The day has not been tried, and the subscriber has no settings of their own yet |
| 4 | Safe to leave alone | Encrypted management, [one image for every unit](decisions/0020-one-image-for-every-unit-and-each-proves-who-it-is.md), signed upgrades, a way to report flaws. **Done already:** fuzzing, and a user for each manager but `ssh` and `proof` |
| 5 | Ready for a provider | Apps in containers, that say what they need and are installed over USP, and a second router model |
| | **1.0.0** | The list above is true |

A milestone starts when the one before it is done, except where [the steps](#steps-1) say otherwise.

## Milestone 1: it runs on a real router

The router is the Linksys WHW03 V2, a Velop. It is cheap, it is on hand, and OpenWrt supports it.

### It must not be bricked

The router helps. It has two slots, each with a kernel and a file system. The bootloader counts
starts, and after three that the system did not mark as good it uses the other slot. The bootloader,
the radio calibration and the device's identity are in areas that the device tree marks read-only, so
the kernel refuses to write to them.

These rules use that:

1. **One slot always holds a system that works.** An image goes in the slot that the running system did not come from,
   and only when the running one is proven good. For the first image, the system that works is the maker's.
2. **Nothing else is written** but the configuration, in the last 8 MB of `alt_rootfs`, and the bootloader's own setting
   for which slot to use. Not the bootloader, not the calibration, not the identity.
3. **dot1os runs from memory.** The image is a kernel with everything inside it. It writes no file
   system, so a crash cannot leave one damaged.
4. **A start is good only when it is proven.** dot1os marks it as good after the firewall is in place, SSH answers and
   the controller has been reached. If the mark cannot be written, the start is not good either. If that has not
   happened in five minutes, it restarts.
5. **A watchdog runs from the first second.** If the system hangs, the hardware restarts it. Three of
   these and the router is back on the other slot, with nobody touching it.
6. **The way back is tested before it is needed.** Step 3 fails on purpose.
7. **A person agrees before each write to the router**, and is there to cut the power.

What can still go wrong: a hang before the watchdog starts needs the power cut by hand, up to three
times. The bootloader went back by itself in step 3, once. If all of this fails, the last way in is the serial
port on the board, which needs a case opened and a cable soldered.

### Steps

| | Step | Done when | Touches the router |
|---|---|---|---|
| 1 | Build for 32-bit ARM, and run the control plane on the system the router has now, from memory | The controller manages it. **Done** | Runs a program. Writes nothing |
| 2 | An image: Linux, its drivers for this router, SSH and dot1os, of 6 MB or less | It starts in an emulator, SSH works, and the controller sees it, in a test that runs on every change. **Done** | No |
| 3 | Prove the way back | An image that never marks itself good is given up on, and the router returns to the other slot by itself. **Done** | Writes the spare slot |
| 4 | Start the real image on the router | We can SSH in and the controller manages it. **Done** | Writes the spare slot |
| 5 | Prove that it lasts | 20 restarts in a row, 5 of them by cutting the power, with no help | Restarts it |

### Proving the way back

The image for this is a real one with a proof that can never come true: `DOT1OS_PROOF=never.True` and
`DOT1OS_PROOF_SECONDS=60`. It can be logged in to while it runs, so the test also shows whether the kernel, the
port and SSH work.

1. Check which slot the router is running from. The image goes in the other one. Keep a copy of what is there.
2. Check the image: `pack.sh` says that it fits, and `mkimage -l` lists it as it does one that is known to start.
3. Write it to the other slot's kernel part with the tools of the system that is running. Read it back and
   compare.
4. Tell the bootloader to use that slot, and restart.
5. The router should start the image, end it after a minute, do that three times, and then be back on the slot
   that works. That is about five minutes.
6. If nothing has come back after ten, cut the power for ten seconds, up to three times, with a minute between.

Passed means that it came back with nobody touching it.

### Known about this router

- The device definition in OpenWrt allows a kernel of 6 MB. Our image is 5.75 MB with Wi-Fi and the firmware of two of its three radios. The
  bootloader's own settings say that it loads 13 MB, and dot1os does not use the rest of its slot. Whether a larger
  image starts has not been tried.
- The Ethernet chip must be reset by the kernel, or both ports can be dead after a restart. OpenWrt's
  fix is in its commit
  [25a9767](https://github.com/openwrt/openwrt/commit/25a9767749316d2b037d950b4675a0cc969cd558).
  Without it, a good image looks like a failed one.
- One port is WAN and one is LAN. Management uses the WAN port, with an address from DHCP. SSH answers on both.
- The first image is written from the system in the other slot. After that, dot1os writes it with
  `/init slot write`, in the slot that it does not run from.

### SSH

It is for finding faults. Keys only, no passwords, and it is off unless the image is built for
debugging or the provider turns it on
([0010](decisions/0010-root-is-not-locked-behind-a-vendor.md),
[0012](decisions/0012-security-is-built-in-by-rule.md)).

## Milestone 2: it carries traffic

### Steps

First what it takes for somebody to use it for a day, and then the rest.

| | Step | Done when |
|---|---|---|
| 1 | `firewall`: forwarding, NAT, and nothing let in. The DHCP server names the gateway as router, and the provider's DNS servers | In an emulated router, a computer at home reaches the internet, and one on the provider's side reaches nothing at home. **Done** |
| 2 | The same on the WHW03 V2 | A laptop uses the internet through it. **Done** |
| 3 | A computer that never stops asking | [A script](../scripts/home.py) on the laptop does what a home does: pings, names, pages and speed tests. Its times are laid beside the gateway's own counters, so that a fault can be placed on one side or the other. **Done** |
| 4 | A change that cuts the gateway off undoes itself | A bad WAN change is undone, in a test. **Done**, and on a WHW03 V2 |
| 5 | The DHCP client follows [the standards](standards.md) ([0029](decisions/0029-the-way-to-the-provider-is-ours-and-follows-the-rfcs.md)) | In a test, ISC Kea gives it an address, renews it, and loses it. **Done**. On a WHW03 V2 it got an address from another server, and a home is online through it. A renewal has not been watched there yet |
| 6 | PPPoE | In a test, a server of others lets it in, and a home uses the internet through it. **Done**, on a VLAN, with a provider that dies, refuses the login and allows one session. Not yet on a router |
| 7 | IPv6: DHCPv6 with a prefix for the home, over DHCP and PPPoE alike | In a test, each network at home has addresses out of the prefix, and drops them when it changes. **Done**, against three servers of others. A WHW03 V2 got an address and DNS servers from another router, which had no prefix to give, so the home has not been tried on one |
| 8 | DHCPv6 at home with addresses, for each network that wants it, and prefixes for other routers there (RFC 9818) | In a test, a computer gets an address, and a router a prefix that is reached. **Done**, in a lab with one dot1os behind another |
| 9 | A whole router in a container ([0030](decisions/0030-a-container-is-a-router-like-any-other.md)) | In containerlab, a home is online through it over DHCP and PPPoE. **Done** |
| 10 | A DNS server | In a test, and then on a router |

Wi-Fi, in milestone 3, came between steps 3 and 4.

**How long a test runs.** While we build, minutes: long enough to show that a change works and how fast it is. A run of
a day or more belongs before a release, such as 1.0.0 or 1.2.0, and holds up nothing else.

### How it works

- Towards a provider by DHCP or PPPoE, also on a VLAN. At home DHCP and a firewall, and later a DNS server. IPv4 and IPv6.
- The gateway never forwards before the firewall is in place.
- **A change that cuts the gateway off undoes itself**, as [the architecture](architecture.md#configuration-and-commits) says.
- Tested in an emulated router first, then on a real one.

## Milestone 3: Wi-Fi

What it rests on is in [0021](decisions/0021-a-radio-says-what-it-can-do.md),
[0022](decisions/0022-a-model-is-a-description-that-its-maker-owns.md) and
[0023](decisions/0023-every-part-of-a-network-is-a-row.md).

| | Step | Done when |
|---|---|---|
| 1 | The home's network is not in the code: its address, its range, its lease, and as many ports as there are | Emulated routers with different networks and numbers of ports pass. **Done** |
| 2 | Settings survive a restart of a router | A change is still there after the power was cut, in a test and on a router. **Done**, but for pulling the plug of the real one |
| | Managers are described by files, a maker's like ours ([0024](decisions/0024-whoever-writes-a-manager-describes-it-the-same-way.md)) | A program that is not ours adds fields, says no to a change, and is started again. **Done** |
| 3 | `network` takes the place of `wan` and `lan`: ports, VLANs, bridges and networks are rows ([0023](decisions/0023-every-part-of-a-network-is-a-row.md)) | In a test, a router with two connections to a provider and three home networks, some of them on VLANs, and a controller adds a fourth. **Done**, and on a WHW03 V2 with one provider and two networks |
| 4 | Each network has its ranges, and the firewall works between networks | In a test, a guest reaches the internet and not the main network. **Done**, and on a WHW03 V2 |
| 5 | A model is a folder that `pack.sh` is given, from anywhere, and it is checked | An image is made from a folder outside this repository, and a wrong one is refused. **Done** |
| 6 | Radios say what they can do, and Wi-Fi names are rows on them, with WPA3 | In a test, a client connects in each band that the kernel can pretend, 6 GHz included, and lands in the right network. **Done** |
| 7 | The same on a router | A phone and a laptop use the internet over Wi-Fi. **A computer does**, on a main network and one for guests. A phone has been on both networks |
| 8 | A scan of the neighbours, and a channel chosen by it ([0027](decisions/0027-wi-fi-is-for-homes.md)) | In a test, a radio avoids the channel of a neighbour. A controller reads who is nearby. **Done**, and on a WHW03 V2 |
| 9 | Devices move to the better radio ([0028](decisions/0028-a-device-is-made-to-use-the-better-radio.md)) | In a test, one that follows and one that does not both end up there. **Done**, and on a WHW03 V2 with a phone |

## Wanted, and in no milestone yet

**Mesh.** Many homes need more than one access point, so this will be built. It gets a decision of its own before any code
([0027](decisions/0027-wi-fi-is-for-homes.md)).

- **What it waits for:** at least two more routers to try it on. In an emulator nobody walks from one room to another.
- **What is there for it already:** the tables for several gateways, moving a device to a better radio, its log, and the scan.
- **What is missing:** how an extender joins and proves who it is, the link between the two over Wi-Fi, moving devices between them, 802.11k,
  and settings that reach all of them.
- **An extender needs less.** The gateway does the firewall, NAT and DHCP. There are two ways, and it is open which:

| | A smaller program | The same image, told that it is an extender |
|---|---|---|
| Runs only what it needs | Yes | Yes |
| Program | 1.20 MB, measured without the firewall, DHCP, SSH and USP | 1.74 MB |
| Image | Hardly smaller, because the kernel and hostapd are most of it | 5.7 MB |
| To build and test | Two of each | One |
| A gateway can become an extender | With another image | With a setting |

The later milestones get their steps when they are next.
