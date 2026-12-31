# Zyxel DX3301-T0

32-bit big-endian MIPS (`econet`, EcoNet EN751627 dual-core MIPS 1004Kc, 4 hardware threads), 256 MB RAM, Winbond SPI-NAND, four MT7530 DSA LAN ports plus WAN, and dual-band Wi-Fi 6 (`mt7915e`).

Back to [routers](../routers.md) and [goals](../goals.md#measured).

## Measured (30 December 2026)

- `make mips32` binary sizes (`mips-unknown-linux-gnu` with static CRT): `dot1os` 8,175,876 bytes; `dot1os-stage1` 1,058,568 bytes.
- Split `tclinux.trx` image (`dx3301-diag-v3.trx`, with `CONFIG_MIPS_FP_SUPPORT=y` for the no-FPU MIPS 1004Kc core): 9,793,536 bytes total; header plus LZMA kernel 3,206,223 bytes of 4,194,304; zstd SquashFS plus `dm-verity` system image (SSH, BusyBox, `/bin/diag-capture`, stripped signed `mt76`/`mt7915e` modules, and `mt7915` firmware) 5,599,232 bytes of 35,651,584.
- Live boot on slot 0 (`mtd4` `tclinux`, stock firmware untouched in slot 1 `mtd7` `tclinux_slave`): 30 s from reboot to SSH open (including stock `zloader`); `dm-verity` SquashFS mounted read-only; factory MAC read over `nvmem-cells` fixed-layout; all five MT7530 DSA ports up (`lan1` to `lan4` bridged on `br1`, `wan` at 1 Gbps full duplex); both PCIe links trained and all six signed `mt7915e` modules plus both 2.4 GHz and 5 GHz radios registered with factory EEPROM.
- Memory: 201,380 KiB free and 208,652 KiB available of 250,568 KiB total (16.7% used idle with all 12 managers, SSH, and both Wi-Fi 6 radios loaded), down from 23% after shrinking `eth0` from 256 soft queues per direction to 1.
- Driver tuning verified on `econet_eth` (`dot1os-linux` `chip/econet-6.12` at `econet-6.12.122-3`): single TX/RX queue (`fq_codel`), `NETDEV_TX_BUSY` backpressure instead of dropping on `-EBUSY`, 512-descriptor ring 0 with 1024-entry done list, fixed swapped `rxring_size` and `rxring_low` ring 0/ring 1 masks (`rxring_size=00200200`), zero `unexpected fport` messages, and `0` RX packets on unplugged `lan2` to `lan4`.
- Stability: `dx3301-diag-v3` ran continuously past 11.6 minutes uptime (and `v2` with the same `DOT1OS_PROOF` watchdog fix passed 315 s) with zero reboots and zero kernel warnings.
- LEDs (`dot1os-linux` `econet-6.12.122-4` and `econet-6.12.122-5`, verified live on 31 December 2026): `/init led` runs as UID `113` GID `113` with `CapEff: 0000000000000000` and owns all `/sys/class/leds/*` `brightness` and `trigger` entries (`113:113`). On `econet-6.12.122-5` (clean non-`diag` image `dx3301.trx`), `green:lan` dynamic `netdev` sysfs attributes (`device_name`, `link`, `tx`, `rx`) inherit `113:113` ownership automatically at trigger activation and drive `device_name=br1`, `brightness=1` on boot with zero manual steps. All 13 front-panel GPIO LEDs from stock `/userfs/led.conf` are mapped left to right: LED 1 `green:power` (`gpio0 8`) and `red:power` (`gpio0 6`), LED 2 `green:dsl` (`gpio0 5`) and `green:dsl-2` (`gpio1 7`), LED 3 `green:internet` (`gpio0 4`) and `red:internet` (`gpio0 3`), LED 4 `green:lan` (`gpio1 6`, verified with `netdev:br1`), LED 5 `green:wlan-2ghz` (`gpio0 21`) and `amber:wlan-2ghz` (`gpio0 23`), LED 6 `green:wlan-5ghz` (`gpio0 20`) and `amber:wlan-5ghz` (`gpio0 22`), and LED 7 `green:voice` (`gpio0 9`) and `amber:voice` (`gpio0 10`). `mt76-phy0` and `mt76-phy1` showed no visible indicator.

## Wired NAT throughput (software + RPS, PPE pending)

Measured with `iperf3` on 1 Gbps WAN and LAN links (10 s single-stream, 12 s 8-stream, 15 s bidirectional). PPE hardware offload is not implemented in `econet_eth` yet, so all forwarding runs in software on the CPU.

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

- PPE hardware flow offload in `econet_eth` (needed to reach 1 Gbps NAT line rate).
- Multi-client Wi-Fi soak, wireless hardware offload (WED), IPv6 PD, and PPPoE.
- IRQ steering between Ethernet and Wi-Fi. Automatic RPS on dynamically created Wi-Fi interfaces is now handled in `init` (pending live re-test).
- In-place dual-slot upgrades (currently switched manually via `reservearea` / Multiboot).
- Rear RJ45 port LED control (switch PHY driven).
