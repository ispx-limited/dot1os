# 0015: The kernel is OpenWrt's source in our own shape

Status: Accepted
Date: 2026-12-28

## Context

dot1os needs Linux, with drivers for the routers it supports. OpenWrt keeps current kernels running on
hundreds of routers, and its patches for them are tested by many people every day. That work is excellent,
and we should build on it and not repeat it.

What we need from a kernel is narrower: one router, no file system on flash, no loadable modules.

## Decision

- **The source** is a release from kernel.org with OpenWrt's patches for the chip, both named by exact
  version and checked by hash. We move when OpenWrt does.
- **The configuration** is ours. It starts from OpenWrt's for the chip and turns off what no part of
  dot1os uses. The build fails if the kernel does not take a setting that we asked for.
- **No modules.** Everything needed is built in, so nobody can add code to a kernel that is running.
- **It is built apart** ([0009](0009-the-build-stays-small.md)), in a container that keeps its build tree.
  Putting a new dot1os inside is a link of about ten seconds.
- **The whole system is inside the kernel's file** and runs from memory. A router starts one file.
- **dot1os is the first program.** There is no other init, no service manager and no script.
- **SSH and a shell are extra.** Dropbear and BusyBox go into an image only when it is packed with a key
  to log in with. They are the only other programs, and take a quarter of a megabyte each.
- **An emulated router runs the same system** on the same source, and is tested on every change.

## Consequences

- Fixes for the kernel reach us through two projects. We follow the advisories of both.
- Configuration changes are lost at a restart until there is a safe place on flash for them.
- The emulated router has a different network port, clock and watchdog. It shows that the system is right,
  not that it starts on a given router.
- A few of OpenWrt's patches assume modules or a file system on flash. They are left out by name.
- What we fix in OpenWrt's patches goes back to OpenWrt.

## Alternatives

- **OpenWrt's finished kernel, from its image builder.** No build at all. It has everything for every use,
  and a file system cannot be put inside it, which is how this image avoids writing to flash.
- **The kernel as released, without patches.** Simplest to follow. The Ethernet switch in the first router
  is not supported there.
- **Another init and OpenWrt's userspace.** Quick, and then dot1os would be an app on another system.
