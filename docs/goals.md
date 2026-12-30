# Goals

What a gateway should feel like, as numbers that can be checked.

## End goals

dot1os aims to be the tiny, memory-safe, AI-first open operating system for broadband gateways.
It starts with separate-ONT FTTx routers (Ethernet WAN behind an external ONT) and expands later
to integrated PON gateways.

- **Small and fast enough to keep on economical hardware**, with Linux, Wi-Fi, and USP in one
  immutable RAM image that updates safely in place with A/B rollback.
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
([0044](decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)). For a real WHW03 V2, the split kernel FIT
(with `dot1os-stage1`, 358 KB, and no early `/lib/firmware`) is 3.10 MB (3,098,600 bytes) of the 6.29 MB kernel slot
(3.19 MB free), and the zstd SquashFS plus `dm-verity` system image (with stripped signed OpenWrt `backports-6.18.67`
and `ath10k` modules, 1.4 MB, plus the firmware of all three radios) is 4.28 MB (4,276,224 bytes) of 33.55 MB (29.28 MB free).
hostapd with its cryptography and TLS are in the program, which is 4.82 MB before it is packed. In a container there is
no hostapd, and it is all there is: 6.5 MB, most of it OpenSSL.

**Split image and UBI apps on a real router.** Measured on a Linksys WHW03 V2 on 30 December 2026:

- Read-only SquashFS root verified per block with `dm-verity` (`sha256-neon`) and no writable overlay.
- Boot proven good in 10.50 to 12.16 s from kernel start, with both 2.4 GHz and 5 GHz Wi-Fi radios up, USP over TLS connected, and SSH reachable.
- Upgrade write and reboot cycle completed in 33 to 35 s (9 to 10 s to write both slots).
- Memory in use: 48 to 50 MB used of 507 MB (448 to 451 MB available), with early initramfs freed before switching root.
- `apps` UBI on SLC NAND (83 MiB, 0 bad blocks, max erase count 1 to 2, rated 100,000 cycles, default daily budget 1,127,890 KiB). A 184 KB ARMv7 OCI app installed over verified HTTPS used 1.18 to 1.30 MB of RAM, persisted `ApplicationData` in static `d-*` UBI volumes across restart (`corrupted=0`), stopped periodic saves with `daily flash write budget exceeded` when the budget was lowered to 1 KiB, and left `ubi1` empty after `Uninstall(RetainData=false)`.

**`dot1os-linux` and signed OpenWrt `backports-6.18.67` modules on a real router.** Measured on Slot 1 of a Linksys WHW03 V2 on 30 December 2026 (Slot 2 kept intact as rollback, `system-2: corrupted=0`):

- Kernel FIT: 3,096,720 bytes (3.10 MB) of 6,291,456 (3.19 MB free); `system` SquashFS plus `dm-verity` (`sha256-neon`, with SSH, BusyBox, stripped signed modules, and two radios' firmware): 4,091,904 bytes (4.09 MB) of 33,554,432 (29.46 MB free).
- Read-only SquashFS root verified per block with no writable overlay.
- All six signed modules (`compat`, `cfg80211`, `ath`, `mac80211`, `ath10k_core`, `ath10k_pci`) loaded from `backports-6.18.67` at 3.89 s after kernel start.
- Boot proven good in 14.50 s from kernel start (firewall enabled, SSH listening, USP over TLS connected), with both 2.4 GHz (channel 1, 20 MHz) and 5 GHz (channel 40, 80 MHz) radios `Up`, four WPA3-Personal-Transition SSIDs `Up`, and WAN/home/guest interfaces `Up`.
- Memory in use: 66,588 KiB (65.0 MB) used of 507,836 KiB (432 MB available).
- Tampered `ath10k_pci.ko` (one signature byte flipped while preserving the trailer) rejected by `CONFIG_MODULE_SIG_FORCE=y` via `/init modload` (`module: PKCS#7 signature info has unexpected non-zero params`, `Bad message`, exit code 1).

**Third radio (`QCA9888` high 5 GHz) on a real router.** Measured on Slot 2 of a Linksys WHW03 V2 on 30 December 2026 (Slot 1 kept intact as rollback, `system-1: corrupted=0`):

- Kernel FIT (with SSH and BusyBox in SquashFS): 3,096,840 bytes (3.10 MB) of 6,291,456 (3.19 MB free); `system` SquashFS plus `dm-verity` (`sha256-neon`, with SSH, BusyBox, stripped signed modules, and all three radios' firmware): 4,616,192 bytes (4.62 MB) of 33,554,432 (28.94 MB free).
- Read-only SquashFS root verified per block with no writable overlay. Flash write finished in 5 s.
- `ath10k_pci 0000:01:00.0` (`qca9888 hw2.0`, firmware `10.4-3.9.0.2-00157`, `board_file api 2 bmi_id 0:23`, `pre-cal-nvmem`) initialized at 4.30 to 6.81 s from kernel start, followed by `a000000.wifi` (7.14 to 8.62 s) and `a800000.wifi` (8.76 to 10.23 s).
- `Device.WiFi.Radio.3.` (`phy0`, `cpe-0000:01:00.0`) reported `PossibleChannels=144,149,153,157,161,165`, `OperatingStandards=a,n,ac`, and `SupportedOperatingChannelBandwidths=20MHz,40MHz,80MHz` in `GB`.
- Adding a WPA3-Personal-Transition SSID on Radio 3 brought all three radios `Up` at the same time in 1 s: Radio 1 (2.4 GHz, channel 11, 20 MHz), Radio 2 (low 5 GHz, channel 40, 80 MHz), and Radio 3 (high 5 GHz, channel 149, 80 MHz), with 5 SSIDs `Up` over Herder USP TLS.
- Memory: 433,084 KiB available of 507,836 KiB before adding the SSID on Radio 3 (73.0 MiB used), and 420,800 KiB available with all three radios and 5 SSIDs `Up` (85.0 MiB used).

**64-bit ARM (`aarch64`) and MediaTek Filogic on a real router.** Measured on a Cudy WR3000H v1 on 30 December 2026:

- `make arm64` binary sizes: `dot1os` 5,970,736 bytes of 6,200,000; `dot1os-stage1` 381,200 bytes of 450,000.
- Split image sizes: gzip kernel FIT 5,059,248 bytes of 8,388,608; zstd SquashFS plus `dm-verity` system image (with SSH, BusyBox, stripped signed `mt76`/`mt7915e` modules, and `mt7981` firmware) 4,542,464 bytes of 33,554,432.
- Boot timeline from kernel start: `dm-verity` SquashFS mounted read-only with hardware `sha256-ce` at 2.25 s; all six signed `mt7915e` modules loaded and both Wi-Fi 6 radios (`18000000.wifi` 2.4 GHz, `18000000.wifi-2` 5 GHz) registered by 3.31 s; MT7531 DSA bridge (`br1`, `192.168.1.1/24`), all four LAN ports, and Motorcomm YT8821 2.5G WAN PHY up by 5.74 s. The DHCPv4 server leased an address to the test laptop and Dropbear SSH answered cleanly.
- Memory: 175,988 KiB free and 181,748 KiB available of 241,688 KiB total (24.8% used idle with all 12 managers, SSH, and both Wi-Fi 6 radios loaded), compared with 76% RAM load idle on stock firmware.
- Onboarding time (30 December 2026, starting from zero `aarch64` support, no Filogic kernel branch, and no Cudy model): 49 minutes 42 seconds to complete `aarch64` build support, `dot1os-linux` `chip/filogic-6.12`, `nftables` hardware flow offload with software fallback, `cudy-wr3000h-v1`, and green build, tests, images, and labs; 1 hour 50 minutes total including brownfield retail-CPE vendor unlock, read-only MTD backups, TFTP recovery verification, and live hardware boot. Greenfield ODM or integrator builds skip the retail unlock and recovery steps.
- NAT and firewall throughput with bidirectional hardware flow offload (1 Gbps WAN and LAN links, 10 s per unidirectional run, 15 s bidirectional, `iperf3`, `[HW_OFFLOAD]` confirmed on both PPE0 and PPE1 in the diagnostic run):
  - 1-stream upload: 907 Mbps sender, 905 Mbps receiver (1 retransmit).
  - 1-stream download: 917 Mbps sender, 914 Mbps receiver (2 retransmits).
  - 8-stream upload: 949 Mbps sender, 940 Mbps receiver (248 retransmits), 0.7% router CPU (99.3% idle), 1.6 and 5.6 Ethernet IRQs/s.
  - 8-stream download: 949 Mbps sender, 938 Mbps receiver (511 retransmits), 0.4% router CPU (99.6% idle), 1.4 and 5.0 Ethernet IRQs/s.
  - 8-stream bidirectional: 931 Mbps upload and 883 Mbps download receiver (1.81 Gbps combined), 0.9% router CPU (99.1% idle), 1.6 and 5.2 Ethernet IRQs/s.
  - Before expanding bridge and VLAN interfaces to leaf ports in the flowtable, only the upload direction bound in PPE hardware (9.9% CPU on upload, 37.4% CPU on download, around 4,200 Ethernet IRQs/s). Expanding bridges and VLANs down to leaf ports (stopping at DSA user ports) moved both directions into hardware offload.
  - Post-test RAM: 180,168 KiB available of 241,688 KiB, with no crashes or reboots.
- Not yet measured on this board: multi-client 2.5G WAN aggregate throughput (this test linked WAN and LAN at 1 Gbps with one wired client), Wi-Fi client throughput, PPPoE, and IPv6 PD.

**32-bit big-endian MIPS (`mips32`) and EcoNet EN751627 on a real router.** Measured on a Zyxel DX3301-T0 on 30 December 2026:

- `make mips32` binary sizes (`mips-unknown-linux-gnu` with static CRT): `dot1os` 8,175,876 bytes; `dot1os-stage1` 1,058,568 bytes.
- Split `tclinux.trx` image sizes (with `CONFIG_MIPS_FP_SUPPORT=y` for the no-FPU MIPS 1004Kc core): 9,797,632 bytes total, with 256-byte header plus LZMA kernel 3,206,265 bytes of 4,194,304 and zstd SquashFS plus `dm-verity` system image 5,603,328 bytes of 35,651,584 (SSH, BusyBox, `/bin/diag-capture`, stripped signed `mt76`/`mt7915e` modules, and `mt7915` firmware).
- Live boot on slot 0 (`mtd4` `tclinux`, with stock Zyxel kept untouched in slot 1 `mtd7` `tclinux_slave`): reboot command to SSH open in 30 s (including stock `zloader`); `dm-verity` SquashFS mounted read-only; factory MAC read over `nvmem-cells` fixed-layout; all five DSA ports (`lan1` to `lan4` bridged on `br1` at `192.168.1.1/24`, `wan`) registered with `lan1` linked at 1 Gbps full duplex; both PCIe links trained and all six signed `mt7915e` Wi-Fi 6 modules plus both 2.4 GHz and 5 GHz radios (`0000:01:00.0`, `0000:01:00.0-2`) registered with factory EEPROM.
- Memory: 185,588 KiB free and 193,052 KiB available of 250,568 KiB total (about 23% used idle with all 12 managers, SSH, and both Wi-Fi 6 radios loaded).
- Idle control-plane latency on `192.168.1.1`: `ping` 5/5 received (min 0.493 ms, avg 0.707 ms, max 1.476 ms, 0% loss); `scripts/check-control-plane.sh` SSH 5/5 ok (median 569.4 ms, max 629.5 ms, limit 3000.0 ms).
- Not yet measured on this board: wired WAN NAT throughput, Wi-Fi client throughput, PPPoE, IPv6 PD, and in-place dual-slot upgrades.

**A container.** Measured on a developer's machine on 29 December 2026 inside a privileged Linux container with `cgroup2`: a fenced container running a static C test probe (13 isolation checks, `tmpfs` rootfs, minimal `/proc` and `/dev`, seccomp allowlist) reached a cgroup `memory.peak` of 1,605,632 bytes (1.53 MiB), with 28,672 bytes left right after exit. That number includes the static glibc probe binary in `tmpfs`; a small static musl app like `cpecontainers/app-sample-portal` (under 0.5 MB) is expected to use less, and router-speed memory has not been measured yet.

**The start of a real router.** A WHW03 V2 with its cables in, in a lab with a DHCP server and a controller of its own network, from the start of the kernel, on 29 December
2026. Five starts with this version, all under 10 seconds. Of the one before there were five, two of which were watched in every step:

| | Before | Now |
|---|---|---|
| The cable to the provider is up | 7.3 to 7.5 s | 6.2 to 6.6 s |
| Managed, over TLS | 10.8 to 13.7 s | 8.5 to 9.8 s |
| Wi-Fi on the air in 2.4 and 5 GHz | 12.7 to 13.9 s | 8.3 to 9.2 s |

The bootloader is not in it, which takes about as long again and is not ours. The network that it was on let nothing through until two or three seconds after the cable was up. The
emulated router above has no cable that needs time and no radio whose firmware has to start, so it is much faster, and says only whether our own part got slower.

**On real routers.** On a Ubiquiti USG, two old 500 MHz MIPS cores, as the whole system: 8.6 s from the start of the
kernel to managed, most of it waiting for the network port, and 18 MB in use. On a WHW03 V2, as the
whole system: under 9.6 s and 14 MB. A restart took under 22 s from the command to managed, with the bootloader in
it. That was before NAT, the firewall and Wi-Fi, so it does not show that the target for a restart is met.

**A new image on a router.** On a WHW03 V2, from sending it over the network to a start that is proven good: 24 s,
in several tries. 3 s of that is the sending and writing. With an image that could never be good, the last good one was
back 238 s after the restart, after three tries of a minute each, with nobody touching the router.

**An upgrade by a controller.** On a WHW03 V2, from the command to a gateway that is managed again with the new system: 35 s, of which 6 s are to fetch the image over the local network, check it and
write it. A system that never proved itself was tried three times for a minute each, and the gateway was back on the old one by itself after 3 minutes and 52 seconds, and said so. Both on 29 December 2026.

**A change that cuts the gateway off.** On a WHW03 V2, a controller turned off the network that it was reached by. It was cut off
after 3 s, and managed again 92 s after the change. 90 s of that is the time that the controller has to answer, which is a setting.

**Through a gateway, with NAT.** A WHW03 V2 with a computer on its LAN port and another on its WAN side, both at 1 Gbps,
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

**Over Wi-Fi.** The same router, and one computer with two antennas that hears it at about -60 dBm, on 28 December
2026. `iperf3`, four connections, 6 seconds:

| | Down | Up |
|---|---|---|
| 5 GHz, 80 MHz wide | 377 Mbps | 237 Mbps |

It joins in 0.3 s and has an address 0.1 s later. Both radios are on the air about 14 s after the kernel starts. Where a
neighbour uses the same channel in 2.4 GHz and the signal is weak, up to one join in four took more than one try.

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
