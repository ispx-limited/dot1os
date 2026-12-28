# 0011: The gateway does not watch the subscriber

Status: Accepted
Date: 2026-12-28

## Context

A gateway sees every device in a home and everything those devices talk to. The same access
that finds a Wi-Fi fault can record how a family lives.

## Decision

dot1os reports what is needed to run the service: is the line up, is the Wi-Fi good, is the
gateway healthy. It has no feature that records or reports what subscribers do: no sites
visited, no DNS lookups, no contents of traffic.

The subscriber can see everything the gateway reports, to whom, in words they can follow.

## Consequences

- The controller gets what the standards define and the provider asks for. Some of that is
  personal, such as the names of devices in the home. It is off until asked for, and shown to
  the subscriber when on.
- A module that wants new data says what it is for, and that is reviewed.
- Some faults will be harder to find. That is the price.
- The code is open and a provider can change it. We cannot stop that, and we will not ship
  it.

## Alternatives

- **Collect it and protect it.** Data that does not exist cannot leak, be sold or be
  demanded.
- **Leave it to each provider.** Then the default would be whatever is easiest.
