<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dot1os-dark.svg">
  <img alt="dot1os" src="docs/assets/dot1os-light.svg" width="360">
</picture>

**The tiny, fast, AI-first operating system for broadband gateways.**

[Get started](#try-a-whole-router-in-60-seconds) | [AI-first](docs/ai.md) | [See it work](#see-it-work) | [Roadmap](docs/plan.md) | [Hardware](docs/hardware.md) | [Decisions](docs/decisions/README.md)

</div>

> [!WARNING]
> **Early 0.x release.** Use it in a lab. Per-gateway certificates and the 30-day home soak are still ahead.

dot1os is the whole software stack inside an ISP home router, from Linux up, written in Rust and open source. It starts with FTTx routers behind an external ONT and is built to expand to integrated PON gateways later.

| Metric | Measured | Details |
|---|---|---|
| Throughput | [922 Mbps](docs/goals.md#measured) | NAT and firewall on, VLAN-aware bridge, 8 streams |
| Boot to managed and Wi-Fi | **Online in under 10 seconds.** | Real home router, kernel start to TLS USP and Wi-Fi |
| Image size | one file of 4.6 MB | Linux, Rust control plane, Wi-Fi, SSH, and shell |
| Memory in use | runs in 12 MB | Kernel included, measured at router speed |

## Why dot1os

**Never bricks a home.** Every change is an atomic TR-181 commit. If a change cuts the gateway off from its controller, it rolls back by itself in about 90 seconds and reports what it undid. Upgrades are signed, written to the spare flash slot, and revert after three unproved starts. Each domain runs in its own isolated process, with `unsafe` forbidden across the control plane outside four small kernel and hostapd wrappers.

**Built for AI operations, with zero LLM on the router.** Most router troubleshooting wastes time and tokens copying raw shell output and syslog dumps. dot1os stays small and deterministic, and gives external AI agents typed TR-181 state, scoped `ControllerTrust.Role` permissions, proposed preflight dry-run validation, and an 8 MB containerlab digital twin to test changes before touching a live home ([AI-first guide](docs/ai.md), [0040](docs/decisions/0040-the-gateway-is-built-for-ai-operators.md)).

**Fits right into the open broadband ecosystem.** Linux carries [OpenWrt](https://openwrt.org/)'s hardware patches ([0015](docs/decisions/0015-the-kernel-is-openwrts-source-in-our-own-shape.md)). Management is native Broadband Forum TR-181 over USP ([0006](docs/decisions/0006-tr-181-is-the-data-model.md), [0018](docs/decisions/0018-usp-is-the-only-way-to-manage-a-gateway.md)), alongside prplOS and RDK-B controllers. App support targets unmodified [`cpecontainers`](https://github.com/cpecontainers) OCI images ([0039](docs/decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)).

## Try a whole router in 60 seconds

Requires git, make, [Rust](https://rustup.rs/), and OpenSSL (`apt install libssl-dev pkg-config` on Debian and Ubuntu).

```sh
git clone https://github.com/ispx-limited/dot1os && cd dot1os
make test
```

That boots whole gateways, manages them over USP, kills processes one by one, and checks recovery.

Want a real provider-to-home network with PPPoE, IPv4, and IPv6? With Docker and [containerlab](https://containerlab.dev):

```sh
make image-parts
make lab LAB=pppoe
docker exec -it clab-dot1os-pppoe-home ping 198.51.100.80
```

More ways to run it: [container labs](docs/containers.md), [provider profiles](docs/profile.md), [hardening](docs/hardening.md), [routers](docs/routers.md), and the [hardware plan](docs/hardware.md).

## See it work

Every snippet below is checked against the codebase by `scripts/check.py`.

### Kill a process, keep the gateway

The device manager dies. The bus keeps its last state, and the USP manager never notices.

```rust
let usp = manager(&gateway, "usp");
kill(&gateway, "device");
assert_eq!(controller.read("Device.DeviceInfo.SerialNumber"), "T1", "its last state is kept");
assert_eq!(manager(&gateway, "usp"), usp);
```

### Say it once, get the rest free

One `object!` declaration gives you validation, storage, subscriptions, row counts, and docs.

```rust
object! {
    /// Somebody who is connected.
    pub status struct Device in "Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}." by MACAddress {
        MACAddress: Mac,
        Active: bool,
        /// In dBm.
        SignalStrength: Option<Number<-200, 0>>,
        /// In kbps, towards the device and from it.
        LastDataDownlinkRate: Option<u32>,
        LastDataUplinkRate: Option<u32>,
    }
}
```

Our managers use [the same SDK](docs/managers.md#in-rust) you get.

### Grant only what is needed

Each manager declares its exact paths, user, and settings. Nothing else is visible to it.

```json
{
  "name": "device",
  "user": 101,
  "owns": ["Device.DeviceInfo."],
  "settings": ["DOT1OS_OUI", "DOT1OS_SERIAL", "DOT1OS_MANUFACTURER", "DOT1OS_MODEL", "DOT1OS_CLASS", "DOT1OS_HARDWARE"]
}
```

Write your own in any language. [How to write a manager](docs/managers.md).

## How it fits together

```mermaid
flowchart TB
    controller([controller]) <-->|USP| usp
    subgraph gateway
        core[core: the bus and the commits]
        core <--> device & dhcp & firewall & network & ppp & time & usp & wifi
        linux[Linux: ports, radios, routes, firewall, NAT]
        firewall & network & ppp & wifi -->|set up| linux
    end
    internet([internet]) <-->|traffic| linux <-->|traffic| home([home])
```

Managers never talk to each other. They share state through `core`, and packet forwarding runs inside Linux alone so no control-plane process sits in the data path ([architecture](docs/architecture.md)).

## Roadmap at a glance

| Stage | Focus |
|---|---|
| Works now | Multi-network VLANs, NAT, firewall, DHCPv4/v6 (RFC 9818), PPPoE, NTPv4, WPA3 Wi-Fi with channel choice and steering, multi-controller USP over TLS with roles, signed A/B upgrades, 90 s auto-rollback, 8 MB containerlab router |
| 0.1.0 | Secrets on flash, flaw reporting, CI checks, public release readiness |
| 0.2.0 | DNS server, port forwarding, subscriber layer, OCI apps ([0039](docs/decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)), remote diagnostics, AI-first primitives ([0040](docs/decisions/0040-the-gateway-is-built-for-ai-operators.md)) |
| 0.3.0 | 64-bit ARM and 2.5G FTTx hardware offload ([hardware](docs/hardware.md)), Mesh across multiple APs |
| 1.0.0 | 20 restarts with power cuts, second hardware model, 30-day multi-home soak |
| After 1.0 | 10G FTTx, Wi-Fi 7 MLO, per-gateway certificates, isolated managers for integrated PON gateways |

Full details: [roadmap](docs/plan.md), [goals](docs/goals.md), and [standards](docs/standards.md).

## Open by design

Subscribers can see any service that inspects their traffic ([0011](docs/decisions/0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md)), and root needs no vendor key ([0010](docs/decisions/0010-root-is-not-locked-behind-a-vendor.md)). Read [CONTRIBUTING.md](CONTRIBUTING.md) to get involved.

dot1os is licensed under [Apache-2.0](LICENSE). Firmware images also include software under other licences, including Linux (GPL-2.0) and vendor radio firmware.
