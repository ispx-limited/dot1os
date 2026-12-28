# Goals

What dot1os is trying to achieve, as numbers that can be checked. All of them are
targets. The first stage has been built, and what has been measured is below the table.

## Targets

| Goal | Target | How it is checked |
|---|---|---|
| Tools and source to build and test the control plane | under 3 GB on disk, Rust included | CI, on a clean machine |
| Change one manager and see its tests pass | under 10 seconds | CI |
| Start the control plane in a container, to visible in a controller | under 2 seconds | CI |
| Memory used by the control plane | under 32 MB | CI, and on a router |
| Restart of a router, to working internet and Wi-Fi | under 20 seconds on reference hardware | On a router, nightly |
| Restart of one manager after a crash | under 100 ms, with traffic still flowing | CI, and on a router |
| Install a release that does not change the kernel | under 10 seconds, with no reboot | CI, and on a router |
| A change that cuts the gateway off | undone without a visit | CI, in every run |

Measured on 28 December 2026, on a 24-core x86-64 machine with the control plane in a container.
It has three processes and very few features, so these numbers will grow:

| Goal | Measured |
|---|---|
| Tools and source, with the Rust toolchain and a full build | 2.3 GB |
| Change the largest manager and run its tests | 0.3 s |
| Start of the container, to known to a controller | 0.14 s |
| Memory for all processes | under 2 MB |
| Size of the image | 0.9 MB |

The start and the recovery from a crash are tests, and fail if they take over 2 seconds and 1
second.

## Restart time

A subscriber's first fix is to turn the router off and on. Every second of that is an
outage they are watching.

Twenty seconds is hard. The bootloader and the kernel use much of it before any of our
code runs, and on some routers we cannot change the bootloader. So the target is for
reference hardware, still to be chosen, and each supported router will list its own
measured time.

Radar rules also set a floor. On the 5 GHz channels shared with radar an access point
must listen for at least a minute before it transmits. A gateway will start on a channel
without that rule and move later if it should.

## Order of work

1. The control plane in a container: a small part of TR-181, commits, and USP. Done
   when a controller sees it within 2 seconds of starting.
2. WAN and LAN on real Linux networking, still in a container.
3. One router, with Wi-Fi.
4. The SDK, once two managers exist to show what it needs.
5. TR-069, app containers and firmware upgrades.

A stage starts when the one before it meets its targets.

## Not goals

- Every router. A few, well supported, come first.
- A web interface for the subscriber. The interfaces to build one come first.
- Matching every feature of the systems that exist.
