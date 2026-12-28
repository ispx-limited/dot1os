# 0023: Every part of a network is a row in a table

Status: Accepted
Date: 2026-12-28

## Context

We built what the first test needed: one port to the provider, one network at home, one range of addresses. Real gateways
have more of each. A provider sends internet, voice and television on VLANs of their own, over one fibre. A home has a
main network and one for guests, and a small business has more. A port can carry several of these at once.

TR-181, which is our data model ([0006](0006-tr-181-is-the-data-model.md)), has no single WAN and no single LAN. It has
tables of ports, VLANs, bridges and IP interfaces, and each row says which rows it stands on.

[0017](0017-managers-are-domains.md) gave the WAN and the LAN a manager each. With VLANs both would have to change the same
port and the same tables.

## Decision

**There is never one of anything.** Ports, VLANs, bridges, networks, addresses, ranges, connections to a provider, zones of
the firewall, Wi-Fi names and controllers are rows. Code goes through them, and never asks for the first or the second.

- **Rows stand on rows.** A network at home is an IP interface on a bridge, whose ports are sockets, VLANs on sockets, and
  Wi-Fi names. A connection to the provider is an IP interface on a socket or on a VLAN. `LowerLayers` and `Interface` say
  what is on what, as in TR-181.
- **One manager, `network`, has the ports, VLANs, bridges, IP interfaces, addresses and routes.** It takes the place of
  `wan` and `lan`, and changes that part of 0017. `dhcp`, `firewall` and `wifi` stay what they are.
- **WAN, LAN and guest are what a network is for, and not what it is.** That is a property of a network. The firewall and
  the DHCP servers act on it.
- **The firewall works between networks.** Each pair is allowed or not. At first, a network that faces a provider starts
  nothing, a home network may reach the provider, and home networks do not reach each other until somebody says so.
- **Each network has its own DHCP servers and ranges**, as many as it needs, with their own options.
- **It is all configuration.** A commit adds, changes and deletes rows, and a commit that leaves a row standing on nothing
  is refused as a whole. The first rows come from the description of the model
  ([0022](0022-a-model-is-a-description-that-its-maker-owns.md)).
- **IPv4 and IPv6 are both addresses of a network**, and neither is an extra.
- **Tests use two or more of everything.** A test with one of a thing does not show that two work.

## Consequences

- `DOT1OS_WAN`, `DOT1OS_LAN` and the settings beside them go when the tables are there. They are a step on the way.
- Settings have to be saved on a router first. Until then a commit is lost at a restart.
- The process with the right to change ports is one and not two. It still reads nothing from the network.
- `network` has to work out the difference between two sets of rows, and change only that. A change to the guest network
  must not interrupt the main one.
- A simple home is still a few rows, and nobody has to see the rest.

## Alternatives

- **Keep `wan` and `lan`, and let them share.** Two owners for one port with VLANs on it, or a third manager between them.
- **One home network now, and more later.** What we did twice. Each time the next feature stood on the assumption.
- **A model of our own, simpler than TR-181.** A provider's controller speaks TR-181, so we would translate both ways.
