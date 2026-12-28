# 0009: The build stays small

Status: Accepted
Date: 2026-12-28

## Context

Building an operating system usually means building a compiler, a C library, a kernel and
hundreds of packages first. That can take tens to hundreds of gigabytes and hours, for a
change of one line. It keeps new contributors out, and it is a poor fit for AI tools that
start from a clean machine each time.

## Decision

Work on the control plane needs git and a Rust toolchain. It takes under 3 GB on disk in
all, and CI fails when it grows past that.

The kernel, bootloader and C programs are built apart, rarely, and published with a
version, a checksum and the recipe. Making an image downloads them, adds the control
plane and packs the result. Only someone changing the kernel builds the kernel.

## Consequences

- Published parts must be reproducible and signed, or this trades build time for trust.
- The source and recipe for each part are published with it, as their licences require.
- A dependency has a cost in size and build time, and a pull request that adds one says
  what it is.
- Publishing the parts is work, and someone must keep them up to date with fixes.

## Alternatives

- **Yocto or Buildroot for everything.** Proven, and the weight this decision is about.
- **OpenWrt's image builder.** Close to this idea. It may supply the first kernels and
  drivers, and that is still open.
- **Nix for everything.** Exact, repeatable builds, but every contributor would need Nix and
  its store. It is a good candidate for the parts built apart, where only the few people who
  change them would need it. That is still open.
