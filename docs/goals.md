# Goals

What a gateway should feel like, as numbers that can be checked.

## End goals

dot1os aims to be the tiny, memory-safe, AI-first open operating system for broadband gateways.
It starts with separate-ONT FTTx routers (Ethernet WAN behind an external ONT) and expands later
to integrated PON gateways.

- **Small and fast enough to keep on economical hardware**, with Linux, Wi-Fi and USP.
  On routers with two slots, an update leaves the last working system available for rollback.
- **Built for AI operations outside the gateway** ([ai.md](ai.md),
  [0040](decisions/0040-the-gateway-is-built-for-ai-operators.md)): typed causal state, preflight
  dry-run validation, scoped USP roles, and instant containerlab digital twins instead of shell
  scraping.
- **Interoperable with the open broadband ecosystem**: built on [Linux](https://kernel.org/) and [OpenWrt](https://openwrt.org/)'s kernel patches, [`mac80211` backports](https://github.com/openwrt/backports), and [`mt76`](https://github.com/openwrt/mt76) wireless drivers in [`dot1os-linux`](https://github.com/ispx-limited/dot1os-linux)
  ([0015](decisions/0015-the-kernel-is-openwrts-source-in-our-own-shape.md), [0044](decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)), speaking Broadband
  Forum TR-181 and USP ([0006](decisions/0006-tr-181-is-the-data-model.md),
  [0018](decisions/0018-usp-is-the-only-way-to-manage-a-gateway.md)), and running unmodified OCI
  `cpecontainers` apps ([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)) so
  operators can run dot1os alongside existing OpenWrt, prplOS, and RDK-B fleets.

## Targets

Most of these are not checked by a machine yet. [Measured](#measured) says what has been.

| Goal | Target | How it will be checked |
|---|---|---|
| Tools and source to build and test the control plane | under 3 GB on disk, Rust included | CI, on a clean machine |
| Change one manager and see its tests pass | under 10 seconds | CI |
| Start the control plane in a container, to visible in a controller | under 2 seconds | CI |
| Memory used by the control plane | under 32 MB | CI, and on a router |
| Restart of a router, to working internet and Wi-Fi | under 20 seconds on reference hardware | On a router, nightly |
| Restart of one manager after a crash | under 100 ms, with traffic still flowing | CI, and on a router |
| Install a release that does not change the kernel | under 10 seconds, with no reboot | CI, and on a router |
| A change that cuts the gateway off | undone without a visit | CI, in every run |
| Preflight dry-run validation of a proposed commit | under 2 seconds | CI |
| Spin up a containerlab digital twin from a gateway snapshot | under 5 seconds | CI |
| NAT throughput on 2.5G FTTx reference hardware | line rate (2.5 Gbps) with hardware flow offload | On a router, nightly |
| Root-cause diagnostic query over USP | structured typed answer, no SSH or syslog scraping | CI |

## Measured

All on 28 December 2026, and the start, memory, size and image tests again on 30 December.

**At a router's speed.** Whole images in an emulated router that is set to the speed of a real one
([0016](decisions/0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)). `make image-test` measures
these, and fails when one goes over its limit.

| | Like a WHW03 V2, 716 MHz | `small`, half that speed and 64 MB | Limits |
|---|---|---|---|
| From the start of the kernel to managed and open to SSH | 2.84 s | 5.04 s | 3.0 s and 5.2 s |
| Memory in use, kernel included | 15 MB | 14 MB | 16 MB and 14 MB |

The +0.56 s (WHW03 V2 speed) and +1.21 s (`small`) increase over the module-free kernel comes from synchronous SHA-256 signature verification (RSA-4096) and loading of 1.1 MB of signed OpenWrt `backports-6.18.67` wireless modules at boot on one emulated core ([0044](decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)).

Free pages that the kernel keeps at hand for each processor do not count as in use. `free` counts them, 1.3 to 1.7 MB of them.

The first took 1.68 to 1.77 s in five runs, and the second 3.27 to 3.35 s. It was 2.03 and 3.92 s until the part of Linux that unpacks our system was built to be fast, and the rest of Linux still is
built to be small. On a router with one core everything waits for that. A new manager costs time as well. Each costs up to 0.1 s of it, and TLS 0.1 s: 0.06 to get ready and
0.04 to agree with the broker. Until then these times were rounded up by as much as 0.1 s, because `init` looked only that often. hostapd is in these
images, and no radio. With three pretend radios that are given names, all are on the air 1 to 1.5 s after the start is good. One of them
looks for a quiet channel first. The bootloader, and the unpacking of the kernel, are not in the time.

**Size.** The whole system, with SSH and a shell, is 4.6 MB for the emulated router. Its kernel has what apps are fenced in with
([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)), read-only SquashFS with `dm-verity`
([0043](decisions/0043-the-kernel-and-the-system-live-in-separate-slots.md)), and signed-only kernel modules from
[`dot1os-linux`](https://github.com/ispx-limited/dot1os-linux)
([0044](decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)). hostapd with its cryptography and TLS are in the program, which is 4.82 MB before it is packed. In a container there is no hostapd, and it is all there is: 6.5 MB, most of it OpenSSL.

**A container.** Measured on a developer's machine on 29 December 2026 inside a privileged Linux container with `cgroup2`: a fenced container running a static C test probe (13 isolation checks, `tmpfs` rootfs, minimal `/proc` and `/dev`, seccomp allowlist) reached a cgroup `memory.peak` of 1,605,632 bytes (1.53 MiB), with 28,672 bytes left right after exit. That number includes the static glibc probe binary in `tmpfs`; a small static musl app like `cpecontainers/app-sample-portal` (under 0.5 MB) is expected to use less, and router-speed memory has not been measured yet.

**The start of a real router.** Reference WHW03 V2 with its cables in, from the start of the kernel, on 29 December
2026. Five starts with this version, all under 10 seconds. Of the one before there were five, two of which were watched in every step:

| | Before | Now |
|---|---|---|
| The cable to the provider is up | 7.3 to 7.5 s | 6.2 to 6.6 s |
| Managed, over TLS | 10.8 to 13.7 s | 8.5 to 9.8 s |
| Wi-Fi on the air in 2.4 and 5 GHz | 12.7 to 13.9 s | 8.3 to 9.2 s |

The bootloader is not in it, which takes about as long again and is not ours. The network that it was on let nothing through until two or three seconds after the cable was up. The
emulated router above has no cable that needs time and no radio whose firmware has to start, so it is much faster, and says only whether our own part got slower.

**Through a gateway, with NAT.** Reference WHW03 V2 with a computer on its LAN port and another on its WAN side, both at 1 Gbps,
measured with `iperf3` for 6 to 8 seconds each. The last column is how it is now:

| | Every packet through the rules | With the flowtable | And a bridge that knows VLANs |
|---|---|---|---|
| One connection, up | 422 Mbps | 577 Mbps | 480 Mbps |
| One connection, down | 513 Mbps | 642 Mbps | 527 Mbps |
| Eight connections, up | 850 Mbps | 915 Mbps | 923 Mbps |
| Eight connections, down | 938 Mbps | 938 Mbps | 922 Mbps |

About 940 is all that a port of 1 Gbps can carry. One connection uses one processor core, and that core is full, so what
the bridge costs shows there. In the first two columns the interrupts of the network chip were spread over the cores by
hand. The last one is as the router starts.

**Per-router measurements.** Detailed image sizes, boot timelines, Wi-Fi runs, upgrade timings, and wired NAT benchmarks for each board live on [the routers page](routers.md):

- [Linksys WHW03 V2](routers/linksys-whw03v2.md) (`ipq40xx`, split image, UBI apps, 3 radios, signed `backports-6.18.67`).
- [Cudy WR3000H v1](routers/cudy-wr3000h-v1.md) (`filogic`, 5.74 s boot, 1.81 Gbps bidirectional HW PPE NAT at under 1% CPU, 49m42s onboarding).
- [Zyxel DX3301-T0](routers/zyxel-dx3301-t0.md) (`econet`, 30 s boot with bootloader, 16.7% idle RAM, 330 / 380 Mbps software NAT with RPS, PPE pending).
- [Ubiquiti UniFi Security Gateway](routers/ubiquiti-usg.md) (`octeon`, bench only).

**For a developer**, on a 24-core x86-64 machine:

| | Measured | How |
|---|---|---|
| Fresh clone, to every test passed | 22 s | `make test`, with Rust and its packages already downloaded |
| Change the largest manager and run its tests | 0.3 s | `cargo test -p dot1os-wifi` |
| The same for the ways in, whose tests take longest | 0.9 s | `cargo test -p dot1os-management` |
| Warm `make image-parts` across all 4 chips | 1.51 s | Shared content-hashed `dot1os-cache-kernel` and `dot1os-cache-tools` tags (44.83 s before) |
| Rebuild `make router` after a doc edit | 2.93 s | Minimal Rust build context in `Dockerfile` |
| Run all 5 containerlab suites | 59.8 s | `make labs`, run in parallel via `scripts/labs.sh` |
| Start whole images in 36 tests, with computers on their ports and phones on their radios | 218 s | `make image-test`, with the kernels and the program already built |
| Tools and source, with Rust and a full build | 3.1 GB, a little over the target | `du`, without the three kernels, which are containers of up to 3 GB each |

## Restart time

A subscriber's first fix is to turn the router off and on. Every second of that is an
outage they are watching.

Twenty seconds is hard. The bootloader and the kernel use much of it before any of our
code runs, and on some routers we cannot change the bootloader. So the target is for
reference hardware, still to be chosen, and each supported router will list its own
measured time.

Radar rules also set a floor. On the 5 GHz channels shared with radar an access point
must listen for at least a minute before it transmits. A gateway will start on a channel
without that rule and move later if it should.

## Order of work

In [the plan](plan.md).

## Not goals

- Every router. A few, well supported, come first.
- A web interface for the subscriber. The interfaces to build one come first.
- Every feature on the first day.
