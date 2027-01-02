# Zyxel DX3301-T0

32-bit big-endian MIPS (`econet`, EcoNet EN751627 dual-core MIPS 1004Kc, 4 hardware threads), 256 MB RAM, Winbond SPI-NAND, four MT7530 DSA LAN ports plus WAN, and dual-band Wi-Fi 6 (`mt7915e`).

Back to [routers](../routers.md) and [goals](../goals.md#measured).

## Measured (1 January 2027)

- `make mips32` binary sizes (`mips-unknown-linux-gnu` with static CRT): `dot1os` 10,216,880 bytes; `dot1os-stage1` 1,058,568 bytes (up from 8,175,876 bytes on 30 December 2026 after EasyMesh and steering additions).
- Clean non-SSH split `tclinux.trx` baseline: 9,453,706 bytes total of 39,845,888; header plus LZMA kernel 3,207,696 bytes of 4,194,304; zstd SquashFS plus `dm-verity` system image 5,259,264 bytes of 35,651,584.
- Live dual-slot image (`0.2.5`, with SSH, BusyBox, `DOT1OS_LOCAL_USP=yes`, and `DOT1OS_PROOF`): 10,641,555 bytes total; header plus LZMA kernel 3,207,188 bytes of 4,194,304; system image 6,447,104 bytes of 35,651,584.
- Dual-slot upgrades verified live with `/init slot write` and `reboot -f` in both directions: slot 1 (`0.2.3`) to slot 2 (`tclinux_alt`, `0.2.4`, 32.0 s reboot-to-SSH, 12.24 s kernel-to-proven), then slot 2 (`0.2.4`) to slot 1 (`tclinux`, `0.2.5`, 29.5 s reboot-to-SSH, 12.25 s kernel-to-proven). Both boots reconnected to the lab USP controller and reported their updated `SoftwareVersion`. BusyBox `reboot` without `-f` does not trigger a reset under `dot1os-init`; use `reboot -f`.
- Memory (`0.2.5` idle with SSH, `DOT1OS_LOCAL_USP=yes`, both Wi-Fi 6 radios up, and controller connected): 192,936 KiB free and 203,920 KiB available of 250,564 KiB total (18.6% used).
- `dot1oscli` over `/run/dot1os/local.sock`: `Device.DeviceInfo.SoftwareVersion = 0.2.5`; both radios, SSIDs, and APs reported `Up`/`Enabled`.
- Automatic IRQ steering and dynamic RPS (`0.2.5`, verified live with zero manual tuning): on this board `mt7915e` MSI IRQ 28 (`MTK-PCI-MSI-0000:01:00.0`) rejects `smp_affinity` writes with `EPERM` (`effective_affinity=0`, `effective_affinity_list` empty, `smp_affinity=f`, `smp_affinity_list=0-3`). `init` records IRQ 28 as pinned on CPU 0 (core 0) and automatically steers movable Ethernet IRQs away: `econet_eth-0.0` (IRQ 23) to CPU 2 (`aff=4`, `eff=4`, core 1) and `econet_eth-1.0` (IRQ 24) to CPU 1 (`aff=2`, `eff=2`, core 0). After boot and an AP toggle, all 442 `econet_eth-0.0` interrupts landed on CPU 2 while all 2,155 `mt7915e` interrupts landed on CPU 0. Automatic `rps_cpus`: `eth0=9`, `lan1` to `lan4` and `wan=e`, `wifi1` and `wifi2=e`, `br1` and `lo=0`. Toggling `Device.WiFi.AccessPoint.2.Enable` recreated `wifi2` (`ifindex` 9 to 11) and `init` automatically reapplied `rps_cpus=e`.
- Stability and logs (`0.2.5`): zero kernel warnings, oops, errors, or `unexpected fport` messages in `dmesg`.
- LEDs (verified live on 31 December 2026 and re-checked on `0.2.5`): `/init led` runs as UID `113` GID `113` and owns all `green:lan` dynamic `netdev` sysfs attributes (`device_name`, `link`, `tx`, `rx`, `trigger`, `brightness`), driving `trigger=[netdev]`, `device_name=br1`, `brightness=1` automatically on boot. All 13 front-panel GPIO LEDs from stock `/userfs/led.conf` are mapped left to right: LED 1 `green:power` (`gpio0 8`) and `red:power` (`gpio0 6`), LED 2 `green:dsl` (`gpio0 5`) and `green:dsl-2` (`gpio1 7`), LED 3 `green:internet` (`gpio0 4`) and `red:internet` (`gpio0 3`), LED 4 `green:lan` (`gpio1 6`, verified with `netdev:br1`), LED 5 `green:wlan-2ghz` (`gpio0 21`) and `amber:wlan-2ghz` (`gpio0 23`), LED 6 `green:wlan-5ghz` (`gpio0 20`) and `amber:wlan-5ghz` (`gpio0 22`), and LED 7 `green:voice` (`gpio0 9`, trigger `voice`) and `amber:voice` (`gpio0 10`, trigger `voice-fault`). `mt76-phy0` and `mt76-phy1` showed no visible indicator.

## FXS / SLIC hardware feasibility

The DX3301-T0 carries physical FXS analog phone port(s) alongside the EcoNet EN751627 SoC. On stock firmware, PCM/TDM and SLIC control rely on proprietary vendor SDK kernel modules and userspace telephony glue rather than an upstream Linux subsystem. Neither mainline Linux 6.12 nor OpenWrt currently provides an open EN751627 PCM/SLIC driver. Accordingly, `image/chips/econet/chip.conf` sets `VOICE=yes` so the TR-104 `voice` manager and SIP signaling client are included and drive the `green:voice` and `amber:voice` LEDs, while `VoiceBackend` uses `NullBackend` and `Device.Services.VoiceService.{i}.POTS.FXS.` reports zero entries until an open SLIC/DSP driver or vendor-supplied `voice` manager is available (see [decision 0049](../decisions/0049-voice-signaling-and-media-boundary.md)).

## Earlier bring-up baseline (30 December 2026)

- Split `tclinux.trx` diagnostic image (`dx3301-diag-v3.trx`, with `CONFIG_MIPS_FP_SUPPORT=y` for the no-FPU MIPS 1004Kc core): 9,793,536 bytes total; header plus LZMA kernel 3,206,223 bytes of 4,194,304; system image 5,599,232 bytes of 35,651,584.
- Initial live boot: 30 s reboot-to-SSH (including stock `zloader`); `dm-verity` SquashFS mounted read-only; factory MAC read over `nvmem-cells` fixed-layout; all five MT7530 DSA ports up (`lan1` to `lan4` bridged on `br1`, `wan` at 1 Gbps full duplex); both PCIe links trained and all six signed `mt7915e` modules plus both 2.4 GHz and 5 GHz radios registered with factory EEPROM.
- Memory: 201,380 KiB free and 208,652 KiB available of 250,568 KiB total (16.7% used idle with all 12 managers, SSH, and both Wi-Fi 6 radios loaded), down from 23% after shrinking `eth0` from 256 soft queues per direction to 1.
- Driver tuning verified on `econet_eth` (`dot1os-linux` `chip/econet-6.12` at `econet-6.12.122-3`): single TX/RX queue (`fq_codel`), `NETDEV_TX_BUSY` backpressure instead of dropping on `-EBUSY`, 512-descriptor ring 0 with 1024-entry done list, fixed swapped `rxring_size` and `rxring_low` ring 0/ring 1 masks (`rxring_size=00200200`), zero `unexpected fport` messages, and `0` RX packets on unplugged `lan2` to `lan4`.
- Stability: `dx3301-diag-v3` ran continuously past 11.6 minutes uptime (and `v2` with the same `DOT1OS_PROOF` watchdog fix passed 315 s) with zero reboots and zero kernel warnings.

## Wired NAT throughput (EN751627 PPE hardware flow offload, 2 January 2027)

Enabled by default on EN751627 in `dot1os-linux` `chip/econet-6.12` (`econet-6.12.122-8`, commit `83babd82d`). The driver programs 16,384 word-swapped 64-byte FOE entries for IPv4 HNAPT flows between GDM Ethernet/DSA ports, flushes bound entries immediately on `FLOW_BLOCK_UNBIND` when `nftables` reloads, reports 15-bit timestamp-based `FLOW_CLS_STATS` for aging, and stops PPE via `devm_add_action_or_reset` on `-EPROBE_DEFER`. IPv6 5-tuple entries exceed the 64-byte hardware slot and remain in software.

Live image (`0.4.0-ppe2`, signed dual-slot OTA verified in both directions between slot 1 and slot 2 in 53 s): 10,944,991 bytes total of 39,845,888; header plus LZMA kernel 3,223,125 bytes of 4,194,304 (971,179 bytes headroom); zstd SquashFS plus `dm-verity` system image 6,746,112 bytes of 35,651,584. Zero kernel warnings, oops, errors, or `unexpected fport` lines in `dmesg`.

Measured with `iperf3` on 1 Gbps WAN and LAN links:

| Test | Throughput | Router CPU | `ppe_flows` |
|---|---|---|---|
| 1-stream upload (10 s, `0.4.0-ppe1`) | 919.3 Mbps | 7.53% | `flows_bound=4`, `stats_hits=6` |
| 1-stream download (10 s, `0.4.0-ppe1`) | 933.4 Mbps | 7.50% | `flows_bound=4`, `stats_hits=25` |
| 8-stream upload (8 s, `0.4.0-ppe2`) | 937.3 Mbps | 8.21% | `flows_bound=18`, `flows_collisions=0` |
| 8-stream download (8 s, `0.4.0-ppe2`) | 924.5 Mbps | 8.36% | `flows_bound=18`, `flows_collisions=0`, 10/10 USP probes ok |
| 4+4-stream bidirectional (8 s, `0.4.0-ppe2`) | 922.3 TX / 806.9 RX (1,729.1 Mbps total) | 8.73% | `flows_bound=18`, `flows_collisions=0` |
| 35 s sustained 1-stream upload (`0.4.0-ppe1`) | 874 Mbps avg (899 to 919 Mbps steady past 30 s) | - | `stats_hits=238`, `idle=0s` at t=32 s |

Coexistence checks verified live over USP:

- `Device.QoS.Shaper.` (`50 Mbps` on WAN): `flows_bound=0`, shaped at `47.1 Mbps`; deleting the shaper restored `flows_bound=4` and `936.4 Mbps`.
- `Device.QoS.Classification.` (`HardwareOffloadEnabled=false` on TCP port 5201, `0.4.0-ppe1`): `flows_bound=0`, `164.7 Mbps` in software; deleting the classification restored `flows_bound=4` and `926.8 Mbps`.
- `Device.NAT.PortMapping.` reload during active `iperf3` upload (`0.4.0-ppe2`): `FLOW_BLOCK_UNBIND` flushed bound entries immediately (`flows_removed` increased 54 to 58 on add, 58 to 60 on delete) while the active flow re-bound cleanly with zero collisions at `919.5 Mbps`.

Read-only inspection is exposed at `/sys/devices/platform/1fb50000.ethernet/ppe_flows` and `ppe_regs` (and debugfs when `CONFIG_DEBUG_FS=y`).

## Earlier software + RPS baseline (30 December 2026)

Measured with `iperf3` on 1 Gbps WAN and LAN links before PPE offload was enabled (10 s single-stream, 12 s 8-stream, 15 s bidirectional).

| Test | Without RPS (`rps=0`) | With RPS (`rps=e`) |
|---|---|---|
| 1-stream upload (10 s) | 228 Mbps, 18 retr | - |
| 1-stream download (10 s) | 287 Mbps, 36 retr | - |
| 8-stream upload | 178 Mbps, 581 retr (12 s) | 330 Mbps, 237 retr (10 s) |
| 8-stream download | 213 Mbps, 355 retr (12 s) | 380 Mbps, 483 retr (10 s) |
| 8-stream bidirectional (15 s) | 153 Mbps RX-C (589 retr), 34.2 Mbps TX-C (1,204 retr) | - |

During the 8-stream `rps=0` tests:

- Router CPU busy: 31.6% to 32.8% (single core pegged, other VPEs mostly idle).
- `econet_eth-0.0` IRQs/s: 5,862 to 7,106 (down from 16,466 to 17,371 before TX-done coalescing).
- ICMP loss: 0% across all tests (average 20.1 to 24.5 ms under load; idle 0.707 ms).
- SSH probes under load: 5/5 ok (median 798 to 922 ms, max 1,167 ms).
- `eth0` `tx_dropped`: 0 across 2,122,670 TX packets.
- Post-test RAM: 208,008 KiB available of 250,568 KiB.

## Wi-Fi 6 smoke test (31 December 2026)

Tested in RAM (`WPA3-Personal-Transition`, `country_code=GB`, bridged on `br1`, software NAT with no PPE or WED offload yet):

| Band | Config | Down / Up | Ping / Jitter | Notes |
|---|---|---|---|---|
| 2.4 GHz (`wifi1`) | Ch 1, 20 MHz, `802.11ax` | 87.5 / 83.1 Mbps | - | 0 drops (143.3 MB TX, 140.6 MB RX) |
| 5 GHz (`wifi2`) | Ch 161, 80 MHz, `802.11ax` | 253 / 110 Mbps | 128 ms / 424 ms | 0 drops; Ethernet and Wi-Fi IRQs all on CPU 0, `wifi2` `rps_cpus=0` |
| 5 GHz (`wifi2`) | Ch 36, 80 MHz, `802.11ax` | 236 / 110 Mbps | 13 ms / 1 ms | 0 drops (1.20 GB TX, 389 MB RX); `rps_cpus=e` on `wifi1`/`wifi2`, `econet_eth-0.0` IRQ 23 on CPU 2 |

After setting `rps_cpus=e` on `wifi1` and `wifi2` and moving `econet_eth-0.0` (IRQ 23) to CPU 2 (`smp_affinity=4`), `econet_eth-0.0` processed 146,590 IRQs on CPU 2 while `mt7915e` (IRQ 28) processed 42,666 IRQs on CPU 0.

## Missing or not tried

- IPv6 hardware flow offload (EN751627 FOE slots are 64 bytes; IPv6 flows stay in software flowtable).
- Multi-client Wi-Fi soak, wireless hardware offload (WED), IPv6 PD, and PPPoE.
- Rear RJ45 port LED control (switch PHY driven).
