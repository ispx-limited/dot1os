# 0045: A local operator CLI over a root-only TR-369 socket

Status: Accepted
Date: 2026-12-31

## Context

dot1os manages gateways over USP and nothing else ([0018](0018-usp-is-the-only-way-to-manage-a-gateway.md)), with root access left open for providers and makers to enable explicitly ([0010](0010-root-is-not-locked-behind-a-vendor.md), [0012](0012-security-is-built-in-by-rule.md)).

During lab bring-up and field troubleshooting, there are moments when no USP controller is configured or the ACS is unreachable. Without a local TR-369 entry point, changing a single setting such as a Wi-Fi channel requires editing `config.json` and restarting `core`, bypassing schema checks, manager `Check` hooks, and live apply paths like `CHAN_SWITCH`. Bring-up helpers (`parts`, `slot`, `/bin/diag-capture`, `/bin/diag-leds`, and dynamic `netconsole`) are also scattered across separate commands and scripts.

## Decision

- **Root-only local TR-369 socket.** Add an optional Unix Domain Socket at `/run/dot1os/local.sock` (mode `0600`, root only), reusing the existing TR-369 UDS MTP implementation in `crates/management`. It stays off by default in production images and is enabled only via a named hardening setting (such as `DOT1OS_LOCAL_USP=yes`) or toggled remotely over TR-181.
- **Same commit pipeline, break-glass rollback policy.** Local TR-369 calls (`get`, `set`, `add`, `del`, `operate`) flow through `core` validation, manager `Check` hooks, atomic save, and live apply without restarting `core` or `hostapd`. Local break-glass commits skip the 90-second remote-controller reachability rollback (or make it opt-in) so engineers can repair broken WAN or broker settings while the ACS is unreachable.
- **One multi-call CLI (`dot1oscli`).** Expose `/bin/dot1oscli` as a symlink to `/init` (zero duplicate binary cost). Put TR-369 operations (`get`, `set`, `add`, `del`, `operate`) and local operator or bring-up commands (`parts`, `slot`, `leds probe`, `capture`, and `netconsole` in `diag` images) under one discoverable entry point.
- **Document the hardening flag.** Record the opt-in setting in `docs/hardening.md` alongside SSH and the serial console.

## Consequences

- Field engineers and lab tests can inspect and change any TR-181 object live over SSH or serial console without touching `config.json` or restarting processes.
- Still one management protocol (TR-369 / USP) and one data model (TR-181).
- Production home images gain zero listening surface while the setting is off.
- Reusing the existing UDS codec and multi-call `/init` binary keeps the ARMv7 size impact small.
- Local root access carries full commit rights, so the socket must stay mode `0600` and off by default.

## Alternatives

- **Edit `config.json` directly and restart `core`.** Bypasses validation, `Check` hooks, and live apply paths, and risks corrupting running state.
- **Add a second custom JSON or text RPC protocol.** Duplicates validation, serialization, and testing that TR-369 over UDS already provides.
- **Keep bring-up helpers as separate scripts and binaries.** Harder to discover and encourages direct sysfs manipulation instead of going through `Device.LEDs.` and the TR-181 model.
