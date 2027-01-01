# Keeping a gateway shut

dot1os does not lock providers or makers out of their own gateways. It starts shut, and every feature that opens access is off by default, named, and enabled explicitly.

## Secure defaults

- Nothing listens until configuration asks for it.
- Each manager runs under its own UID and sees only its declared paths; network-facing parsers are never root.
- Controller-driven upgrades must be signed by a trusted ML-DSA-65 (or P-384) key.
- Controller links and HTTPS upgrade fetches prefer hybrid post-quantum TLS 1.3 (`SecP384r1MLKEM1024`, `X25519MLKEM768`) with `P-384` fallback ([0047](decisions/0047-post-quantum-tls-and-firmware-signing.md)).
- A controller without a role can do nothing.
- A change that cuts off controller reachability reverts automatically.
- Controllers rotate gateways from the bootstrap login to unique per-unit passwords.

## What you can open

| Feature | Setting | Risk / scope | How to keep it shut |
|---|---|---|---|
| SSH | `DOT1OS_SSH=yes` with `authorized_keys` | Root login with SSH keys only (home network by default via `Device.SSH.Server.`) | Omit `authorized_keys` in production images |
| Serial console shell | `DOT1OS_CONSOLE=yes` | Root shell for physical access | Omit from production images |
| Local TR-369 CLI socket | `DOT1OS_LOCAL_USP=yes` or `Device.LocalAgent.X_ISPX-CO_LocalCLIEnable` | Opens root-only `/run/dot1os/local.sock` (mode `0600`, `SO_PEERCRED` UID check) for `dot1oscli` break-glass commits without 90 s remote-controller rollback | Leave unset and `false` (default) |
| Unencrypted controller link | `mqtt://` (or no scheme) | Exposes traffic and passwords in transit | Use `mqtts://` |
| Public root CAs | No `DOT1OS_USP_AUTHORITY` | Trusts 14 bundled public CAs | Provide your own `authority.pem` |
| Bootstrap password | Password in `isp.toml` | Shared across gateways with that image | Use for initial contact only; rotate per unit |
| Unrestricted controller | `DOT1OS_USP_CONTROLLER` or full-access role | Full gateway control | Exclude `Controller.`, `ControllerTrust.`, and `MQTT.` from partner roles |
| Image signing key writes | Role writing `Device.DeviceInfo.X_ISPX-CO_ImageKey.` | Allows installing any firmware image | Grant to one trusted controller only |
| Single-slot remote upgrades | `Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade` | Allows atomic UBI volume swap on single-slot boards with no A/B rollback if a new kernel fails before userspace starts | Leave `false` unless you accept single-slot risk |
| Elevated custom manager | `root`, `rights`, or `commits` in [its file](managers.md#the-file) | Expands blast radius of that process | Run as its own UID with minimal rights |
| App host network | `ShareParentNetwork` in `X_ISPX-CO_Allowed` | Joins gateway netns and sees packets (runs non-root, zero caps) | Leave out of `X_ISPX-CO_Allowed` |
| App host mounts | `HostObject` in `X_ISPX-CO_Allowed` | Bind-mounts gateway files into an app | Leave out of `X_ISPX-CO_Allowed` |
| Unsandboxed app | `Privileged` in `X_ISPX-CO_Allowed` | Disables userns, cap drops, RO root, and seccomp | Leave out of `X_ISPX-CO_Allowed` |
| App data-model access | `RequiredRoles` or `OptionalRoles` | TR-181 access over USP Broker socket; `X_ISPX-CO_InspectsHome` marks app | Assign no roles and omit `X_ISPX-CO_InspectsHome` |
| App USP services | `RegisterTrustPaths` on `ExecutionUnit.{i}.` | Exposes dynamic subtrees (scoped to prefix, removed on stop, limits enforced) | Leave `RegisterTrustPaths` empty |
| App persistent storage | `ApplicationData.{i}.`, flash budget fields | Capped `tmpfs` saved atomically within daily flash-write budget | Omit `ApplicationData` or lower `X_ISPX-CO_DailyFlashBudgetKiB` |
| DNS rebind exceptions | `Device.DNS.RebindProtection.` | Allows private IPs in upstream DNS answers | Keep `Enable` true with minimal exceptions |
| Inbound IPv4 ports | `Device.NAT.PortMapping.{i}.` | Forwards WAN TCP/UDP ports to LAN (with hairpin NAT) | Leave empty or disabled |
| Inbound IPv6 ports | `Device.Firewall.Pinhole.{i}.` | Opens inbound IPv6 traffic by MAC or IP | Leave empty or disabled |
| Packet capture diagnostics | `Device.PacketCaptureDiagnostics()` | Header-only `libpcap` capture (zero payload bytes) bounded to 30 s, 1000 packets, and 512 KiB; requires an explicit `ControllerTrust.Role` permission | Omit `Device.PacketCaptureDiagnostics()` from roles |

Most production settings live in your provider [profile](profile.md).

## Flash storage boundary

On routers without hardware secure storage (such as a TPM or fused per-unit keys), configuration on raw flash is checksummed rather than encrypted. Storing an encryption key beside the ciphertext offers no protection against a physical dump; protect fleets by rotating every gateway to unique per-unit passwords.

## Reporting a flaw

See [SECURITY.md](https://github.com/ispx-limited/dot1os/blob/main/SECURITY.md) for private vulnerability reporting and response targets.

## What is missing

There is no CLI command yet that summarizes every open setting in a built image.
