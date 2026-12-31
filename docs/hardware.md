# Hardware plan

dot1os targets broadband gateways for internet providers, starting with **separate-ONT FTTx
routers** (Ethernet WAN behind an external ONT) and expanding later to **integrated PON gateways**.

Starting with Ethernet-WAN FTTx CPE avoids proprietary PON silicon SDKs, OMCI, and PLOAM
certification while proving the control plane, Wi-Fi, upgrades, and AI-first operations in real
homes. When integrated PON arrives later, a vendor manager owning `Device.Optical.` and
`Device.XPON.` can isolate PON specifics behind the normal manager contract
([0024](decisions/0024-whoever-writes-a-manager-describes-it-the-same-way.md)).

Prices below are **approximate retail or second-hand market estimates** from late 2026 and vary by
region, taxes, and accessories.

## Tiers

### Tier 0: Already on the bench (keep as regression guards)

| Device | Platform | Role |
|---|---|---|
| Linksys WHW03 V2 | 32-bit ARM (`ipq40xx`), 1G ports, Wi-Fi 5, 6 MB kernel ceiling | Permanent footprint, boot-speed, and low-memory regression guard |
| Ubiquiti UniFi Security Gateway | 64-bit big-endian MIPS (`octeon`), bench only ([0019](decisions/0019-an-old-mips-router-is-on-the-bench.md)) | Endianness and alternate-architecture bench guard |

The WHW03 V2 proved dot1os on real hardware, but its 6 MB kernel partition ceiling (about 0.22 MB
free before OCI app kernel options), 1G ports, and Wi-Fi 5 radios make it too tight to be the sole
1.0.0 FTTx reference router. Keep it passing so dot1os stays tiny. Do not let it block modern FTTx
features.

### Tier 1: Unbrickable ARM64 + 2.5G bring-up board

**OpenWrt One** (about $90 to $130 USD)

- **Chip:** MediaTek MT7981B (Filogic 820), dual-core ARM64 Cortex-A53 @ 1.3 GHz.
- **Memory and flash:** 1 GB DDR4, 256 MB SPI-NAND plus write-protected 16 MB SPI-NOR recovery flash.
- **Ports and radio:** 1x 2.5G WAN, 1x 1G LAN, dual-band Wi-Fi 6 (zero-wait DFS), M.2 NVMe slot.
- **Why buy it:** Hardware boot switch selects between normal NAND and write-protected NOR recovery,
  and USB-C serial console is built in. It is the safest, fastest board for building the `aarch64`
  and `filogic` target and iterating on kernels, bootloaders, and OCI apps.

### Tier 2: Real-world 2.5G FTTx reference CPE

| Device | Estimate | Specs | Trade-offs |
|---|---|---|---|
| GL.iNet Flint 2 (GL-MT6000) | $135 to $160 USD new | MediaTek MT7986A (Filogic 830) quad-core, 1 GB RAM, 8 GB eMMC, dual 2.5G ports, 4x4 Wi-Fi 6 | Ready off the shelf with native OpenWrt support. Clean multi-gig FTTx home reference |
| Zyxel EX5601-T0 (often sold as ISP surplus T-56) | EUR 30 to 60 used in EU/UK | MediaTek MT7986A, 1 GB RAM, 512 MB NAND, 2.5G WAN, 2.5G LAN, 3x 1G LAN, shared SFP cage | Huge value and lets us test GPON or XGS-PON SFP ONT sticks early. Initial unlock needs serial UART. FXS VoIP ports are unused in OpenWrt |

### Tier 3: Budget Wi-Fi 6 Mesh pair (for 0.3.0)

| Option | Estimate (2 units) | Notes |
|---|---|---|
| 2x Zyxel EX5601-T0 (surplus) | EUR 60 to 120 | Best performance per dollar if surplus units are easy to find locally |
| 2x Cudy WR3000H | $80 to $120 USD | MediaTek MT7981, 2.5G WAN, Wi-Fi 6. Check hardware and flash revision before buying, as late batches changed flash parts |

Testing Mesh requires at least two matching real routers so a device can walk between rooms. Buying
one pair covers both real-home FTTx testing and 0.3.0 Mesh work.

### Tier 4: Post-1.0 (10G FTTx and Wi-Fi 7 MLO)

**Banana Pi BPI-R4** (about $220 to $260 USD bare board, or $350 to $410 bundled with case and
Wi-Fi 7 NIC).

- **Chip:** MediaTek MT7988A (Filogic 880), quad-core Cortex-A73 @ 1.8 GHz, 4 GB or 8 GB RAM, PPE and
  TOPS hardware offload.
- **Ports and radio:** Dual 10G SFP+ cages, 4x 1G LAN, modular Wi-Fi 7 (320 MHz, 6 GHz, MLO).
- **When to buy:** Wait until after 1.0.0. Buying it now ties up budget before `aarch64`, 2.5G FTTx,
  and Mesh are finished.

## Recommended low-cost starter kit

For a total of roughly **$220 to $290 USD**:

1. **1x OpenWrt One** (~$90 to $110) for safe daily ARM64, Filogic, and 2.5G bring-up.
2. **2x identical Filogic routers** (either 2x surplus Zyxel EX5601-T0 or 2x Cudy WR3000H) for
   real-home FTTx soak tests and 0.3.0 Mesh.
3. **1x 2.5G USB Ethernet adapter and 1x 3.3V USB-to-UART adapter** (~$30 to $40) for line-rate
   2.5G testing and serial recovery.

If you want one more unit later for a clean off-the-shelf retail demo, add a GL.iNet Flint 2.

## Core work unlocked before 1.0.0

Moving to modern FTTx hardware requires a small set of core and build changes:

1. **Add `aarch64` support and `image/chips/filogic/`.** **Done and verified on hardware.** `make arm64`
   builds `aarch64-unknown-linux-musl` with static OpenSSL and `hostapd`, and `image/chips/filogic/`
   builds the `chip/filogic-6.12` kernel with signed `mt76` / `mt7915e` Wi-Fi 6 modules and bundled
   `mt7981` firmware alongside `arm` and `image-test`. Live boot on the Cudy WR3000H v1 reached full
   bridge, LAN, WAN PHY, and dual Wi-Fi 6 radios in 5.74 s using 24.8% RAM idle ([routers.md](routers.md),
   [goals.md#measured](goals.md#measured)).
2. **Finish hardware backend boundaries.** `network` and `wifi` already hand work to a back end.
   Move `firewall` and `flash` behind the same boundary ([architecture.md](architecture.md#hardware-interface))
   so chipset-specific offload and flash layouts do not leak into managers.
3. **Support hardware flow offload for multi-gigabit NAT.** **Verified on Filogic 1 Gbps links.**
   `crates/firewall/src/nft.rs` requests `NFT_FLOWTABLE_HW_OFFLOAD` on `nftables` flowtables and
   falls back cleanly to software flowtables when the kernel or NIC returns unsupported (`EOPNOTSUPP`
   or `EINVAL`). Filogic reached 940 / 938 Mbps (1.81 Gbps bidirectional) at under 1% CPU on 1 Gbps
   links, and EcoNet runs software flowtable plus automatic RPS at 330 / 380 Mbps while PPE offload
   is pending ([routers.md](routers.md)).
4. **Update board profiles.** Add `router.toml` models under `image/routers/` once each board boots
   and passes `/init parts` ([routers.md](routers.md)). Both `image/routers/cudy-wr3000h-v1/` and
   `image/routers/zyxel-dx3301-t0/` match `/init parts` on live hardware for all five Ethernet ports
   and both Wi-Fi 6 radios.
