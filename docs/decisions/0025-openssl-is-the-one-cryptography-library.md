# 0025: OpenSSL is the one cryptography library

Status: Proposed
Date: 2026-12-28

## Context

WPA3 needs elliptic curves, and what hostapd has built in does not have them. The link to the controller will need TLS.
[0013](0013-an-image-holds-only-what-its-router-needs.md) allows one library for both.

hostapd 2.12 does WPA3 with two: OpenSSL and wolfSSL. OpenSSL has the Apache 2.0 licence, as dot1os does. wolfSSL has the
GPL or a licence to buy, and a maker who ships dot1os would have to choose one of them.

## Decision

- **OpenSSL, from the release with long support.** That is 3.5, which is looked after until 2030.
- **Only the parts that are used are built.** Old ciphers, old versions of TLS and the command line tools are left out.
- **It is linked into the program that needs it**, and not a file of its own.
- **TLS to the controller uses it too**, when that comes.

## Consequences

- hostapd with it is 2.2 MB, and 1.1 MB once packed. With WPA2 only and no library it was 0.7 MB.
- An image for a WHW03 V2, with the firmware of two radios, takes 5.6 MB of the 6 MB that it may.
- When two programs use it, there are two copies. If that costs more than a shared file would, it becomes one.
- Flaws in OpenSSL are found and published often, so an image has to be easy to replace.

## Alternatives

- **wolfSSL.** Its licence is the reason against it. Its size was not measured.
- **What hostapd has built in.** It has no WPA3.
- **Write our own.** No.
- **The newest OpenSSL.** Version 4 is looked after for a shorter time, and nothing here needs what is new in it.
