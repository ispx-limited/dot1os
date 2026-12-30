# Cudy WR3000H v1

64-bit ARM (`filogic`, MediaTek MT7981B), 256 MB RAM, ESMT SPI-NAND with MediaTek NMBM, four 1 Gbps MT7531 DSA LAN ports, Motorcomm YT8821 2.5G WAN PHY, and dual-band Wi-Fi 6 (`mt7915e`).

Back to [routers](../routers.md) and [goals](../goals.md#measured).

## Measured (30 December 2026)

- `make arm64` binary sizes: `dot1os` 5,970,736 bytes of 6,200,000; `dot1os-stage1` 381,200 bytes of 450,000.
- Split image sizes: gzip kernel FIT 5,059,248 bytes of 8,388,608; zstd SquashFS plus `dm-verity` system image (SSH, BusyBox, stripped signed `mt76`/`mt7915e` modules, and `mt7981` firmware) 4,542,464 bytes of 33,554,432.
- Boot timeline from kernel start: `dm-verity` SquashFS mounted read-only with hardware `sha256-ce` at 2.25 s; all six signed `mt7915e` modules loaded and both Wi-Fi 6 radios (`18000000.wifi` 2.4 GHz, `18000000.wifi-2` 5 GHz) registered by 3.31 s; MT7531 DSA bridge (`br1`), all four LAN ports, and 2.5G WAN PHY up by 5.74 s.
- Memory: 175,988 KiB free and 181,748 KiB available of 241,688 KiB total (24.8% used idle with all 12 managers, SSH, and both Wi-Fi 6 radios loaded), compared with 76% idle RAM load on stock firmware.
- Onboarding time (starting from zero `aarch64` support, no Filogic kernel branch, and no board model): 49 minutes 42 seconds to green build, tests, images, and labs; 1 hour 50 minutes total including retail-CPE unlock, read-only MTD backups, TFTP recovery verification, and live boot. Greenfield ODM and integrator builds skip the retail unlock and recovery steps.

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

## Missing or not tried

- Multi-client 2.5G WAN aggregate throughput.
- Wi-Fi client traffic, IPv6 PD, and PPPoE.
- Single-slot remote upgrades and TR-181 LED control.
