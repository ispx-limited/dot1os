# 0003: The configuration is declarative, and changes are commits

Status: Accepted
Date: 2026-12-28

## Context

Gateways are managed from far away. A bad change to the WAN cuts the provider off from
the box it needs to fix, and an engineer has to visit. Settings held by many services can
also be left half changed.

Network equipment solved this long ago with candidate configurations, commits and
automatic rollback. NixOS shows the same idea for a whole operating system.

## Decision

One configuration describes everything the gateway should do. A change goes through the
same steps whoever makes it: edit a candidate, compare, check, commit.

- A commit applies as a whole or not at all.
- A change that cuts the gateway off from its controller is undone by the gateway itself. Reaching the
  controller again is what confirms it. Nobody has to say so, because USP and TR-069 have no way to.
- Every commit is kept with who made it and when, up to a limit. That is a record of what
  happened. Going back to an old one is left until somebody needs it.

NETCONF and YANG are not used. Providers manage gateways with USP and TR-069.

## Consequences

- USP and TR-069 change single parameters. One request from a controller is one commit, so
  they get the same guarantees.
- Managers must be able to work out the difference between two configurations and apply only
  that. This is more work than writing a file and restarting a service.
- Flash wears out, so commits are kept with care and never written for counters or status.
- Secrets in the history need the same protection as secrets in use.

## Alternatives

- **NixOS on the gateway.** The closest idea to this one: the system is built from one
  configuration, and an earlier one can be restored. But it builds a new system for each
  change. A provider changing a Wi-Fi channel over USP needs an answer in a second, from a
  box with little flash and no compiler. We take the idea and apply it to a running system.
- **[Liminix](https://www.liminix.org/doc/).** Nix used to build a small system for home
  routers. It shows the approach can work on this hardware. Its services are defined on a
  build machine and [cannot be changed while the router runs](https://github.com/telent/liminix/blob/main/doc/admin.adoc),
  and ours must be.
- **Settings per service.** What most systems do, and the cause of the problem above.
