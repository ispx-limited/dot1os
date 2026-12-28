# 0008: One core process, with modules behind an SDK

Status: Proposed
Date: 2026-12-28

## Context

Many small services give isolation, but each one waits for others, and a slow one can hold
up the rest. One large program avoids that and can become hard to change or extend.

## Decision

There is one core process. Features are modules: separate Rust crates, built in, that meet
one interface from the SDK. A module declares its part of the configuration and what it
needs. The core decides the order, starts what it can at the same time, and never waits
for ever for any module.

Apps from others do not run in the core. They run in containers and use USP.

## Consequences

- Modules are chosen when the image is built. Adding one means a new image.
- A module can be written and tested with the SDK and the simulated back end alone.
- A crash in one module can take the core down. Traffic must keep flowing when it does,
  and the core must be back in under 2 seconds.
- The SDK is not stable until several modules have used it.

## Alternatives

- **A service per feature.** Better isolation, and the start order problems return.
- **Plugins loaded at run time.** Rust has no stable binary interface for them.
