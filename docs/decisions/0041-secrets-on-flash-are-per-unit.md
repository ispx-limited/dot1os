# 0041: Secrets on flash are per-unit, without software-only encryption

Status: Accepted
Date: 2026-12-29

## Context

The saved configuration on raw flash contains secrets such as Wi-Fi passphrases and broker login
passwords. Today those records are checksummed but not encrypted.

Many home routers, including our initial targets, do not have hardware secure storage such as a
TPM or fused per-unit keys readable only inside a trusted execution environment. Encrypting flash
with a key stored on the same flash (or compiled into the firmware image) protects against nobody
who can read the flash, and claiming otherwise would misstate the security posture.

## Decision

- **No software-only encryption on flash.** On chips without hardware secure storage, secrets stay
  unencrypted on flash and are explicitly documented as outside the protection boundary for physical
  flash dumps.
- **Unique per-unit rotated secrets.** Security relies on each gateway holding its own passwords
  ([0037](0037-each-gateway-gets-a-password-of-its-own.md)) and never sharing fleet-wide secrets
  beyond first-contact provisioning, so reading one router's flash compromises only that router
  ([0010](0010-root-is-not-locked-behind-a-vendor.md)).
- **Future hardware-backed sealing stays possible.** When a target board provides a real hardware
  key source (such as a TPM or fused per-device key), `core` storage can wrap secrets against that
  hardware without changing the data model or manager contracts.

## Consequences

- No extra cryptography complexity, key-management failure mode, or boot-time penalty on boards
  without secure storage.
- Flash dumps remain a stated physical risk in `docs/hardening.md`, contained to one gateway.
- Passwords remain write-only on the bus and omitted from snapshots, events, and logs.

## Alternatives

- **Encrypt flash with a key derived from image constants or another flash partition.** Adds code
  and bricking risk while giving no real protection against someone with the flash contents.
- **Refuse to store secrets on boards without a TPM.** Would rule out nearly every economical home
  router.
