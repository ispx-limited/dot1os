# SamKnows SK-WB8 (SK-WB8+)

32-bit little-endian MIPS (`mt7621`, MediaTek MT7621A dual-core MIPS 1004Kc, 4 hardware threads, 880 MHz), 128 MB DDR2 RAM, 16 MB Winbond W25Q128BV SPI-NOR, four MT7530 DSA LAN ports plus WAN, and dual PCIe `mt76x2e` radios (`0x14c3:0x7612` 5 GHz and `0x14c3:0x7662` 2.4 GHz).

Back to [routers](../routers.md) and [goals](../goals.md#measured).

## Measured (31 December 2026)

- `make mips32el` binary sizes (`mipsel-unknown-linux-gnu` with static CRT, including embedded `libwpasupplicant.a`): `dot1os` 9,494,036 bytes; `dot1os-stage1` 1,058,568 bytes. Earlier before embedded `libwpasupplicant.a`: `dot1os` 8,634,884 bytes.
- RAM-booted `diag` uImage (`skwb8-irq-verify2.uimage`, `CONFIG_MIPS_FP_SUPPORT=y`, `dot1os-linux` `mt7621-6.12.122-3`, `vmlinuz.bin` plus appended DTB wrapped in an uncompressed legacy U-Boot uImage): 7,086,216 bytes (6.76 MiB) of 14,548,992 bytes (13.875 MiB stock firmware partition). Earlier `skwb8-irq-verify.uimage`: 7,087,032 bytes; `skwb8-rps-verify.uimage` (before IRQ steering): 7,082,216 bytes (6.75 MiB); `skwb8-wifi1-fix-v23.uimage` (before embedded `libwpasupplicant.a` and dynamic RPS): 6,821,428 bytes (6.51 MiB). Earlier `v1.9` build with the PCIe reset fix (`skwb8-wifi1-fix.uimage`): 6,821,588 bytes. Initial `diag` builds (`skwb8-herder-macfix.uimage` before the PCIe reset fix): 6,806,944 bytes; `skwb8-herder.uimage` (`v2.3`): 6,806,720 bytes; `skwb8-herder-v19.uimage` (`v1.9` before the WAN MAC fix): 6,806,992 bytes.
- Boot path: loaded into SDRAM at `0x82000000` via Ralink U-Boot 4.3.0.0 CLI (`tftpboot` and `bootm`, zero `saveenv` and zero flash writes). Stock flash layout (`u-boot` 192 KB, `u-boot-env` 64 KB, `factory` 64 KB, `firmware` 13.875 MB, `recovery` 1.81 MB) remains untouched.
- Hardware verified from `/init parts`, `/bin/diag-capture`, and live serial checks:
  - `eth0`: `mtk_soc_eth` DSA conduit (`dsa=yes`), `1Gbps/Full`.
  - `lan1` to `lan4`: `mdio-bus:1f-p0` to `mdio-bus:1f-p3`, bridged on `br1` at `192.168.1.1/24` (`lan4` linked at `1Gbps/Full` to the bench host, Dropbear SSH answering).
  - `eth1`: WAN (`1e100000.ethernet`), reuses the factory `0xe000` MAC (`gmac1` in `dot1os-linux` `mt7621-6.12.122-1` because `0xe006` is unprogrammed on SK-WB8 units), pulled DHCPv4 and IPv6 on WAN, and reached NTP (`time.cloudflare.com`).
  - `phy0` (`0000:01:00.0`, `0x14c3:0x7612`, 5 GHz): loaded signed `mt76x2e` modules under `CONFIG_MODULE_SIG_FORCE=y` with upstream `mt7662_firmware_e3_v2.3.bin` (`Build Time: 201607111443____`), preserved factory EEPROM MAC, `BAR 0` resets to `0x00000000`, `hostapd` running, `wifi2` `UP,LOWER_UP` on `br1`, `tx_hang_reset` = `0`.
  - `phy1` (`0000:02:00.0`, `0x14c3:0x7662`, 2.4 GHz): hardware-reset via `gpio 8` (`uart3` pinmux switched to `gpio` in `dot1os-linux` `mt7621-6.12.122-2`), `BAR 0` resets to `0x00000000` and enables `0000 to 0002`, loaded signed `mt76x2e` modules with upstream `mt7662_firmware_e3_v2.3.bin`, preserved factory EEPROM MAC, `hostapd` running, `wifi1` `UP,LOWER_UP` on `br1`, `tx_hang_reset` = `0`, zero MCU timeouts past 72 seconds uptime across a warm reboot (IRQ 25: 1,872; IRQ 26: 3,945; MCU TX/RX rings advancing cleanly with `0x730=0x80000001`).
  - LEDs discovered: `green:usb`, `green:wps`, `mt76-phy0`, `mt76-phy1`.
- Memory (RAM-booted initramfs with `dot1os` including embedded `libwpasupplicant.a` and IRQ steering, Dropbear, BusyBox, and both 2.4 GHz and 5 GHz `hostapd` active): `MemTotal: 120596 kB`, `MemAvailable: 70996 kB` (69.3 MiB free, 41.1% used). Earlier before IRQ steering: `MemAvailable: 71112 kB` (41.0% used); before embedded `libwpasupplicant.a`: `MemAvailable: 72480 kB` (39.9% used); with 5 GHz `hostapd` only: `MemAvailable: 72852 kB` (39.6% used).
- Core-aware IRQ steering, dynamic RPS, and flash partition layout verified live on `skwb8-irq-verify2.uimage`:
  - `/proc/irq/*/smp_affinity` and `/proc/interrupts` (5 s delta): IRQ 19 (`1e100000.ethernet`) `aff=1 eff=1` firing on CPU 0 (`478` to `500`), IRQ 25 (`mt76x2e` `phy0`) `aff=4 eff=4` firing on CPU 2 (`1195` to `1345`), IRQ 26 (`mt76x2e` `phy1`) `aff=2 eff=2` firing on CPU 1 (`1924` to `2116`). IRQ 18 (`ttyS0`) and IRQ 20 (`mt7530`) stay untouched at `aff=f`.
  - `/sys/class/net/*/queues/rx-0/rps_cpus`: `eth0`, `eth1`, and `lan1` to `lan4` set to `e` (excluding CPU 0), `wifi2` (`phy0`, IRQ 25 on CPU 2) set to `b` (excluding CPU 2), `wifi1` (`phy1`, IRQ 26 on CPU 1) set to `d` (excluding CPU 1), and virtual interfaces `br1` and `lo` stay `0`. Both `wifi1` and `wifi2` came up `UP,LOWER_UP` on `br1` with zero MCU timeouts in `dmesg` and `tx_hang_reset` = `0` on both `phy0` and `phy1`.
  - `/proc/mtd`: `mtd0` `u-boot` (`00030000`), `mtd1` `u-boot-env` (`00010000`), `mtd2` `factory` (`00010000`), `mtd3` `firmware` (`00de0000`, 13.875 MiB), split into `mtd4` `kernel` (`00196b25`), `mtd5` `rootfs` (`00c494db`), `mtd6` `rootfs_data` (`00120000`), and `mtd7` `recovery` (`001d0000`, 1.81 MiB, `read-only`).
- Wired NAT throughput (`iperf3`, 10 s runs over `lan4` 1 Gbps/Full to a bench client using policy routing and a lab server on the WAN side):
  - 1-stream upload: 921.0 Mbps received (923.1 Mbps sent).
  - 1-stream download: 935.7 Mbps received (938.8 Mbps sent).
  - 8-stream upload: 938.6 Mbps received (942.1 Mbps sent), 3.1% router CPU busy (96.9% idle), IRQ 19 (`1e100000.ethernet`) delta 547, conntrack sampled 7 `[HW_OFFLOAD]` flows.
  - 8-stream download: 936.3 Mbps received (943.9 Mbps sent), 3.1% router CPU busy (96.9% idle), IRQ 19 delta 396, conntrack sampled 8 `[HW_OFFLOAD]` flows.
  - 8-stream bidirectional: 913.2 Mbps up and 551.0 Mbps down received (1,464.3 Mbps combined), 3.0% router CPU busy (97.0% idle), IRQ 19 delta 686, conntrack sampled 14 `[HW_OFFLOAD]` flows.
  - Hardware PPE bind evidence during a 25 s 8-stream bidirectional run (`skwb8-wifi1-fix-v23.uimage`, prior to dynamic RPS in `init`): 32 `BND IPv4 5T` entries in `/sys/kernel/debug/ppe0/bind` covering both upload and download directions. All hardware IRQs (IRQ 19 Ethernet, IRQ 25 and 26 `mt76x2e`) fired on CPU 0; `eth0`, `eth1`, and `lan1` to `lan4` had `rps_cpus=e`, while `wifi1` and `wifi2` had `rps_cpus=0`.
  - Post-load Wi-Fi health: zero `MCU` or timeout errors in `dmesg`, `tx_hang_reset` = `0` on both `phy0` and `phy1`, `wifi1` `rx_dropped=0` / `tx_dropped=2`, `wifi2` `rx_dropped=0` / `tx_dropped=0`.
- Control-plane responsiveness (`scripts/check-control-plane.sh`, 5 samples each, ICMP limit 50 ms, DNS limit 250 ms, SSH limit 3,000 ms via jump host):
  - Idle: ICMP median 1.3 ms (max 1.6 ms), DNS (`cloudflare.com`) median 1.7 ms (max 16.2 ms), SSH median 599.4 ms (max 610.6 ms), 0 failures.
  - Under saturated 8-stream bidirectional load: ICMP median 1.9 ms (max 2.1 ms), DNS median 2.0 ms (max 2.4 ms), SSH median 658.0 ms (max 670.4 ms), 0 failures.
- Wi-Fi 5 GHz smoke test (`skwb8-irq-verify2.uimage`, mobile client on `wifi2`, channel 40, 80 MHz `802.11ac`, `WPA3-Personal-Transition`, `country_code=GB`, bridged on `br1`, NAT over `eth1` WAN, automatic IRQ steering and aligned RPS active):
  - Throughput (Speedtest): 349.88 Mbps download, 107.77 Mbps upload; ping 13 ms idle, 47 ms download, 44 ms upload, 1 ms jitter.
  - Link and router counters: negotiated PHY rate 866.7 Mbps downlink and 585.1 Mbps uplink at -50 dBm; `wifi2` transferred 1,032.6 MB TX and 295.3 MB RX with 0 new `rx_dropped` and 0 new `tx_dropped`; `tx_hang_reset` = `0` on both `phy0` and `phy1`; zero `MCU` or timeout errors in `dmesg`; `MemAvailable: 68928 kB`.
  - IRQ distribution during the test: IRQ 19 (`1e100000.ethernet`) +147,122 on CPU 0 (`eth1` `rps_cpus=e`), IRQ 25 (`mt76x2e` 5 GHz `wifi2`) +167,522 on CPU 2 (`wifi2` `rps_cpus=b`), IRQ 26 (`mt76x2e` 2.4 GHz `wifi1`) +8,818 on CPU 1 (`wifi1` `rps_cpus=d`).
- USP controller check-in: verified live against a local Herder dev instance (`MQTT.Client.1` over TCP/IP port 1883). Herder logged active `GET_RESP` and `ADD_RESP` traffic for the board.

## Open findings and remaining work

- **Persistent flash layout and OTA**: stock's `1.81 MiB` `recovery` partition (`0xe30000..0x1000000`) is preserved as `read-only` in `dot1os-linux` `mt7621-6.12.122-3`, bounding `firmware` to `0x50000..0xe30000` (`13.875 MiB`, matching `most_bytes = 14548992` in `router.toml`). This validation unit stays RAM-boot only with no flash writes; if persistent flashing is enabled later, carve `0x50000..0xe30000` into a `13.375 MiB` `firmware` partition and a `512 KB` (8 eraseblock) `state` partition.
- **2.4 GHz Wi-Fi throughput and multi-client soak**: 5 GHz client throughput is measured above; 2.4 GHz (`wifi1`) client throughput and multi-client soak are not measured yet.
- **Harmless boot log line**: kernel prints `Problem parsing in-kernel X.509 certificate list` once at boot before `cfg80211` loads regulatory database certificates cleanly.
