# Ubiquiti UniFi Security Gateway

64-bit big-endian MIPS (`octeon`), two 500 MHz cores. Bench-only endianness and alternate-architecture regression guard ([0019](../decisions/0019-an-old-mips-router-is-on-the-bench.md)).

Back to [routers](../routers.md) and [goals](../goals.md#measured).

## What works

- Start, management, and the first LAN port.
- Earlier measurement as the whole system (before NAT, firewall, and Wi-Fi): 8.6 s from kernel start to managed (most of it waiting for the network port), 18 MB RAM in use.

## Missing or not tried

- The second LAN port has not been tried.
- NAT is on, and has not been benchmarked.
