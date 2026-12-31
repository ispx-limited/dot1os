# AI-first, from code to operations

dot1os is designed to be built, tested, operated, and troubleshot with AI from the start.
That does **not** mean putting a language model on the router. A gateway should stay small, fast,
and deterministic. AI belongs in the engineering loop and in the operator's tools outside the
gateway, speaking strict, typed interfaces that the gateway itself enforces.

This page separates what **works now** from what is **proposed or planned** in
[decision 0040](decisions/0040-the-gateway-is-built-for-ai-operators.md).

## 1. Built with AI (works now)

Every choice in the repository lowers the cost of making a safe change with a coding agent:

- **Compiler guardrails.** The control plane is Rust, with `unsafe_code = "forbid"` across the
  workspace except four narrow crates for kernel and hostapd boundaries.
- **Single-definition data model.** `object!` in `crates/sdk` defines each TR-181 object once
  ([managers.md](managers.md)). Validation, bus diffing, storage, row counts, and docs follow from
  it.
- **Mechanical checks.** `scripts/check.py` checks decision record formatting, commented
  dependencies, SDK usage, broken links, verified code examples, architecture diagrams, and synced
  numbers between the README and [goals.md](goals.md).
- **Fast local feedback.** `make test` runs the whole control-plane suite in seconds on a fast
  machine. `make image-test` boots full images in emulated routers at real router speed.
  `make labs` runs real provider protocols in containerlab. `make fuzz` tests network parsers.
- **Clear rules and history.** `AGENTS.md` and [docs/decisions/](decisions/README.md) tell both
  people and coding agents what is settled and what is still open.
- **Branch-per-chip kernel tree built for LLMs and security.** The kernel and wireless drivers live
  in [`ispx-limited/dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) (GPL-2.0,
  [0044](decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)), with a common
  `linux-6.12` base branch and one `chip/<chip>-6.12` branch per chip family. Every line of C that
  compiles for a chip lives directly in git with normal `git log` and `git blame`, rather than
  stacked `.patch` files with fragile hunk offsets. Shared fixes land once on `linux-6.12` and
  propagate into each chip branch via `git merge linux-6.12` (never rebase or force-push on shared
  branches), giving coding agents and reviewers standard 3-way merges, keeping every old pinned
  commit reachable, and letting each chip take security updates and hardware proof independently.

**Planned for engineering workflows:**

- **Packet-capture to regression-test loop.** Turn a sanitized capture from a real provider fault
  into a containerlab test, a fix in the pure-Rust state machine, and a fuzz corpus entry.
- **Assisted board and profile authoring.** Because `router.toml`, `isp.toml`, and `/init parts` are
  small and checked by `image/model.py --check`, an agent can help bring up a new board or write an
  ISP profile and verify it before anything touches a router.

## 2. Troubleshooting over USP

A USP controller, including a USP-capable ACS, can already run [remote diagnostics](architecture.md#remote-diagnostics).
It can ask the gateway to resolve a hostname, trace a route or test a download. The gateway
returns the results to the controller.

[Decision 0040](decisions/0040-the-gateway-is-built-for-ai-operators.md) proposes a bridge
that lets AI support tools request those tests through the controller. For example, if a
subscriber reports intermittent connectivity, the tool could compare Wi-Fi events with DNS
and ping results to help the support team decide what to fix.

The diagram shows the proposed bridge and a way to test changes on a copy of the gateway.

```mermaid
flowchart LR
    agent([AI support or NOC agent]) <-->|MCP| bridge[USP-to-MCP bridge<br/>scoped role]
    bridge <-->|USP| controller([controller and broker])
    controller <-->|USP over TLS| gw[dot1os gateway<br/>checks and 90 s rollback]
    agent -.->|sanitized snapshot| twin[dot1os-router digital twin<br/>in containerlab]
    twin -.->|verified change| bridge
```

Four pieces make this work:

1. **Causal fault records (planned in #152).** Instead of dumping raw logs, managers publish
   compact, structured state and events with causes. Wi-Fi already does this with `SteeringHistory`,
   join refusal codes, and `X_ISPX-CO_Steered!`, and rollback does it with
   `X_ISPX-CO_ChangeUndone!`. Extending this to WAN (DHCP, PPPoE), IPv6 prefixes, DNS, and bounded
   fault records lets an agent ask "why did WAN drop?" and get a small typed answer.
2. **Preflight dry-run validation (proposed).** Before applying a change, an agent asks the gateway
   to run `core` schema checks and every owning manager's `Check` hook without writing to flash or
   changing traffic. It gets back exact refusals and whether the change would trigger a reachability
   trial.
3. **Machine-readable schema export (proposed).** `make docs` exports a compact JSON schema straight
   from `crates/sdk`, giving external agents every valid path, type, range, command, and event
   without trial and error.
4. **External USP-to-MCP bridge and digital twins (proposed).** A separate tool outside the firmware
   image exposes USP operations to AI agents under a dedicated `ControllerTrust.Role`
   ([0035](decisions/0035-what-a-controller-may-do-is-in-its-roles.md)). The gateway enforces what
   the agent can read or change. For risky changes, the agent hydrates a sanitized snapshot into an
   8 MB `dot1os-router` container ([containers.md](containers.md)), tests it against simulated
   traffic, and only then commits to the real gateway.

### What stays enforced even if the agent is wrong

- **Least privilege.** A support agent's role can exclude `Controller.`, `ControllerTrust.`, and
  `X_ISPX-CO_ImageKey.`, so it cannot raise its own permissions or install firmware.
- **No secrets in context.** Passwords are write-only on the bus and omitted from snapshots and logs.
- **Atomic commits and rollback.** Invalid multi-row changes are rejected as a whole. A valid change
  that cuts the gateway off from its controller still undoes itself in about 90 seconds.

## 3. Edge intelligence in sandboxed apps (decided, not built yet)

Local analytics and anomaly detection do not belong in `core`. Under
[decision 0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md), optional intelligence
such as bufferbloat monitoring, IoT anomaly detection, or RF health advice runs as an ordinary OCI
app compatible with `cpecontainers`.

Each app follows the privacy rule in
[0011](decisions/0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md):

- It declares what data it reads through explicit TR-181 roles that the subscriber can see.
- Raw lookups and connection data stay on the gateway.
- Only compact, structured findings leave over USP.
- Any configuration change the app proposes goes through the same role checks, preflight checks,
  flash write budgets, and rollback as a human operator.

## Status summary

| Capability | Status |
|---|---|
| Rust safety rules, `object!` SDK, `scripts/check.py`, fast tests | Works now |
| Typed Wi-Fi steering history, join refusals, and `ChangeUndone!` events | Works now |
| Scoped `ControllerTrust.Role` permissions and 90 s auto-rollback | Works now |
| 8 MB `dot1os-router` container for labs and digital twins | Works now |
| Remote diagnostics and bounded in-memory logs (#99) | Works now |
| Causal fault records (#152) | Planned (0.2.0) |
| Preflight dry-run commit checks ([0040](decisions/0040-the-gateway-is-built-for-ai-operators.md)) | Proposed (0.2.0) |
| Machine-readable JSON schema export from `crates/sdk` | Proposed (0.2.0) |
| External USP-to-MCP bridge and digital twin workflow | Proposed (0.2.0) |
| Optional local analytics as OCI apps ([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)) | Decided (0.2.0) |
