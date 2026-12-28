# 0012: Security is built in by rule

Status: Accepted
Date: 2026-12-28

## Context

A gateway sits between a home and the internet for ten years. In December 2026 OpenWrt fixed
[a flaw in its web server](https://github.com/openwrt/uhttpd/security/advisories/GHSA-788h-w5m4-j5xv)
that let anyone who could reach the web page run commands as root. The code dated from 2013. It
was a memory error, in a program that read from the network, answered before a login, and ran as
root.

Care does not prevent this. Good people wrote and read that code. Code written with AI will have
flaws too, and attackers use the same tools. What helps is a set of rules that a machine checks.

## Decision

- **No unsafe Rust.** The compiler refuses it in every crate. Where the kernel leaves no other
  way, it goes in one small crate that does nothing else, and each use says why it is sound.
- **No shell.** Nothing builds a command line from data. The few programs we must run are
  started directly, with their arguments as a list.
- **Least rights.** Nothing runs as root that can do without. A manager that reads from the
  network never does. Each manager sees only the paths it was granted.
- **Closed by default.** Nothing listens until the configuration asks for it, and nothing
  answers a request before a login except what the protocol demands.
- **Input is limited.** Everything read from outside has a maximum size, checked before memory is
  set aside for it.
- **Parsers are fuzzed.** Anything that reads from the network has a fuzz test, and a crash found
  that way becomes an ordinary test.
- **Fixes can reach the home.** Updates are signed and need no reboot unless the kernel changes.
  Every release lists what it is built from, so a new advisory can be matched to it by machine.

## Consequences

- Some libraries are ruled out, because of what they do inside. A dependency's own unsafe code
  counts, and is weighed when it is added.
- Work that needs root, such as setting addresses, sits in small managers that read nothing from
  the network.
- The kernel, hostapd and the C library are not Rust and follow their own rules. We track their
  advisories, which is work for as long as a gateway is in use.
- How a flaw is reported to us, and how fast we answer, must be written down before the first
  release.

## Alternatives

- **Review and good practice alone.** Needed as well. Alone, it let that flaw stand for 13 years.
- **Trust in the language.** Rust stops memory errors. It does not stop a wrong permission or a
  command built from user input.
