# 0002: The control plane is new, and written in Rust

Status: Accepted
Date: 2026-12-28

## Context

A gateway faces the internet all day, runs for ten years and parses data from strangers.
It has little memory and flash. Existing gateway systems do most of their work in C and
shell script, across many services that depend on each other to start.

## Decision

The control plane is written from scratch in Rust: configuration, data model, management
protocols, and the logic for each feature. It is not a fork.

Rust was chosen for memory safety without a garbage collector, a build that is one tool,
and a compiler that rejects many mistakes before a test runs. The last one matters most
when AI writes much of the code. It was not chosen for speed or size, where good C is as
good.

## Consequences

- Years of fixes in the existing systems are not inherited. We will meet some of the same
  bugs again.
- 32-bit MIPS gateways are out, because stable Rust does not ship a standard library for
  them. The targets are 32-bit and 64-bit ARM, and x86-64 for development.
- Binary size needs watching. CI will hold a limit.

## Alternatives

- **Extend an existing gateway system.** The fastest way to a product, and it keeps the
  build and the test loop this project exists to replace.
- **Go.** Productive, but its runtime costs memory that small gateways do not have.
- **C.** Small and well known, and the source of the memory faults we want to rule out.
