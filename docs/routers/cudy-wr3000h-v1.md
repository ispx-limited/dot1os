# Cudy WR3000H v1

64-bit ARM (`filogic`, MediaTek MT7981B), 256 MB RAM, ESMT SPI-NAND with MediaTek NMBM, four 1 Gbps MT7531 DSA LAN ports, Motorcomm YT8821 2.5G WAN PHY, and dual-band Wi-Fi 6 (`mt7915e`).

Back to [routers](../routers.md) and [goals](../goals.md#measured).

## Measured (30 December 2026)

- `make arm64` binary sizes: `dot1os` 5,970,736 bytes of 6,200,000; `dot1os-stage1` 381,200 bytes of 450,000.
- Split image sizes: gzip kernel FIT 5,059,248 bytes of 8,388,608; zstd SquashFS plus `dm-verity` system image (SSH, BusyBox, stripped signed `mt76`/`mt7915e` modules, and `mt7981` firmware) 4,542,464 bytes of 33,554,432.
- Boot timeline from kernel start: `dm-verity` SquashFS mounted read-only with hardware `sha256-ce` at 2.25 s; all six signed `mt7915e` modules loaded and both Wi-Fi 6 radios (`18000000.wifi` 2.4 GHz, `18000000.wifi-2` 5 GHz) registered by 3.31 s; MT7531 DSA bridge (`br1`), all four LAN ports, and 2.5G WAN PHY up by 5.74 s.
- Memory: 175,988 KiB free and 181,748 KiB available of 241,688 KiB total (24.8% used idle with all 12 managers, SSH, and both Wi-Fi 6 radios loaded), compared with 76% idle RAM load on stock firmware.
- Onboarding time (starting from zero `aarch64` support, no Filogic kernel branch, and no board model): 49 minutes 42 seconds to green build, tests, images, and labs; 1 hour 50 minutes total including retail-CPE unlock, read-only MTD backups, TFTP recovery verification, and live boot. Greenfield ODM and integrator builds skip the retail unlock and recovery steps.
- LEDs (`CONFIG_LEDS_GPIO=y` enabled in `image/chips/filogic/kernel.config`, verified live on 31 December 2026): `/init led` runs as UID `113` GID `113` with `CapEff: 0000000000000000` and owns all 12 `/sys/class/leds/*` entries (`113:113`), including `mt76-phy0`, `mt76-phy1`, and all 10 front-panel GPIO LEDs (all active low in `mt7981b-cudy-wr3000h-v1.dtsi`). Visual confirmation showed all 10 white indicators lit: `white:status` (`pio 5`, `default-on`), `white:wan-online` (`pio 11`, `wan`), `white:wan` (`pio 35`, `netdev:eth1`, read back `brightness=1` with carrier up), `white:lan-1` (`pio 8`, `netdev:lan1`, `brightness=1` with carrier up), `white:lan-2` (`pio 10`, `netdev:lan2`, `brightness=0`), `white:lan-3` (`pio 12`, `netdev:lan3`, `brightness=0`), `white:lan-4` (`pio 13`, `netdev:lan4`, `brightness=0`), `white:wlan-2ghz` (`pio 6`, `phy0tpt`), `white:wlan-5ghz` (`pio 7`, `phy1tpt`), and `white:wps` (`pio 9`, `none`). Build sizes with LEDs enabled: `dot1os` 6,008,752 bytes of 6,200,000; `dot1os-stage1` 382,736 bytes of 450,000; gzip kernel FIT 5,059,896 bytes of 8,388,608; zstd SquashFS plus `dm-verity` system image 4,567,040 bytes of 33,554,432.

## Wired NAT throughput (HW PPE)

Measured with `iperf3` on 1 Gbps WAN and LAN links (10 s unidirectional, 15 s bidirectional), `[HW_OFFLOAD]` confirmed on both PPE0 and PPE1:

| Test | Rate | Retransmits | Router CPU | Ethernet IRQs/s |
|---|---|---|---|---|
| 1-stream upload | 907 Mbps sender, 905 Mbps receiver | 1 | - | - |
| 1-stream download | 917 Mbps sender, 914 Mbps receiver | 2 | - | - |
| 8-stream upload | 949 Mbps sender, 940 Mbps receiver | 248 | 0.7% (99.3% idle) | 1.6 and 5.6 |
| 8-stream download | 949 Mbps sender, 938 Mbps receiver | 511 | 0.4% (99.6% idle) | 1.4 and 5.0 |
| 8-stream bidirectional | 931 Mbps up, 883 Mbps down (1.81 Gbps combined) | - | 0.9% (99.1% idle) | 1.6 and 5.2 |

Before expanding bridge and VLAN interfaces down to DSA leaf ports in the flowtable, only the upload direction bound in PPE hardware (9.9% CPU up, 37.4% CPU down, about 4,200 Ethernet IRQs/s). Post-test RAM was 180,168 KiB available of 241,688 KiB, with no crashes or reboots.

## Wi-Fi 6 smoke test (31 December 2026)

Tested in RAM (`WPA3-Personal-Transition`, `country_code=GB`, bridged on `br1`, `wed_enable=N` so Wi-Fi forwarding ran on CPU plus `nftables` flowtable while wired NAT uses HW PPE):

| Band | Config | Down / Up | Ping / Jitter | Notes |
|---|---|---|---|---|
| 2.4 GHz (`wifi1`) | Ch 1, 20 MHz, `802.11ax` | 95 / 85 Mbps | 14 ms / 1 ms | 0 drops (106.0 MB TX, 139.2 MB RX) |
| 5 GHz (`wifi2`) | Ch 36, 80 MHz, `802.11ax` | 533 / 110 Mbps | 13 ms / 1 ms | 0 drops (461.0 MB TX, 132.7 MB RX); 175.9 MB available RAM under load |

## Single-slot OTA and mesh Controller soak (31 December 2026 to 1 January 2027)

- Remote ML-DSA-65 signed single-slot UBI OTA upgrades over Herder succeeded across `0.3.0-mesh5`, `0.3.0-mesh6`, and `0.3.0-mesh7` (`FirmwareImage.2.` staging download and SHA-256 verification in `5 s`, atomic volume swap and reboot in `55 s`).
- Ran as the EasyMesh Controller for a Linksys WHW03 V2 Agent on `IEEE 802.11ac` wireless WDS backhaul (`585` Mbps PHY rate), including a 9.5-hour soak on `0.3.0-mesh6` with zero crashes, zero backhaul errors, and real phone 802.11k/11v steering.

## Missing or not tried

- Multi-client 2.5G WAN aggregate throughput.
- Multi-client Wi-Fi soak, WED Wi-Fi hardware offload (`wed_enable=Y`), IPv6 PD, and PPPoE.
