# 0019: An old MIPS router is on the bench

Status: Accepted
Date: 2026-12-28

## Context

[0002](0002-the-control-plane-is-new-and-written-in-rust.md) leaves MIPS out, because Rust has no ready-made
library for it. For a first start on real hardware we need something else from a router: a console to watch, and
no way to break it.

A Ubiquiti UniFi Security Gateway has both. It starts one file from a USB stick, its bootloader can load that
file over the network into memory, and it has a serial port. Its processor is a 64-bit MIPS that keeps numbers
the other way round from ARM and x86.

## Decision

- The USG is a **bench router**. dot1os runs on it so that we can see it start, and try things that could go
  wrong. It is not a router that we support, and 0002 stands for those.
- Its kernel has OpenWrt's configuration as it is. A chip's kernel is made small only when `chip.conf` says so,
  and never for a first start.
- `make mips` builds the program with Rust's library, and runs the unit tests as MIPS code. It is not part of
  every change. It is run before the USG is used.

## Consequences

- Mistakes with the order of bytes are found, which no other router we have would show.
- A chip that Rust does not test finds faults in Rust as well. The first one was in the numbers it uses for
  sockets. Its library is built with a newer `libc` until Rust has the fix.
- What works on the USG says nothing about another router's drivers, flash or bootloader.

## Alternatives

- **Start on the WHW03 V2 without a console.** If nothing came up, nobody could say why.
