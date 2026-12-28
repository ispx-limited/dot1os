# 0005: Linux and its drivers stay

Status: Proposed
Date: 2026-12-28

## Context

A gateway needs drivers for its Wi-Fi, switch and packet acceleration hardware. They exist
for Linux, some only as a vendor's binary for one kernel version. A new kernel would start
with none.

## Decision

broadbandos runs on Linux. It uses the drivers that exist, hostapd for Wi-Fi, and
the kernel for routing and filtering. The control plane reaches all of it through one
hardware interface with simulated, Linux and chipset back ends.

## Consequences

- The kernel and hostapd bring their own licences and security fixes, which we must track
  for as long as a gateway is in use.
- A chipset back end may be closed. The interface must be good enough that nothing above
  it needs to know.
- Some vendors tie us to an old kernel. Supporting a router means accepting that or
  choosing another router.

## Alternatives

- **A new kernel in Rust.** Interesting, and years away from driving one Wi-Fi chip.
- **Replace hostapd.** Possible later. It is proven, and Wi-Fi security is a bad place to
  start.
