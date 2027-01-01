# AI-first, from code to operations

dot1os does **not** put a language model on the router. The gateway stays small, fast, and deterministic. AI sits outside the gateway, in engineering workflows and support tools, speaking strict typed TR-181 interfaces over USP.

## 1. Built for AI-assisted engineering

- **Memory safety by default.** Rust control plane with `unsafe_code = "forbid"` outside four narrow kernel and `hostapd` wrappers.
- **Single-definition schema.** `object!` in `crates/sdk` generates validation, storage, bus diffing, subscriptions, row counts, and docs from one definition ([managers.md](managers.md)).
- **Automated guardrails.** `scripts/check.py` checks SDK usage, commented dependencies, links, live code examples, diagrams, and synced metrics.
- **Fast local loops.** `make test` runs in 22 s, single-crate tests in under 1 s, `make labs` exercises provider protocols in containerlab, and `make image-test` boots full Linux images in QEMU.
- **Plain git kernel tree.** [`dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) keeps one `linux-6.12` base branch plus one `chip/<chip>-6.12` branch per chip family, so every line of C lives directly in git rather than fragile patch stacks.

## 2. Troubleshooting over USP

A USP controller or ACS can already run [remote diagnostics](architecture.md#remote-diagnostics) (DNS lookup, ping, traceroute, HTTP speed tests, TR-471 `IPLayerCapacity()`, bounded header-only `PacketCaptureDiagnostics()`, and `SelfTestDiagnostics()`), collect periodic JSON baselines with `Device.BulkData.` over `USPEventNotif` (with configurable profile, parameter, wildcard-expansion, and minimum interval limits), configure `Device.QoS.` shaping, DSCP classification, and live queue statistics, and read per-interface counters (`IP.Interface.{i}.Stats.`, `Bridging.Bridge.{i}.Port.{i}.Stats.`, `WiFi.Radio.{i}.Stats.`), CPU and temperature health (`DeviceInfo.ProcessStatus.`, `DeviceInfo.TemperatureStatus.`), routing tables (`Routing.Router.{i}.`), layer stacks (`InterfaceStack.{i}.`), structured Wi-Fi events, join refusals, and rollback records.

An external USP-to-MCP bridge is proposed to expose those same operations to AI support tools under a scoped role:

```mermaid
flowchart LR
    agent([AI support or NOC agent]) <-->|MCP| bridge[USP-to-MCP bridge<br/>scoped role]
    bridge <-->|USP| controller([controller and broker])
    controller <-->|USP over TLS| gw[dot1os gateway<br/>checks and 90 s rollback]
    agent -.->|sanitized snapshot| twin[dot1os-router digital twin<br/>in containerlab]
    twin -.->|verified change| bridge
```

Five capabilities complete the loop:

1. **Causal fault records (#152, works now).** DHCPv4, DHCPv6, PPPoE, IPv6 prefixes, and the DNS relay emit bounded, collapsed typed fault tables (`X_ISPX-CO_Fault.`) and events (`X_ISPX-CO_Fault!`) with counters and timestamps, keeping secrets and subscriber query names out of records.
2. **Preflight dry-run validation (#150, works now).** `Device.LocalAgent.X_ISPX-CO_Validate()` runs role, schema, reference, and manager `Check` hooks without applying changes, writing to flash, or disturbing traffic.
3. **JSON schema export (#151, works now).** `make docs` generates a compact machine-readable TR-181 schema at [schema.json](schema.json) straight from `crates/sdk`, checked by `scripts/check.py`.
4. **Central in-memory event replay (#208, works now).** `Device.LocalAgent.X_ISPX-CO_ReplayEvents()` returns recent typed events from a bounded, per-source fair RAM ring with sequence numbers, `BufferStart`, repeat collapsing, prefix filtering, and `Notify` role checks, without writing to flash.
5. **USP-to-MCP bridge and digital twins (#153, proposed).** Test risky changes in a 10 MB `dot1os-router` container ([containers.md](containers.md)) before committing them to a subscriber's gateway.

### Safety boundaries enforced by the gateway

- **Least privilege.** Scoped `ControllerTrust.Role` entries can block `Controller.`, `ControllerTrust.`, and `X_ISPX-CO_ImageKey.` so an agent cannot escalate privileges or flash firmware.
- **No secrets in context.** Passwords are write-only on the bus and omitted from snapshots and logs.
- **Atomic commits and rollback.** Invalid changes reject as a whole; valid changes that break controller reachability revert automatically after about 90 seconds.

## 3. Edge intelligence in sandboxed apps

Optional local analytics (such as bufferbloat tracking, RF advice, or IoT anomaly detection) belong outside `core` in OCI apps compatible with `cpecontainers`. The container runner, per-app networking, USP Broker sockets, and flash budgets already work; specific analytics apps are not built yet.

Every app uses explicit TR-181 roles that subscribers can see, keeps raw connection data on the gateway, and passes any proposed change through the same role checks and rollback rules as any controller.

## Status summary

| Capability | Status |
|---|---|
| Rust safety rules, `object!` SDK, `scripts/check.py`, fast tests | Works now |
| Typed Wi-Fi steering history, join refusals, and `ChangeUndone!` events | Works now |
| Scoped `ControllerTrust.Role` permissions and 90 s auto-rollback | Works now |
| 10 MB `dot1os-router` container for labs and digital twins | Works now |
| Remote diagnostics and bounded in-memory logs (#99) | Works now |
| TR-471 `IPLayerCapacity()`, bounded redacted `PacketCaptureDiagnostics()`, and `SelfTestDiagnostics()` (#257) | Works now |
| Interface, radio, CPU, temperature, routing, and stack telemetry (#256) | Works now |
| `Device.BulkData.` periodic JSON telemetry push over `USPEventNotif` with configurable limits (#258) | Works now |
| `Device.QoS.` queue stats, classification, and shaping (#259) | Works now |
| Sandboxed OCI app runtime, USP Broker sockets, and flash budgets | Works now |
| Causal fault records (#152) | Works now |
| Preflight dry-run commit checks (`Device.LocalAgent.X_ISPX-CO_Validate()`, #150) | Works now |
| JSON schema export from `crates/sdk` ([schema.json](schema.json), #151) | Works now |
| Central in-memory event replay (`Device.LocalAgent.X_ISPX-CO_ReplayEvents()`, #208) | Works now |
| External USP-to-MCP bridge and digital twin workflow (#153) | Proposed (0.2.0) |
| Analytics OCI apps | Not built yet |
