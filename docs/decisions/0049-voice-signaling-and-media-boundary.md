# 0049: Voice signaling, optional build, and media offload boundary

Status: Accepted
Date: 2027-01-02

## Context

Some broadband gateways include FXS ports and front-panel Voice LEDs, while others have no voice hardware and tight flash budgets. Implementing SIP poorly causes operational failures: SBC rate-limit bans from bad auth retries, stuck registrations across WAN address changes, header rewriting bugs from kernel ALGs, and rigid coupling that breaks when hardware-offloaded SLIC/DSP drivers arrive later.

## Decision

- **Optional compile-time feature.** The TR-104 Issue 2 manager and minimal SIP client live in `crates/voice` (`dot1os-voice`) behind an optional `voice` Cargo feature in `crates/dot1os`. Development, CI, docs, and containerlab builds enable `voice` by default; `image/build-program.sh` builds with `--no-default-features` unless `VOICE=yes` or `DOT1OS_VOICE=yes` is set, so non-voice router images carry zero bytes of voice code.
- **Three-layer boundary.** Keep the implementation strictly split between:
  1. The TR-104 manager (`Device.Services.VoiceService.{i}.`), owning config validation, secret handling (`AuthPassword` as `Secret`), WAN interface tracking, and status reporting.
  2. A pure sans-I/O, fuzzable SIP/2.0 signaling state machine (`crates/voice/src/sip/`), taking input events and monotonic timestamps and emitting actions and deadlines with zero socket or hardware calls.
  3. A pluggable `VoiceBackend` trait for FXS port discovery, RTP statistics, and future media offload. Today `NullBackend` provides signaling-only operation and reports zero FXS ports honestly until open kernel SLIC/DSP drivers are available. Makers with proprietary SLIC/DSP stacks can also replace the `voice` manager via `/etc/dot1os/managers/voice.json` (decision 0024).
- **Carrier and offload hygiene.** Never enable kernel SIP ALGs (`nf_nat_sip`). Mark originating SIP sockets with `IP_TOS` / `IPV6_TCLASS` from `SIP.Network.{i}.DSCPMark`. Reuse `Call-ID` with monotonic `CSeq` across refreshes, apply `TimerLoginRejected` / `NoLoginRetry` backoff on non-stale authentication failures, answer incoming `OPTIONS` keepalives, deregister cleanly (`Expires: 0`) on disable or WAN address change, and use `dot1os-tls` for SIP over TLS (decision 0032).
- **Scoped signaling first.** Implement registration, digest auth (MD5 and SHA-256), keepalive, `OPTIONS`, idle/fault states, and Voice LED triggers (`voice` and `voice-fault`). Full call control, SDP/RTP media, SRTP, and analog FXS audio remain out of scope until an open hardware SLIC/DSP path exists or an external media engine is plugged behind `VoiceBackend`.

## Consequences

- Non-voice routers pay zero flash, memory, and attack-surface cost for SIP code (decision 0013).
- Every RFC 3261 parser, digest auth, timer, and failure-backoff path is unit-testable and fuzzable without sockets or PBX hardware.
- Hardware vendors and future open SLIC/DSP backends can plug in media/FXS offload without changing TR-104 management or SIP registration logic.
- `POTS.FXS.{i}.` stays empty until a real hardware backend reports ports.

## Alternatives

- **Always compile `dot1os-voice` into every image.** Wastes flash on non-voice routers and violates decision 0013.
- **Embed a full PBX/media stack (such as Asterisk or PJSIP).** Too large and complex for a gateway control plane focused on minimal binaries and small audited dependencies.
- **Enable kernel SIP ALG (`nf_nat_sip`).** Breaks carrier SBC signaling and hides NAT traversal bugs.
