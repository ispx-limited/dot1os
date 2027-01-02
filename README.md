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

dot1os is an open-source broadband gateway operating system written in Rust, from Linux up. It keeps the gateway small, fast, and deterministic so AI tools and human operators can manage, test, and diagnose fleets safely without putting a language model on the router. It starts with Ethernet-WAN FTTx routers and extends to integrated PON gateways later.

| Metric | Measured | Details |
|---|---|---|
| Throughput | [940 Mbps](docs/goals.md#measured) | 940 Mbps up, 938 Mbps down, 1.81 Gbps bidirectional at under 1% CPU with hardware flow offload |
| Boot to managed and Wi-Fi | **Online in under 6 seconds.** | Kernel start to bridge, WAN, LAN, and Wi-Fi 6 ready (excluding bootloader) |
| Image size | one file of 4.6 MB | Linux, Rust control plane, Wi-Fi, SSH, and shell |
| Memory in use | runs in 16 MB | Kernel included, measured at router speed |

## Built for AIOps (with zero LLM on the router)

Support teams waste time copying shell dumps and syslogs into chats. dot1os keeps AI outside the gateway behind strict, typed TR-181 boundaries the router itself enforces.

```mermaid
flowchart LR
    agent([AI support or NOC agent]) <-->|MCP| bridge[USP-to-MCP bridge<br/>scoped role]
    bridge <-->|USP over TLS| gw[dot1os gateway<br/>checks and 90 s rollback]
    agent -.->|sanitized snapshot| twin[10 MB digital twin<br/>in containerlab]
    twin -.->|verified change| bridge
```

- **Typed state over USP.** Wi-Fi association/disassociation events, steering history, join refusals, `X_ISPX-CO_ChangeUndone!`, remote TR-181 diagnostics, `Device.BulkData.` periodic JSON telemetry push over `USPEventNotif`, `Device.QoS.` shaping, DSCP classification, and queue statistics, redacted `VendorLogFile` logs, and causal WAN, IPv6, and DNS fault records work today. Controllers can replay recent events in memory with `Device.LocalAgent.X_ISPX-CO_ReplayEvents()`.
- **Router-enforced permissions.** Every AI tool connects as a normal USP controller with a scoped `ControllerTrust.Role`. Sensitive paths (`Controller.`, `ControllerTrust.`, `X_ISPX-CO_ImageKey.`) stay hard-denied.
- **10 MB digital twins.** `dot1os-router` runs the same control plane in a container today so changes can be tested before touching a subscriber's home.
- **Preflight checks and 90-second self-undo.** Controllers can dry-run multi-row changes with `Device.LocalAgent.X_ISPX-CO_Validate()` before committing, and any link-affecting change that cuts off the controller reverts automatically and reports what was undone.

See [AI-first guide](docs/ai.md) for what works now and what is proposed.

## Built for AI-native development

- **Fast local feedback.** `make test` runs the whole suite in 22 s; changing one crate takes under 1 s; `make image-test` boots full Linux images in QEMU locked to router speed ([measured](docs/goals.md#measured)).
- **Single-definition schema.** One `object!` block in `crates/sdk` produces validation, storage, bus diffing, subscriptions, row counts, and docs.
- **Automated guardrails.** `unsafe` is forbidden outside four narrow kernel and `hostapd` wrappers. `scripts/check.py` verifies SDK usage, dependencies, links, diagrams, synced numbers, and live code snippets.
- **Plain git kernel tree.** [`dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) keeps a shared `linux-6.12` base branch plus one `chip/<chip>-6.12` branch per chip family, replacing fragile patch stacks with standard git merges.

Paste this into your coding agent to start:

```text
Clone https://github.com/ispx-limited/dot1os, read AGENTS.md and docs/plan.md, and run make lint test.
```

## Open at every boundary

- **Resilient and quantum-safe.** Every change is an atomic TR-181 commit. Controller links and HTTPS upgrade fetches prefer hybrid post-quantum TLS 1.3 (`ML-KEM`), and firmware images require FIPS 204 `ML-DSA-65` (or `P-384`) signatures before writing to the spare flash slot (with rollback) or staging an opt-in atomic UBI swap on single-slot boards.
- **Standard broadband stack.** Built on Linux and OpenWrt kernel/wireless drivers in [`dot1os-linux`](https://github.com/ispx-limited/dot1os-linux), native TR-181 over USP alongside prplOS and RDK-B controllers, and unmodified [`cpecontainers`](https://github.com/cpecontainers) OCI apps.
- **Private edge apps.** Local analytics belong in sandboxed OCI apps under explicit roles subscribers can see.

## Try a whole router in 60 seconds

Requires git, make, [Rust](https://rustup.rs/), and OpenSSL (`apt install libssl-dev pkg-config` on Debian and Ubuntu).

```sh
git clone https://github.com/ispx-limited/dot1os && cd dot1os
make test
```

Run a real provider-to-home network with PPPoE, IPv4, and IPv6 using Docker and [containerlab](https://containerlab.dev):

```sh
make image-parts CHIPS=virt
make router
scripts/lab.sh pppoe check
```

More guides: [containers](docs/containers.md), [provider profiles](docs/profile.md), [hardening](docs/hardening.md), [routers](docs/routers.md), and [hardware](docs/hardware.md).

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
        core <--> apps & broker & device & dhcp & diag & firewall & led & local & mesh & network & ppp & time & usp & voice & wifi
        linux[Linux: ports, radios, routes, firewall, NAT]
        firewall & network & ppp & wifi -->|set up| linux
    end
    internet([internet]) <-->|traffic| linux <-->|traffic| home([home])
```

Managers never talk to each other. They share state through `core`, and packet forwarding runs inside Linux alone so no control-plane process sits in the data path ([architecture](docs/architecture.md)).

## Roadmap at a glance

| Stage | Focus |
|---|---|
| Works now | Split read-only SquashFS + `dm-verity` slots, VLANs, NAT, firewall, port forwarding, IPv6 pinholes, DHCPv4/v6 (RFC 9818), DNS relay, PPPoE, NTPv4, WPA3 Wi-Fi with steering, EasyMesh extender onboarding with deny-by-default trust and AKM filtering, wireless-first Multi-AP WPS PBC, automatic single-bridge Agent mode with Controller-verified Ethernet failover, 4-address WDS wireless backhaul with VLAN separation, cross-AP EasyMesh MBO/BTM client steering with combined `Device.Hosts`, multi-controller USP over TLS with roles, signed A/B upgrades, preflight dry-run validation, JSON schema export, causal WAN/IPv6/DNS fault records, central in-memory event replay, 90 s rollback, remote diagnostics, `Device.BulkData.` telemetry push, `Device.QoS.` shaping, DSCP classification, and queue statistics, optional TR-104 `VoiceService.` SIP registration client, OCI apps, hardware flow offload, LED management, 10 MB containerlab router with virtual Wi-Fi and mesh labs |
| 0.1.0 | Automated CI checks, public repository readiness |
| 0.2.0 | Subscriber role layer, provider interop, USP-to-MCP bridge |
| 0.3.0 | Backend traits for `firewall` and `flash`, multi-client 2.5G WAN validation, multi-AP Mesh |
| 1.0.0 | 20 restarts with power cuts, second 2.5G FTTx model, 30-day multi-home soak |
| After 1.0 | 10G FTTx, Wi-Fi 7 MLO, per-gateway certificates, isolated PON gateway managers |

Full details: [roadmap](docs/plan.md), [goals](docs/goals.md), and [standards](docs/standards.md).

## Commercial support

dot1os is fully open source. You can use your own USP controller without a commercial agreement with ispx.

When you buy [Herder](https://docs.herder.ispx.co/), our commercial ACS, ispx works directly with your vendors to integrate dot1os with **up to three CPE models**, subject to technical feasibility. We lead a proof of concept on **up to 1,000 devices across those models combined**. Both services are included at no additional cost.

We then hand over the documented migration process to your team and provide basic technical support as you continue the rollout. See [commercial support and integration](docs/support.md) for new deployments, existing fleets and optional managed migration.

## Open by design

Subscribers can see any service that inspects their traffic, and root needs no vendor key. Read [CONTRIBUTING.md](CONTRIBUTING.md) to get involved.

dot1os is licensed under [Apache-2.0](LICENSE). Firmware images also include software under other licences, including Linux (GPL-2.0) and vendor radio firmware.
