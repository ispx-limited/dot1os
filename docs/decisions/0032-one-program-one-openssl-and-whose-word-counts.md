# 0032: One program, one OpenSSL, and whose word counts

Status: Accepted
Date: 2026-12-29

## Context

The link to the controller has to be encrypted, and the gateway has to know that it is the controller. That takes TLS, and
[0025](0025-openssl-is-the-one-cryptography-library.md) says that OpenSSL does it. hostapd has a copy of it already, for WPA3. A second one hardly fits.

Measured on 29 December 2026 for a WHW03 V2, whose image had 0.5 MB left. The first number is what it adds to the image, packed as an image is, and the second what it adds
to memory, because the system runs from there:

| | Image | Memory |
|---|---|---|
| dot1os and hostapd in one file, with one OpenSSL | 0.25 MB | 0.45 MB |
| A program for TLS in C, in one file with hostapd | 0.25 MB | 0.47 MB |
| Rustls with ring, in dot1os, beside the OpenSSL of hostapd | 0.24 MB | 0.50 MB |
| A program for TLS of its own | 0.43 MB | 1.92 MB |
| OpenSSL in dot1os, and in hostapd | 0.47 MB | 1.93 MB |

A certificate also needs somebody whose word counts for it. [0020](0020-one-image-for-every-unit-and-each-proves-who-it-is.md) wants a file of the provider for that.
Some providers have a broker with an ordinary certificate, and should not have to add one.

## Decision

- **hostapd is linked into the program**, and starts as `dot1os hostapd`. It stays a process of its own, with the user and the rights that it had.
- **TLS is in one crate, `tls`**, on the `openssl` crate. The link to the controller uses it, and whatever calls out later will: reports, upgrades. Whoever
  uses it gets all of its rules.
- **TLS 1.2 and 1.3 only**, with forward secrecy. The name that was called has to be in the certificate. [The standards page](../standards.md#the-link-to-the-controller) has the rules.
- **The provider's address of the broker says whether it is TLS**: `mqtts://` is, and `mqtt://` is not. An address that says neither is not, as before. The gateway never
  goes from one to the other by itself, and where it is TLS no check of the certificate can be turned off. This too changes what 0020 says.
- **The provider's file of authorities counts alone.** With one, nobody else can vouch for the broker.
- **Without it, 14 public authorities count**, of Let's Encrypt, DigiCert, Amazon, Google and Sectigo. They are in
  `crates/tls/src/public.pem`, each with the reason and its checksum, and in the list of what an image holds. This changes what 0020 says.
- **The public ones count only for a name that the provider set.** Anybody can get a certificate of theirs for a name of their own. If a gateway ever hears from the network
  where its controller is, only the provider's file may vouch for it.
- **What the machine has of its own is never looked at.**
- **Without the time, the gateway calls all the same, after a minute.** Until then a certificate that seems to begin later is refused. After that only this one fault is
  forgiven, because the clock of such a gateway is behind. A certificate that has ended for a clock that is behind has ended. Once the time is
  known, the gateway hangs up and looks again.
- **TLS is in the process of `usp`.** Whoever broke into a process beside it could read and write what the controller says, which is as much.

## Consequences

- One copy of OpenSSL is to be followed and replaced. A flaw in it is one in the program, and an upgrade is a new image. That needs
  [signed upgrades](https://github.com/ispx-limited/dot1os/issues/91) before homes use it.
- To build for a router takes hostapd and OpenSSL, which `make image-parts` makes. To build and test on a computer takes the OpenSSL of that computer.
- A container has no hostapd to share with, so its program grew from 1.8 to 6.5 MB.
- Public authorities change. A gateway that is not upgraded for years may no longer believe a broker that uses one. A provider with an authority of its own does not have that.
- Whoever has the key of a certificate that has ended, and can keep the time from the gateway, can pose as the broker, unless it ended before the image was made or
  the last change was saved.
- A certificate that was taken back is not known to be (no OCSP and no lists). A provider gives short ones.

## Alternatives

- **Rustls.** As small, and in Rust. It would be a second library for the same thing, with C and assembly of its own in ring, because hostapd has no WPA3 without OpenSSL.
- **A shared library.** Then every program needs the loader of the C library as well. It was not measured.
- **TLS always, or unless a setting says no.** Which one a broker speaks is for the provider to know, and an address has a place for it.
- **To try TLS, and go on without it if that fails.** Whoever is on the way could make it fail.
- **The whole list of Mozilla.** 113 authorities, any of which could vouch for somebody else as the broker.
- **No public authority.** The safest, and every provider would have to run an authority or add a file.
- **To refuse until the time is known.** A gateway whose provider blocks NTP could never be managed.
