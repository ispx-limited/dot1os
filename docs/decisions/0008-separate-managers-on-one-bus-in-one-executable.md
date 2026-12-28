# 0008: Separate managers, on one bus, in one executable

Status: Proposed
Date: 2026-12-28

## Context

Gateway systems split the work between managers: one for the WAN, one for Wi-Fi, one for
the firewall. That is a good shape. Each can be written, tested, restarted and understood
alone. What goes wrong is how they meet. One asks another a question and waits, the other is
busy, and the gateway takes minutes to start or a feature never does.

We expected separate processes to cost too much memory and start time, so we measured it.
Twelve pretend managers with the same code were run three ways on a home router with a
32-bit ARM processor. Values are the median of seven runs. Each
manager alone is about 0.5 MB, and all twelve in one executable are 2.8 MB:

| | Threads in one process | Processes, one shared executable | Processes, one executable each |
|---|---|---|---|
| Start all twelve | 14.4 ms | 18.8 ms | 20.5 ms |
| Bus, there and back | 99 us | 106 us | 182 us |
| Memory for all | 2.7 MB | 2.9 MB | 5.0 MB |
| Crash and restart one | 19.4 ms, and all twelve stop | 4.4 ms | 3.9 ms |

Compile times on a 24-core x86-64 machine, after a change to one manager:

| | That manager alone | One executable with all twelve |
|---|---|---|
| Development build | 0.33 s | 0.38 s |
| Release build | 4.4 s | 20.7 s |

## Decision

Each feature is a manager in a process of its own. Managers talk only over one internal
bus. On a router they are shipped as one executable that takes the name of the manager to
run, so they share their code in memory.

The rules for the bus matter more than the split:

- **Nobody waits.** A manager publishes its state and listens for what it needs. There is no
  call that blocks on another manager.
- **Order does not matter.** All managers start at once. One that lacks something does what
  it can and finishes when it arrives.
- **The last state is kept.** A manager that restarts is told how things are now, and carries
  on.
- **The core owns the configuration.** It holds the commits and the TR-181 tree, and gives
  each manager its part. A manager answers for the paths it registers. USP and TR-069 are
  managers too, with no special access.

An app or a vendor's module that is not ours can join as its own executable, with only the
paths it is granted.

## Consequences

- A crash stops one feature for milliseconds and not the gateway.
- Each manager runs with only the rights it needs. The one that parses data from the internet
  need not be root.
- A developer runs one manager against a simulated bus, and rebuilds only that.
- An update replaces one small file and restarts the managers that changed. Most releases
  should need no reboot. How that is signed and undone needs its own record.
- Release builds are slower than for one manager alone. They belong in CI.
- The bus messages are an interface. They need versions and tests from the start.
- The pretend managers are smaller than real ones. The measurement is repeated when three
  real ones exist, and this record is reopened if the picture changes.

## Alternatives

- **One process with everything built in.** What we proposed first. It saves 0.2 MB, and one
  fault stops everything.
- **One executable for each manager.** The simplest to update one at a time, for 2 MB more
  memory and about twice the flash.
- **An existing bus, such as D-Bus or ubus.** Known and supported. Neither keeps the last
  state for a late starter, which is the property this design rests on. Worth another look
  when the messages are designed.
