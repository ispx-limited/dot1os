# Goals

Measurable targets for what a dot1os gateway should deliver.

## End goals

- **Small, fast, and resilient.** Linux, Wi-Fi, and USP in an immutable system image with atomic commits, 90-second reachability rollback, and signed A/B upgrades.
- **Built for AI operations outside the gateway.** Typed TR-181 state, scoped USP roles, remote diagnostics, and containerlab digital twins instead of shell scraping ([ai.md](ai.md)).
- **Open broadband ecosystem.** Built on Linux and OpenWrt kernel/wireless drivers in [`dot1os-linux`](https://github.com/ispx-limited/dot1os-linux), native TR-181 over USP alongside prplOS and RDK-B controllers, and standard `cpecontainers` OCI apps.

## Targets

Most targets are not enforced in CI yet. [Measured](#measured) lists what is verified today.

| Goal | Target | How it will be checked |
|---|---|---|
| Tools and source to build and test the control plane | under 3 GB on disk | CI, on a clean machine |
| Change one manager and see its tests pass | under 10 seconds | CI |
| Start the control plane in a container, visible in a controller | under 2 seconds | CI |
| Memory used by the control plane | under 32 MB | CI, and on a router |
| Router restart to working internet and Wi-Fi | under 20 seconds on reference hardware | On a router, nightly |
| Restart of one manager after a crash | under 100 ms, traffic flowing | CI, and on a router |
| Install a release that does not change the kernel | under 10 seconds, no reboot | CI, and on a router |
| A change that cuts off the controller | undone without a visit | CI, every run |
| Preflight dry-run validation of a proposed commit | under 2 seconds | CI |
| Spin up a containerlab digital twin from a snapshot | under 5 seconds | CI |
| NAT throughput on 2.5G FTTx reference hardware | line rate (2.5 Gbps) with hardware offload | On a router, nightly |
| Root-cause diagnostic query over USP | structured typed answer | CI |

## Measured

### Modern FTTx hardware

Measured on 64-bit ARM Wi-Fi 6 hardware with 1 Gbps WAN and LAN links and bidirectional `nftables` hardware flow offload. Full per-board numbers live on [routers.md](routers.md).

| Metric | Measured | Notes |
|---|---|---|
| Kernel start to bridge, LAN, WAN, and Wi-Fi 6 up | 5.74 s | kernel-to-ready boot in under 6 seconds (excluding bootloader) |
| Hardware-offloaded NAT, 8 streams | 940 Mbps | 940 Mbps up, 938 Mbps down, 1.81 Gbps bidirectional at under 1% CPU |
| Idle RAM usage | 24.8% | 181.7 MB available of 241.7 MB, vs 76% stock firmware |

### Emulated router regression guards

`make image-test` runs full images in QEMU locked to fixed CPU speeds and fails if any limit is exceeded. Boot time and memory limits rose after `#196` with post-quantum TLS/signing (`ML-KEM`/`ML-DSA-65`), the `local` CLI manager, and the `mesh` manager with embedded `wpa_supplicant`.

| Metric | Cudy WR3000H v1 (`speed = 1`) | Standard (716 MHz, `speed = 2`) | Constrained (358 MHz, 64 MB, `speed = 3`) | Limits |
|---|---|---|---|---|
| Kernel start to managed and SSH open | 1.95 s | 4.32 s | 7.94 s | 2.4 s, 4.6 s, and 8.2 s |
| Memory in use, kernel included | 16 MB | 18 MB | 16 MB | 17 MB, 19 MB, and 17 MB |
| Emulated OS image | 4.6 MB | - | - | Includes signed Wi-Fi modules, SSH, and BusyBox |

### Developer feedback

Measured on a 24-core x86-64 machine:

| Workflow | Measured | Command |
|---|---|---|
| Fresh clone to all control-plane tests passing | 22 s | `make test` |
| Single manager crate tests | 0.3 to 0.9 s | `cargo test -p dot1os-wifi` |
| Warm kernel and tools cache across all chips | 1.51 s | `make image-parts` |
| All containerlab suites in parallel | 59.8 s | `make labs` |
| All 36 QEMU image tests | 218 s | `make image-test` |

## Restart time

Bootloaders and kernel decompression consume much of a cold reboot before dot1os starts, and on 5 GHz DFS channels regulatory rules require a radar-listen wait before transmitting. dot1os starts on non-DFS channels first to bring homes online quickly, and each supported board tracks its own measured boot time on [routers.md](routers.md).

## Not goals

- Every router at once. A small set of well-supported models comes first.
- A built-in subscriber web UI. Open TR-181 and USP APIs let operators or OCI apps provide one.
- Every feature on day one.
