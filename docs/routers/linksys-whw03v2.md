# Linksys WHW03 V2

32-bit ARM (`ipq40xx`), 512 MB RAM, two 1 Gbps ports, three Wi-Fi 5 radios (`ath10k`), and dual-slot UBI storage. Primary 0.x reference router and permanent footprint regression guard.

Back to [routers](../routers.md) and [goals](../goals.md#measured).

## What works

- Both ports, several networks on VLANs, NAT, firewall, and IPv6 for the gateway itself.
- Wi-Fi on all three radios (2.4 GHz, low 5 GHz, and high 5 GHz), channel choice, and client steering.
- Read-only SquashFS root verified per block with `dm-verity` (`sha256-neon`) and no writable overlay.
- Signed OpenWrt `backports-6.18.67` wireless modules enforced by `CONFIG_MODULE_SIG_FORCE=y`.
- `apps` UBI storage for OCI apps with persistent `ApplicationData` and daily flash write budget.
- Automatic rollback on failed upgrades and 90-second self-undo when a change cuts off the controller.

## Split image and UBI apps

Measured on 30 December 2026:

- Boot proven good in 10.50 to 12.16 s from kernel start, with 2.4 GHz and 5 GHz Wi-Fi up, USP over TLS connected, and SSH reachable.
- Upgrade write and reboot cycle completed in 33 to 35 s (9 to 10 s to write both slots).
- Memory in use: 48 to 50 MB used of 507 MB (448 to 451 MB available), with early initramfs freed before switching root.
- `apps` UBI on SLC NAND: 83 MiB, 0 bad blocks, max erase count 1 to 2, rated 100,000 cycles, default daily budget 1,127,890 KiB.
- A 184 KB ARMv7 OCI app installed over verified HTTPS used 1.18 to 1.30 MB of RAM, persisted `ApplicationData` in static `d-*` UBI volumes across restart (`corrupted=0`), stopped periodic saves with `daily flash write budget exceeded` at a 1 KiB budget, and left `ubi1` empty after `Uninstall(RetainData=false)`.

## Signed OpenWrt `backports-6.18.67` modules

Measured on Slot 1 on 30 December 2026 (Slot 2 kept intact as rollback, `system-2: corrupted=0`):

- Kernel FIT: 3,096,720 bytes (3.10 MB) of 6,291,456 (3.19 MB free).
- `system` SquashFS plus `dm-verity` (`sha256-neon`, with SSH, BusyBox, stripped signed modules, and two radios' firmware): 4,091,904 bytes (4.09 MB) of 33,554,432 (29.46 MB free).
- All six signed modules (`compat`, `cfg80211`, `ath`, `mac80211`, `ath10k_core`, `ath10k_pci`) loaded at 3.89 s after kernel start.
- Boot proven good in 14.50 s from kernel start, with 2.4 GHz (channel 1, 20 MHz) and 5 GHz (channel 40, 80 MHz) `Up`, four WPA3-Personal-Transition SSIDs `Up`, and 65.0 MB used of 507 MB (432 MB available).
- A tampered `ath10k_pci.ko` (one signature byte flipped while preserving the trailer) was rejected by `CONFIG_MODULE_SIG_FORCE=y` via `/init modload` (`module: PKCS#7 signature info has unexpected non-zero params`, `Bad message`, exit code 1).

## Third radio (`QCA9888` high 5 GHz)

Measured on Slot 2 on 30 December 2026 (Slot 1 kept intact as rollback, `system-1: corrupted=0`):

- Kernel FIT: 3,096,840 bytes (3.10 MB) of 6,291,456 (3.19 MB free).
- `system` SquashFS plus `dm-verity` (with SSH, BusyBox, stripped signed modules, and all three radios' firmware): 4,616,192 bytes (4.62 MB) of 33,554,432 (28.94 MB free). Flash write finished in 5 s.
- `ath10k_pci 0000:01:00.0` (`qca9888 hw2.0`, firmware `10.4-3.9.0.2-00157`, `board_file api 2 bmi_id 0:23`, `pre-cal-nvmem`) initialized at 4.30 to 6.81 s, followed by `a000000.wifi` (7.14 to 8.62 s) and `a800000.wifi` (8.76 to 10.23 s).
- `Device.WiFi.Radio.3.` reported `PossibleChannels=144,149,153,157,161,165`, `OperatingStandards=a,n,ac`, and `SupportedOperatingChannelBandwidths=20MHz,40MHz,80MHz` in `GB`.
- All three radios ran `Up` at once with 5 WPA3-Personal-Transition SSIDs: 73.0 MiB used before adding Radio 3's SSID, 85.0 MiB used after (420,800 KiB available of 507,836 KiB).

## Upgrades, rollback, and NAT

- Earlier single-image baseline (29 December 2026, before split images): five starts all under 10 s from kernel start (WAN up 6.2 to 6.6 s, managed over TLS 8.5 to 9.8 s, Wi-Fi on the air 8.3 to 9.2 s).
- Upgrade by a controller (29 December 2026): 35 s end-to-end (6 s to fetch, verify, and write). An image that never proved itself reverted automatically after 3 minutes and 52 seconds.
- Cut-off rollback (29 December 2026): managed again 92 s after disabling the management network (90 s undo timeout).
- Earlier local image push: 24 s to proven good (3 s write), 238 s to recover from a broken image.
- Wired NAT (`iperf3`, 1 Gbps links, 6 to 8 s): 480 Mbps 1-stream up, 527 Mbps 1-stream down, 923 Mbps 8-stream up, 922 Mbps 8-stream down with flowtable and VLAN-aware bridge.
- Wi-Fi (`iperf3`, 2x2 client at about -60 dBm, 5 GHz 80 MHz, 4 streams, 6 s, 28 December 2026): 377 Mbps down, 237 Mbps up. Client joins in 0.3 s and gets an address 0.1 s later.

## Missing or not tried

- IPv6 for the home (PD) and PPPoE.
