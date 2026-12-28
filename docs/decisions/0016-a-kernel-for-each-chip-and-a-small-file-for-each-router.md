# 0016: A kernel for each chip, and a small file for each router

Status: Accepted
Date: 2026-12-28

## Context

Many routers share a few chips. OpenWrt's tree describes about a hundred with the IPQ40xx chips of our first
one. A kernel and a configuration for each router would mean a hundred copies of nearly the same thing.

We also need to know how dot1os does on a router's processor. A developer's machine is 7 to 80 times faster,
depending on the work, and hides every slow part.

## Decision

- **A chip family has a folder** in `image/chips`, with one kernel configuration for all its routers.
- **A router has one small file** in `image/routers`: its chip, the name of its device tree, its memory, and
  the room it has for an image. The device tree, which Linux already keeps for each board, says what is
  wired to what.
- **The same file says how fast it is.** `dot1os-speed` measures the work that dot1os does. It is run on the
  router and in the emulator, and the emulator is set to the nearest speed.
- **Whole images are tested at that speed**, with limits on time and memory. `small` is not a real router.
  It has half that speed and 64 MB, so that we notice before a cheap router does.
- **What we publish about speed is from a router or at a router's speed.** Times on a developer's machine are
  given only for building and testing.

## Consequences

- A router with a chip that is already here needs a file, a speed measurement, and a test on the real thing.
- A chip that is new needs a kernel configuration, and somebody who knows it.
- The kernel for a chip holds what any of its routers needs, which is a little more than each one does.
- The emulated speed steps by two, has one core, and knows nothing of slow memory, flash or radios. A nightly
  run on a real router stays in the plan.

## Alternatives

- **Limit the processor of a container.** It runs at full speed and is then stopped for the rest of each slice
  of time. The average is right and nothing else is.
- **A kernel for each router.** The smallest image, and a build and a set of advisories to follow for each.
