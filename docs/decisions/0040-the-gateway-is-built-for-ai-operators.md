# 0040: The gateway is built for AI operators

Status: Accepted
Date: 2026-12-29

## Context

Internet providers spend much of their support budget finding out why a home is offline or slow.
Today that work usually means a person opens a gateway's shell, runs commands, copies pages of text
into a ticket or a chat with a language model, and waits for someone to parse it. That is slow, uses
many tokens, and often leaks more about a home than the problem needs.

Giving an AI agent direct shell access is not the answer either. A shell exposes unstructured text,
bypasses the data model, skips validation, has no scoped permissions, and can leave a gateway cut
off with no way back.

dot1os already has the hard parts needed to do this properly:

- One typed TR-181 data model inside the gateway ([0006](0006-tr-181-is-the-data-model.md)).
- Declarative configuration where every change is an atomic commit ([0003](0003-the-configuration-is-declarative-and-changes-are-commits.md)) checked by its owning managers before it applies.
- Scoped controller roles down to a single parameter or command ([0035](0035-what-a-controller-may-do-is-in-its-roles.md)).
- Automatic rollback in about 90 seconds if a change cuts the gateway off from its controller.
- An 8 MB container image that runs the same control plane as a real router ([0030](0030-a-container-is-a-router-like-any-other.md)).

Running a language model on the gateway itself would break our memory and flash targets and make
the control plane unpredictable. And traffic privacy ([0011](0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md))
still holds: troubleshooting must expose causes, not a family's browsing history.

## Decision

The gateway stays small, deterministic, and free of language models. Instead, we add four primitives
so that AI agents outside the gateway can inspect, test, and fix dot1os safely over USP, with far
fewer tokens and no shell scraping.

### 1. Causal, typed diagnostic state and events

Extend the pattern already used for Wi-Fi (`SteeringHistory`, join refusal codes, `X_ISPX-CO_Steered!`)
and rollback (`X_ISPX-CO_ChangeUndone!`) across the rest of the gateway:

- **WAN and IPv6:** state transitions with exact causes, such as DHCP or PPPoE refusal reasons,
  timeout counts, and prefix changes or expirations.
- **DNS and forwarding:** upstream failure rates, timeouts, and dropped-packet reasons once the DNS
  server and diagnostics are in place.
- **Structured fault records:** bounded, in-memory records per manager with timestamp, severity,
  manager name, and a typed code (building on remote diagnostics and logs, issue #99). Repeated
  faults collapse by count and timestamp so one noisy error cannot evict everything else. Secrets
  and subscriber activity are never recorded.

An external agent reads structured cause and effect over USP instead of parsing raw log files.

### 2. Preflight (dry-run) commit validation

Add a check-only commit path in `core` and `usp`, exposed as `Device.LocalAgent.X_ISPX-CO_Validate()`
(#150), that validates a proposed multi-row change without applying or saving it. It runs:

- Schema, type, range, and reference checks in `core`.
- Every owning manager's `Check` hook, with the same two-second limit as a real commit.

It returns either that the change is valid, along with which managers own it and whether applying it
would start a reachability trial, or the exact list of refusals with path and reason. Nothing is
written to flash and no traffic is disturbed.

### 3. Machine-readable model schema export

Because `crates/sdk` already holds every TR-181 object, range, enum, key, command, and event
([0026](0026-everything-is-built-with-the-sdk.md)), `make docs` generates a compact JSON schema at
`docs/schema.json` (#151) alongside the markdown reference, checked by `scripts/check.py`. External
agents and third-party controllers load the exact contract once instead of guessing paths or
discovering rules through failed requests.

### 4. External USP-to-MCP bridge and digital twin workflow

Outside the gateway image, in a separate repository outside the gateway Cargo workspace (#153), ship
a companion USP-to-MCP bridge that connects as an ordinary USP controller (or through the
provider's existing controller) with its own `ControllerTrust.Role`. A provider can grant a support
agent read access to diagnostics and state, permission to run safe commands such as
`NeighboringWiFiDiagnostic()`, and narrow write access to Wi-Fi or LAN settings, while denying
`Device.LocalAgent.Controller.`, `Device.LocalAgent.ControllerTrust.`, and
`Device.DeviceInfo.X_ISPX-CO_ImageKey.`.

Before applying a risky change to a real home, an agent can:

1. Pull a sanitized TR-181 snapshot (secrets removed) from the gateway.
2. Start a matching `dot1os-router` container in containerlab.
3. Apply the candidate change in the twin and verify it against simulated client traffic.
4. Commit the verified change to the real gateway, where preflight checks and 90-second automatic
   rollback still protect the line.

## Consequences

- No language model runs on the router, so memory, flash, and boot time stay unchanged.
- Support triage reads compact, typed TR-181 state instead of pasting raw command output, cutting
  token use and guesswork.
- Safety does not depend on trusting the prompt or the model. Roles, `Check` hooks, preflight
  validation, and automatic rollback are enforced by the gateway itself.
- The bridge stays outside the firmware image and speaks USP ([0018](0018-usp-is-the-only-way-to-manage-a-gateway.md)),
  so operators can keep their existing controllers and mix dot1os with other gateways.
- Building this depends on remote diagnostics and logs (#99), the DNS server (#96), and keeping
  secret values out of snapshots and logs (#93).
- Any optional on-device anomaly detection or RF advice runs separately as a sandboxed OCI app
  ([0039](0039-an-app-is-a-row-and-its-container-is-ours.md)) under the same visibility rules
  ([0011](0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md)).

## Alternatives

- **Run a language model on the gateway.** It would consume hundreds of megabytes of memory and
  flash, slow boot times, and make a critical network device non-deterministic.
- **Give an AI agent SSH access.** Shell output is verbose and unstructured, wastes tokens, bypasses
  atomic commits and role checks, and increases the risk of locking a subscriber out.
- **Invent a separate AI management protocol.** That would split tooling, duplicate security rules,
  and go against [0018](0018-usp-is-the-only-way-to-manage-a-gateway.md).
- **Build custom debugging hooks only inside our own controller.** Keeping the contract in TR-181,
  USP, and a small open MCP bridge lets any provider or open-source tool use it.
