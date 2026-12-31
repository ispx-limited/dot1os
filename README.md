<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dot1os-dark.svg">
  <img alt="dot1os" src="docs/assets/dot1os-light.svg" width="360">
</picture>

**The first AI-native operating system for broadband gateways.**

[Get started](#try-a-whole-router-in-60-seconds) | [AIOps](#built-for-aiops-with-zero-llm-on-the-router) | [AI-native dev](#built-for-ai-native-development) | [See it work](#see-it-work) | [Roadmap](docs/plan.md) | [Hardware](docs/hardware.md) | [Decisions](docs/decisions/README.md)

</div>

> [!WARNING]
> **Early 0.x release.** Use it in a lab. Per-gateway certificates and the 30-day home soak are still ahead.

dot1os is the whole software stack inside an ISP home router, from Linux up, written in Rust and open source. It is engineered from day one so AI agents can build, test, diagnose, and operate broadband gateways safely, without ever putting a language model on the router. It starts with FTTx routers behind an external ONT and is built to extend to integrated PON gateways later.

| Metric | Measured | Details |
|---|---|---|
| Throughput | [922 Mbps](docs/goals.md#measured) | NAT and firewall on, VLAN-aware bridge, 8 streams (940 Mbps up, 938 Mbps down, 1.81 Gbps bidirectional at under 1% CPU with hardware flow offload) |
| Boot to managed and Wi-Fi | **Online in under 10 seconds.** | Real home router, kernel start to TLS USP and Wi-Fi |
| Image size | one file of 4.6 MB | Linux, Rust control plane, Wi-Fi, SSH, and shell |
| Memory in use | runs in 16 MB | Kernel included, measured at router speed |

## Built for AIOps (with zero LLM on the router)

ISP support teams spend too much time and too many tokens copying shell output and syslog dumps into chats, guessing commands, and risking a truck roll. dot1os keeps the gateway small and deterministic, and puts AI operators outside it behind boundaries the router itself enforces.

```mermaid
flowchart LR
    agent([AI support or NOC agent]) <-->|MCP| bridge[USP-to-MCP bridge<br/>scoped role]
    bridge <-->|USP over TLS| gw[dot1os gateway<br/>checks and 90 s rollback]
    agent -.->|sanitized snapshot| twin[8 MB digital twin<br/>in containerlab]
    twin -.->|verified change| bridge
```

- **Typed state over USP, not syslog soup.** TR-181 is the internal data model, not a wrapper added on top. Wi-Fi steering history, join refusal codes, `X_ISPX-CO_ChangeUndone!`, remote TR-181 diagnostics (`IPPing`, `TraceRoute`, `NSLookupDiagnostics`, TR-143 download and upload), and bounded secret-redacted `VendorLogFile` rings already run on the gateway. [Decision 0040](docs/decisions/0040-the-gateway-is-built-for-ai-operators.md) proposes extending that same pattern to structured WAN, IPv6, and DNS cause records.
- **Router-enforced agent permissions (works now).** Each AI operator connects as a normal USP controller with its own `ControllerTrust.Role`, scoped down to a single path or command. Support agents can read telemetry and run diagnostics while `Controller.`, `ControllerTrust.`, and `X_ISPX-CO_ImageKey.` stay hard-denied.
- **8 MB digital twins before touching a home (proposed).** `dot1os-router` runs the exact same control plane in an 8 MB container today. Under [0040](docs/decisions/0040-the-gateway-is-built-for-ai-operators.md), an agent pulls a sanitized snapshot, boots a containerlab twin, verifies a candidate change against simulated traffic, and commits to the live router only after it passes.
- **Preflight checks and 90-second self-undo.** [0040](docs/decisions/0040-the-gateway-is-built-for-ai-operators.md) proposes dry-run commit validation across schema rules, references, and every manager's `Check` hook before anything applies. If a valid change still cuts the gateway off from its controller, dot1os already rolls itself back in about 90 seconds and reports what it undid.

Full design and status breakdown: [AI-first guide](docs/ai.md) and [decision 0040](docs/decisions/0040-the-gateway-is-built-for-ai-operators.md).

## Built for AI-native development

Most gateway codebases fight coding agents with slow monolithic builds, loose C memory safety, and scattered config files. dot1os is structured so both people and coding agents ship safe changes fast:

- **Fast local feedback.** `make test` boots whole gateways, kills managers, and verifies recovery in 22 s from a fresh clone, and changing one crate takes 0.3 to 0.9 s on a 24-core machine ([measured](docs/goals.md#measured)). `make image-test` boots full Linux images in emulated routers locked to real router speed.
- **Define each object once.** One `object!` block in `crates/sdk` produces validation, storage, bus diffing, subscriptions, row counts, and reference docs. There is no second schema to drift.
- **Mechanical guardrails, not guidelines.** `unsafe` is forbidden across the workspace outside four narrow kernel and hostapd wrappers. `scripts/check.py` checks SDK usage, commented dependencies, doc parity, synced numbers, and live code snippets on every pull request.
- **Clear contracts for agents.** `AGENTS.md` and [docs/decisions/](docs/decisions/README.md) state what is settled, what is open, and what may never be assumed.
- **Branch-per-chip kernel tree built for LLMs and security.** [`ispx-limited/dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) keeps a common `linux-6.12` base branch plus one `chip/<chip>-6.12` branch per chip family so every line of compiled C sits directly in git instead of fragile `.patch` stacks, and shared fixes propagate with `git merge linux-6.12` (never rebase or force-push) so every pinned commit stays permanently reachable ([0044](docs/decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)).
- **Fast hardware onboarding.** Adding a new 64-bit ARM architecture, chipset family, signed Wi-Fi 6 driver stack, and board model went from zero to green build and full tests in under 50 minutes, and to live boot on a vendor-locked retail router in 1 hour 50 minutes (greenfield ODM and integrator builds skip the retail unlock and recovery steps; [measured](docs/goals.md#measured), [routers](docs/routers.md)).

Paste this into your coding agent to start right away:

```text
Clone https://github.com/ispx-limited/dot1os, read AGENTS.md and docs/plan.md, and run make lint test.
```

## Built for real FTTx fleets, open at every boundary

- **Never bricks a home.** Every change is an atomic TR-181 commit. Upgrades are signed, written to the spare flash slot, and revert after three unproved starts. Each domain runs in its own isolated process.
- **Fits the open broadband ecosystem.** The pinned [`dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) kernel tree carries [OpenWrt](https://openwrt.org/)'s hardware patches, [`mac80211` backports](https://github.com/openwrt/backports), and [`mt76`](https://github.com/openwrt/mt76) wireless drivers as signed `.ko` modules ([0015](docs/decisions/0015-the-kernel-is-openwrts-source-in-our-own-shape.md), [0044](docs/decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)), keeping original licenses and credits intact. Management is native Broadband Forum TR-181 over USP ([0006](docs/decisions/0006-tr-181-is-the-data-model.md), [0018](docs/decisions/0018-usp-is-the-only-way-to-manage-a-gateway.md)), alongside prplOS and RDK-B controllers. App support targets unmodified [`cpecontainers`](https://github.com/cpecontainers) OCI images ([0039](docs/decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)).
- **Edge analytics stay private and sandboxed.** Local intelligence belongs in OCI apps under explicit TR-181 roles that the subscriber can see ([0011](docs/decisions/0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md), [0039](docs/decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)).

## Try a whole router in 60 seconds

Requires git, make, [Rust](https://rustup.rs/), and OpenSSL (`apt install libssl-dev pkg-config` on Debian and Ubuntu).

```sh
git clone https://github.com/ispx-limited/dot1os && cd dot1os
make test
```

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
        core <--> apps & broker & device & dhcp & diag & firewall & led & network & ppp & time & usp & wifi
        linux[Linux: ports, radios, routes, firewall, NAT]
        firewall & network & ppp & wifi -->|set up| linux
    end
    internet([internet]) <-->|traffic| linux <-->|traffic| home([home])
```

Managers never talk to each other. They share state through `core`, and packet forwarding runs inside Linux alone so no control-plane process sits in the data path ([architecture](docs/architecture.md)).

## Roadmap at a glance

| Stage | Focus |
|---|---|
| Works now | Split kernel FIT and `dm-verity` read-only SquashFS system slots (no writable overlay), multi-network VLANs, NAT, firewall, IPv4 port forwarding with hairpin NAT, MAC-tracked IPv6 pinholes, DHCPv4/v6 (RFC 9818), DNS relay (UDP/TCP, cache, `.lan` names, rebind protection, failover), PPPoE, NTPv4, WPA3 Wi-Fi with channel choice and steering, multi-controller USP over TLS with roles, signed A/B upgrades, 90 s auto-rollback, 8 MB containerlab router |
| 0.1.0 | Secrets on flash, flaw reporting, CI checks, public release readiness |
| 0.2.0 | Subscriber layer (`0042`), OCI apps (`0039`; verified on real NAND hardware with `Device.SoftwareModules.`, HTTPS OCI registry fetch, isolated container runner, per-app networking, unprivileged USP Broker client and service sockets, persistent `ApplicationData`, UBI app storage, daily flash write budget, and flash wear reporting), remote diagnostics, AI-first AIOps primitives ([0040](docs/decisions/0040-the-gateway-is-built-for-ai-operators.md)) |
| 0.3.0 | 64-bit ARM (`aarch64-unknown-linux-musl`), signed Wi-Fi 6 modules, and bidirectional `nftables` hardware flow offload with software fallback verified on real hardware (5.74 s boot, 940 Mbps up, 938 Mbps down, 1.81 Gbps bidirectional NAT at under 1% CPU on 1 Gbps links, 24.8% RAM used idle vs 76% stock, [hardware](docs/hardware.md)), TR-181 LED management (`Device.LEDs.`), Mesh across multiple APs |
| 1.0.0 | 20 restarts with power cuts, second hardware model, 30-day multi-home soak |
| After 1.0 | 10G FTTx, Wi-Fi 7 MLO, per-gateway certificates, isolated managers for integrated PON gateways |

Full details: [roadmap](docs/plan.md), [goals](docs/goals.md), and [standards](docs/standards.md).

## Commercial support

dot1os is fully open source. You can use your own USP controller without a commercial agreement with ispx.

When you buy [Herder](https://docs.herder.ispx.co/), our commercial ACS, ispx works directly with your vendors to integrate dot1os with **up to three CPE models**, subject to technical feasibility. We lead a proof of concept on **up to 1,000 devices across those models combined**. Both services are included at no additional cost.

We then hand over the documented migration process to your team and provide basic technical support as you continue the rollout. See [commercial support and integration](docs/support.md) for new deployments, existing fleets and optional managed migration.

## Open by design

Subscribers can see any service that inspects their traffic ([0011](docs/decisions/0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md)), and root needs no vendor key ([0010](docs/decisions/0010-root-is-not-locked-behind-a-vendor.md)). Read [CONTRIBUTING.md](CONTRIBUTING.md) to get involved.

dot1os is licensed under [Apache-2.0](LICENSE). Firmware images also include software under other licences, including Linux (GPL-2.0) and vendor radio firmware.
