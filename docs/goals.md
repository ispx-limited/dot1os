# Goals

What a gateway should feel like, as numbers that can be checked.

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

## Measured

On 28 December 2026, on a 24-core x86-64 machine. It has few
features, so these numbers will grow. The targets are what they must stay under.

| Goal | Measured | How |
|---|---|---|
| Emulated router switched on, to known to a controller | 1.03 s | The whole image, 32-bit ARM in QEMU, with DHCP. No bootloader. One start, by the controller's clock |
| Size of that image, with SSH and a shell | 2.2 MB | 2.6 MB with the kernel for a WHW03 V2 |
| Memory in use in that router, kernel included | 7 MB | `free` |
| Start of the container, to known to a controller | 0.10 to 0.12 s | Five starts, by the controller's clock. 0.14 s the first time ever |
| Fresh clone, to every test passed | 3 s | `git clone`, then `make test`, with Rust and its packages already downloaded |
| Change the largest manager and run its tests | 0.3 s | `cargo test -p dot1os-usp` |
| Memory for all processes | under 2 MB | The kernel's own count, with shared memory shared out |
| Size of the container image | 1.13 MB | `docker images` |
| Tools and source, with Rust and a full build | 2.3 GB | `du` |

On a WHW03 V2 home router, all processes together used 1 MB.

The test that kills two managers, waits for them and then restarts the whole gateway takes 0.06 s.
The start and the recovery from a crash are tests, and fail over 2 seconds and 1 second.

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

In [the plan](plan.md).

## Not goals

- Every router. A few, well supported, come first.
- A web interface for the subscriber. The interfaces to build one come first.
- Every feature on the first day.
