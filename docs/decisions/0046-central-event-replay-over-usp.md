# 0046: Central in-memory event replay over USP

Status: Proposed
Date: 2026-12-31

## Context

In dot1os, every manager sends typed TR-181 events through `Say::Event` in `core`, which forwards them to `usp` via `Hear::Event`. Right now those events are fire-and-forget. If a fault happens ten minutes before a subscriber calls support, or while a USP controller is disconnected, the events are gone unless the controller was online and subscribed at that moment.

Support desks and AI operators ([0040](0040-the-gateway-is-built-for-ai-operators.md)) need NETCONF-style event replay (RFC 5277) so they can inspect recent transitions after the fact, while keeping live delivery on standard TR-369 `Subscription.` streams ([0018](0018-usp-is-the-only-way-to-manage-a-gateway.md)). At the same time, writing steady-state events to raw flash would wear it out on noisy lines, and one flapping source must not evict earlier faults from other domains.

## Decision

Add a central in-memory event replay buffer in `core`, exposed as a read-only USP command `Device.LocalAgent.X_ISPX-CO_ReplayEvents()` (#208), queued to be built after causal typed diagnostic state and events (#152).

- **Strictly in RAM, owned by `core`.** Keep the replay ring in memory so normal event capture never writes to flash. Holding it in `core` lets it survive `usp` restarts and broker disconnects without each manager maintaining its own buffer. A full gateway reboot clears the ring; any last-reboot reason stays separate from steady-state event capture.
- **Bounded memory, per-source quotas, and repeat collapsing.** Enforce a hard global cap plus per-source quotas matching the bounded ring pattern used in `diag` logs. Repeated identical events within a window collapse in place by incrementing `Count` and updating `LastTime`, so one noisy Wi-Fi client cannot evict a PPPoE drop from minutes earlier.
- **Sequence numbers and buffer creation time.** Assign each buffered event a monotonic sequence number and record `BufferStart` (oldest retained timestamp or when the buffer began, matching RFC 5277 `replayLogCreationTime`). Callers can tell immediately whether the ring rolled over or the gateway rebooted, and can stitch replayed events seamlessly into a live `Subscription.` stream by deduplicating the brief overlap.
- **Reuse TR-369 filtering and role permissions.** `X_ISPX-CO_ReplayEvents(Since, Until, ReferenceList)` reuses `covers()` prefix matching from `usp`: leave `ReferenceList` empty (or pass `Device.`) to replay every domain, or pass prefixes such as `Device.WiFi.` or `Device.PPP.` to replay only specific domains. Every replayed event passes the calling controller's `ControllerTrust.Role` `Notify` permission check ([0035](0035-what-a-controller-may-do-is-in-its-roles.md)).
- **No secrets or subscriber traffic.** Typed events follow [0011](0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md) and never carry passwords or browsing activity.
- **Live streaming stays standard TR-369.** Real-time event delivery continues through `Device.LocalAgent.Subscription.` with no second streaming protocol.

## Consequences

- Support tools, Herder, and AI operators can replay events from before a call or across a controller outage with zero flash writes.
- Individual managers need no replay logic; emitting standard TR-181 events via `Say::Event` feeds both live subscriptions and the replay ring from one place.
- Callers choose all events or specific subtrees using the same `ReferenceList` syntax as live subscriptions.
- A full power cycle clears the RAM ring, which matches NETCONF router behavior and protects flash longevity.
- Adding the ring and command adds a small fixed memory cap and modest code in `core` and `usp`, checked against the ARMv7 binary size limit.

## Alternatives

- **Persist events to raw flash.** Wears out CPE flash on noisy lines and adds write-path latency for routine transitions.
- **Replay via `Subscription.` start-time parameters.** `Device.LocalAgent.Subscription.` rows are persisted configuration, so every ad-hoc support replay query would cause a flash commit unless ephemeral subscriptions were added.
- **Per-manager replay buffers.** Duplicates ring, quota, and collapse logic across every manager and loses a manager's history when that process restarts.
- **Build a second live event stream outside TR-369.** Duplicates filtering, role checks, and delivery already handled by `Subscription.` and breaks [0018](0018-usp-is-the-only-way-to-manage-a-gateway.md).
