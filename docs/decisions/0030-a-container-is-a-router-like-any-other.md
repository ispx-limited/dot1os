# 0030: A container is a router like any other

Status: Accepted
Date: 2026-12-29

## Context

PPPoE, DHCP, IPv6 and the firewall are our program and the network of Linux. None of that needs a router on the bench. A container has the
same network, starts in a second, and can stand in a lab with providers, switches and computers of others, such as in
[containerlab](https://containerlab.dev). Until now a container had the control plane alone, and was no router.

A container differs from a router. Its ports are made by whoever runs it, some of them come after the start, and one belongs to the lab and
not to the router. It is tempting to teach dot1os words for these.

## Decision

- **dot1os runs in a container as a whole router**, with the same program, managers and data model as on a real one.
- **dot1os does not know that it is in a container.** There is no setting, no state and no code for it. A word that no real gateway has does not
  go into the program or the data model.
- **What a real gateway needs as well is done there, in general.** A port is a port, whatever it is made of, and may come later. One that no row
  uses is left alone.
- **What only a container needs is in the script that starts it**, `image/container/start.sh`, as a bootloader is outside of dot1os on a router.
- **Protocols are tried in labs first**, and on a real router for what only that shows: its speed, its drivers, its flash and its radios.

## Consequences

- The kernel is that of the machine. Our own kernel, the start, memory, flash and upgrades are tested in emulated routers, as before.
- A container needs the right to change its own network, and so it is for labs.
- There is no Wi-Fi in it yet.

## Alternatives

- **A setting for the port of the lab, and one that allows virtual ports.** That was the first try. It put two things into the network manager that
  no gateway has.
- **Only the emulated routers.** They stay. They are slower, and cannot be put beside others in a lab.
- **A real router for each test.** It is one, on one desk, and one test at a time.
