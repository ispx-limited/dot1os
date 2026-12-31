# SamKnows SK-WB8 (SK-WB8+)

32-bit little-endian MIPS (`mt7621`, MediaTek MT7621A dual-core MIPS 1004Kc, 4 hardware threads, 880 MHz), 128 MB DDR2 RAM, 16 MB Winbond W25Q128BV SPI-NOR, four MT7530 DSA LAN ports plus WAN, and dual PCIe `mt76x2e` radios (`0x14c3:0x7612` 5 GHz and `0x14c3:0x7662` 2.4 GHz).

Back to [routers](../routers.md) and [goals](../goals.md#measured).

## Measured (31 December 2026)

- `make mips32el` binary sizes (`mipsel-unknown-linux-gnu` with static CRT): `dot1os` 8,634,884 bytes; `dot1os-stage1` 1,058,568 bytes.
- RAM-booted `diag` uImage (`skwb8-herder-macfix.uimage`, `CONFIG_MIPS_FP_SUPPORT=y`, `vmlinuz.bin` plus appended DTB wrapped in an uncompressed legacy U-Boot uImage at load/entry `0x80c91000`): 6,806,944 bytes (6.49 MiB) of 14,548,992 bytes (13.875 MiB stock firmware partition). Initial `v2.3` build (`skwb8-herder.uimage`): 6,806,720 bytes; `v1.9` build before the WAN MAC fix (`skwb8-herder-v19.uimage`): 6,806,992 bytes.
- Boot path: loaded into SDRAM at `0x82000000` via Ralink U-Boot 4.3.0.0 CLI (`tftpboot` and `bootm`, zero `saveenv` and zero flash writes). Stock flash layout (`u-boot` 192 KB, `u-boot-env` 64 KB, `factory` 64 KB, `firmware` 13.875 MB, `recovery` 1.81 MB) remains untouched.
- Hardware verified from `/init parts` and `/bin/diag-capture`:
  - `eth0`: `mtk_soc_eth` DSA conduit (`dsa=yes`), `1Gbps/Full`.
  - `lan1` to `lan4`: `mdio-bus:1f-p0` to `mdio-bus:1f-p3`, bridged on `br1` at `192.168.1.1/24` (`lan4` linked at `1Gbps/Full` to the bench host, Dropbear SSH answering).
  - `eth1`: WAN (`1e100000.ethernet`), reuses the factory `0xe000` MAC (`gmac1` in `dot1os-linux` `mt7621-6.12.122-1` because `0xe006` is unprogrammed on SK-WB8 units), pulled DHCPv4 and IPv6 on WAN, and reached NTP (`time.cloudflare.com`).
  - `phy0` (`0000:01:00.0`, `0x14c3:0x7612`, 5 GHz): loaded signed `mt76x2e` modules under `CONFIG_MODULE_SIG_FORCE=y`, preserved factory EEPROM MAC, scanned 21 neighbours, picked channel 153, and brought `wifi2` `UP,LOWER_UP` on `br1`.
  - `phy1` (`0000:02:00.0`, `0x14c3:0x7662`, 2.4 GHz): loaded firmware and preserved factory EEPROM MAC, but hit repeated `MCU message 02` (`CMD_LOAD_CR`) timeouts when bringing up `wifi1` (see below).
  - LEDs discovered: `green:usb`, `green:wps`, `mt76-phy0`, `mt76-phy1`.
- Memory (RAM-booted initramfs with `dot1os`, Dropbear, BusyBox, and 5 GHz `hostapd` active): `MemTotal: 120596 kB`, `MemAvailable: 72852 kB` (71.1 MiB free, 39.6% used).
- USP controller check-in: verified live against a local Herder dev instance (`MQTT.Client.1` over TCP/IP port 1883). Herder logged active `GET_RESP` and `ADD_RESP` traffic for the board.

## Open findings and remaining work

- **2.4 GHz radio (`0000:02:00.0`, `0x14c3:0x7662`) `CMD_LOAD_CR` timeout**: both `mt7662_firmware_e3_v2.3.bin` (`81,984 bytes`) and `mt7662_firmware_e3_v1.9.bin` (`81,908 bytes`, matching stock LEDE `4.4.79`) loaded cleanly and then timed out on `MCU message 02` (`CMD_LOAD_CR`) when `wifi1` initialized. This rules out firmware version mismatch alone; next step is inspecting `mt76x2e` `pcie1` IRQ/DMA and `CMD_LOAD_CR` handling on `0x7662`.
- **Persistent flash layout and OTA**: not written to flash yet. Stock flash keeps a `1.81 MB` `recovery` partition at `0xe30000`; decide whether to preserve it before defining `[flash]`.
- **Throughput and control-plane load tests**: not measured yet.
- **Harmless boot log line**: kernel prints `Problem parsing in-kernel X.509 certificate list` once at boot before `cfg80211` loads regulatory database certificates cleanly.
