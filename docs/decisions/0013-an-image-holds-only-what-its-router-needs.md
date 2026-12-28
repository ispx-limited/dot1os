# 0013: An image holds only what its router needs

Status: Accepted
Date: 2026-12-28

## Context

A gateway system is often built from one long list of features that every router gets. We built an
existing open source one for a home router and counted: 700 packages, 130 of them kernel modules, and
130 MB unpacked. It had GPS tools, a barometer service, smart card support, and services for fibre and
powerline ports. The router has none of those.

Each extra takes flash, may take memory and start time, and has flaws that somebody must follow. Nobody
adds them on purpose. They arrive in a list and nobody takes them out.

## Decision

- **Nothing is in by default.** Each router has one file that says what hardware it has. The image holds
  what that hardware and the chosen features need.
- **Everything has a reason.** Each outside part says, where it is listed, what needs it. When nothing
  does, it goes.
- **One of each.** One TLS library, one DHCP client, one way to log.
- **Chipset code stays in its own place.** It lives in crates named `chipset-*`. No other crate names a
  chipset vendor, and an image holds only the ones its router needs.
- **There are limits.** Size, memory and start time each have one. A change that goes over it fails.
  Raising a limit is a change of its own, with a reason.
- **An image lists its contents**, with versions, so a new advisory can be matched to it by machine.
- **No unused code.** Nothing is kept for later, and nothing is left in but switched off.

`make lint` and `make arm` check the reasons, the vendor names, unused code and the size of the program.
The checks on an image come with the first image.

## Consequences

- Adding a router means describing it, and not picking from a list.
- Two routers have two images, even when they are nearly the same.
- A provider that wants an extra adds it to its own build, or runs it as an app.

## Alternatives

- **One image for all.** Simpler to test, and every router carries the needs of every other.
- **Leave it out by hand.** It works until the next person adds a feature.
