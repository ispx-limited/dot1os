# 0029: The way to the provider is ours, and follows the RFCs

Status: Accepted
Date: 2026-12-28

## Context

Everything a gateway does rests on its connection to the provider. Half of the providers we build for use PPPoE and half use DHCP, and both
need DHCPv6 for IPv6. A fault here is an outage, and the provider cannot reach the gateway to mend it.

Most gateways put this together from programs that others wrote, such as pppd, udhcpc and odhcp6c, with scripts between them. The RFCs are
long, and what is left out shows only with some providers: renewals that go to everybody, a prefix that changed and is still announced
at home, a client that asks without end when it is refused. Our own first DHCP client had such faults too. It never asked its own server for
more time, did not listen to when it should, and could not use a router outside its mask.

## Decision

- **PPPoE, DHCP and DHCPv6 clients are written here**, in Rust, as managers like the rest.
- **An RFC is read before its code is written, and it is the newest one.** For DHCPv6 that is RFC 9915, which took the place of 8415.
- **[The standards page](../standards.md) lists each of them**, and every point where we do something else, with the reason. A MUST is done. A
  SHOULD that is not done is on that page.
- **What a client does is worked out apart from sockets and clocks**, so that a test can go through a lease of a week in no time.
- **Each is tested against a server that others wrote**, in `make image-test`. A test against our own server shows only that we
  make the same mistake twice.
- **PPPoE and DHCP are equals.** Each gives an IP interface, and what stands on it does not see the difference.
- **What reads from the network has no right to change it**, as now. It says what it learned on the bus. The kernel gives a PPPoE
  session only to somebody with that right, so a process that hears nothing from the network fetches it.
- **The kernel carries the traffic of PPPoE.** Through a program of ours it would take most of a small processor. That needs a few calls
  that Rust cannot check, and they are in a crate of their own.

## Consequences

- It is more work than to start a program that exists, and faults in it are ours to find.
- It is small, and shares the bus, the tests and the fuzzing with everything else.
- A provider whose server breaks the RFCs may need an exception. It goes on the standards page, or is a setting.
- The tools for the tests hold servers of others. They are never in an image.

## Alternatives

- **pppd, udhcpc and odhcp6c.** They have worked in many homes for years, and are the ones to compare with. They bring scripts, their
  own state and configuration, and root. A change of one setting often means a restart of the program, and of the connection.
- **systemd-networkd or NetworkManager.** Each is larger than all of dot1os, and wants to own the network.
- **Only DHCP first.** Half of the providers could not use the gateway.
