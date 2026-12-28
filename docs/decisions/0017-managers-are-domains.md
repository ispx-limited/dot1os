# 0017: Managers are domains

Status: Accepted
Date: 2026-12-28

## Context

[0008](0008-separate-managers-on-one-bus-in-one-executable.md) gives each feature a manager. It does not say
what a feature is. Without a rule, managers get named after whatever was written first.

## Decision

A manager is a domain: a job that somebody who runs a network would name. Each is a crate.

| Manager | Owns |
|---|---|
| `wan` | How the gateway reaches the provider: the port, VLANs, IPoE or PPPoE, and which connection is used |
| `lan` | The home network: its ports, bridges, VLANs and addresses |
| `dhcp` | DHCP, on both sides. `wan` and `lan` say what they need |
| `wifi` | Radios, networks and clients |
| `firewall` | Rules, NAT and forwarded ports |
| `device` | Identity, health, restarts and upgrades |
| `management` | USP, TR-069 and SSH |
| `apps` | Containers, and what each may do |

- **`wan` and `lan` become one manager, `network`.** [0023](0023-every-part-of-a-network-is-a-row.md) says why.
- **A domain may be more than one process.** What reads from the network runs apart from what has rights.
- **A manager exists when it does something.** The ones that do are in
  [the list of crates](../architecture.md#the-code).
- **VLANs and bridges belong to nobody.** `wan` and `lan` both build with them.

## Consequences

- Most changes stay inside one crate, and a name says where to look.
- `dhcp` serves two others, so what it offers them on the bus has to be clear and stable.

## Alternatives

- **A manager for each protocol or mechanism**, such as links, routes and addresses. Tidy for the code, and one
  change to the WAN then touches four of them.
- **DHCP inside `wan` and `lan`.** Each would have half of it.
