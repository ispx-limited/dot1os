# 0004: The control plane runs as an ordinary process

Status: Accepted
Date: 2026-12-28

## Context

The time between a change and its result sets the pace of everything. In seconds, people and AI
tools can try many small ideas. Starting a virtual machine or a router for each one takes minutes.

## Decision

The control plane must always start as an ordinary, unprivileged process on a developer's
machine, and in a container, with no virtual machine. It never assumes that it is the
first process, that it owns the network, or that a radio exists.

A change that breaks this does not merge.

## Consequences

- Hundreds of gateways can run at once on one machine, with the code a router runs.
- Rare faults can be caused on purpose: a service that hangs for ten seconds, a full disk,
  a clock set to 1970.
- Containers do not test drivers, start time or flash. Those need a virtual machine and
  real routers, and both stay in the plan.

## Alternatives

- **Virtual machines only.** Closer to a router, and too slow for every change.
- **A separate simulator.** Fast, but it tests the simulator and not the product.
