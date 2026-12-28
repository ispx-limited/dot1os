# 0007: Provider and subscriber settings are separate layers

Status: Accepted
Date: 2026-12-28

## Context

The provider and the subscriber both change the same box. The provider sets how it
connects. The subscriber names their Wi-Fi. If the provider then sends a full
configuration, the subscriber's choice must survive.

## Decision

The configuration is built from layers: the defaults, the provider's settings and the
subscriber's settings. For each setting the provider says whether the subscriber may
change it. If they may, theirs wins. If not, it is refused with a reason.

The gateway can always show which layer a value came from.

This settles who wins when two people set the same thing. It is not a security boundary: a
subscriber with root can change anything ([0010](0010-the-subscriber-can-have-root.md)).

## Consequences

- A provider can replace its whole layer without reading the gateway first.
- A factory reset clears the subscriber's layer and keeps what is needed to connect.
- USP and TR-069 have no idea of layers. Which one a controller writes to needs a rule,
  and it is not settled.

## Alternatives

- **The last write wins.** Simple, and subscribers lose their settings.
- **The controller remembers.** It makes every controller solve it, each in its own way.
