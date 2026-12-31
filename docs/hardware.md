# Hardware plan

dot1os targets broadband gateways for internet providers, starting with **Ethernet-WAN FTTx routers** (behind an external ONT) and expanding to **integrated PON gateways** after 1.0.0.

Starting with separate-ONT Ethernet WAN avoids proprietary PON silicon SDKs and OMCI certification while proving the control plane, Wi-Fi, upgrades, and operations on real networks. Integrated PON arrives later behind an isolated optical manager owning `Device.Optical.` and `Device.XPON.`.

## Target gateway classes

| Class | Focus | Typical specs | Status |
|---|---|---|---|
| Ethernet-WAN FTTx | Primary 0.x and 1.0.0 target | 64-bit ARM, 256+ MB RAM, 2.5G WAN, Wi-Fi 6, hardware flow offload | In progress (0.3.0) |
| Multi-AP Mesh | Identical dual-unit home coverage | Matching Wi-Fi 6 gateway and extender pair | Planned (0.3.0) |
| 10G FTTx and Wi-Fi 7 | Multi-gigabit expansion | 64-bit ARM, 10G SFP+, 6 GHz / MLO Wi-Fi 7 | After 1.0.0 |
| Integrated PON | Single-box fiber gateway | PON SoC plus isolated optical manager | After 1.0.0 |

## Platform requirements

| Area | Minimum | Recommended |
|---|---|---|
| CPU architecture | 32-bit ARM, 64-bit ARM, or MIPS | 64-bit ARM (`arm64`) |
| RAM | 64 MB (headless / constrained) | 256 MB+ (Wi-Fi 6 and OCI apps) |
| Flash | 8 MB kernel slot (single-slot lab) | Dual-slot NAND or eMMC with hardware watchdog |
| Forwarding | Linux `nftables` software flowtable | Hardware flow offload (PPE) and DSA switch ports |
| Recovery | Serial console or TFTP | Dual-slot automatic rollback or write-protected recovery flash |

## Tested boards and bring-up

See [routers](routers.md) for supported chipsets, tested boards, and measured benchmarks. Legacy Wi-Fi 5 and bench boards remain in CI and the test lab as footprint and endianness regression guards, without setting baselines for modern FTTx deployments.

To bring up a new chipset or board, follow [onboarding](onboarding.md). For vendor assessment, integration of up to three models, and proof-of-concept deployments, see [commercial support and integration](support.md).
