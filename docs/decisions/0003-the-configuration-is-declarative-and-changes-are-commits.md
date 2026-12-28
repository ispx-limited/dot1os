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
- `commit confirmed` goes back by itself unless the change is confirmed in time.
- Every commit is kept with who made it and when, up to a limit, and can be restored.

NETCONF and YANG are not used. Providers manage gateways with USP and TR-069.

## Consequences

- USP and TR-069 change single parameters. One request from a controller is one commit, so
  they get the same guarantees.
- Modules must be able to work out the difference between two configurations and apply only
  that. This is more work than writing a file and restarting a service.
- Flash wears out, so commits are kept with care and never written for counters or status.
- Secrets in the history need the same protection as secrets in use.

## Alternatives

- **Nix itself.** Its package store is far too large for a gateway's flash.
- **Settings per service.** What most systems do, and the cause of the problem above.
