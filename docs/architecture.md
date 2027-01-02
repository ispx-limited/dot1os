# Architecture

How dot1os fits together. Detailed design rationale lives in [decisions](decisions/README.md). Protocol RFC details live in [standards](standards.md), and the full data model lives in [reference](reference.md) and [schema.json](schema.json).

```mermaid
flowchart TB
    controller([controller]) <-->|USP over MQTT| usp
    subgraph gateway
        init -->|starts and watches| core[core: starts the managers, carries the bus, keeps the commits]
        core <--> apps & broker & device & dhcp-server & dhcp & diag & firewall & led & local & mesh & network & ppp & ssh & time & usp & voice & wifi
        linux[Linux: ports, radios, addresses, routes, firewall, NAT]
        firewall & network & ppp & wifi -->|set up| linux
    end
    provider([provider and internet]) <-->|traffic| linux <-->|traffic| home([home])
```

- **`core` is the bus.** Every manager connects only to `core`, never directly to another manager.
- **Managers are isolated processes.** Each owns one domain, runs under its own UID with minimal capabilities, and restarts independently on crash.
- **Linux handles the data path.** Control-plane processes never touch subscriber packets in steady state.
- **`init` owns boot and recovery.** It starts `core`, feeds the hardware watchdog, and works with `proof` to verify healthy boots.

## Configuration and commits

All gateway state is declarative TR-181 configuration. Every change applies as an atomic commit: validated against the schema and owning managers, applied together, and persisted off the main thread.

- **Preflight dry-run validation.** `Device.LocalAgent.X_ISPX-CO_Validate()` checks a proposed multi-row change against roles, schema rules, references, and owning manager `Check` hooks without applying changes, writing to flash, or announcing updates. It reports owning managers and whether applying the change starts a reachability trial, or returns every refusal with its path and reason.
- **Defaults follow the image.** Unmodified rows from a board model or provider profile update automatically on upgrade; operator-changed rows stay untouched.
- **90-second self-undo.** Changes to link-affecting settings (`network`, `firewall`, `dhcp`) run on trial. If the gateway cannot reach its controller within 90 seconds, it automatically reverts to the last proven configuration and emits `Device.LocalAgent.X_ISPX-CO_ChangeUndone!`.

## The link to the controller

dot1os supports multiple simultaneous USP controllers and backup MQTT brokers:

| Table | Purpose |
|---|---|
| `Device.MQTT.Client.` | Broker address, port, TLS mode, and login credentials |
| `Device.LocalAgent.Controller.` | Authorized controller `EndpointID` and assigned roles |
| `Device.LocalAgent.Controller.{i}.MTP.` | Ordered broker references for failover |

Permissions are enforced by `Device.LocalAgent.ControllerTrust.Role.`. A controller without a role can do nothing, and unpermitted paths behave as if absent:

```toml
"LocalAgent.ControllerTrust.Role.2" = { Name = "Support", Enable = true }

[start."LocalAgent.ControllerTrust.Role.2.Permission.1"]
Enable = true
Order = 1
Targets = "Device.WiFi."
Param = "r--n"
Obj = "r--n"
InstantiatedObj = "r--n"
CommandEvent = "r--n"
```

- **TLS 1.2 or 1.3** (`mqtts://`) prefers hybrid post-quantum ML-KEM key exchange (`SecP384r1MLKEM1024`, `X25519MLKEM768`) with `P-384` fallback and verifies the broker hostname against `authority.pem` (or bundled public roots if omitted).
- **Per-gateway passwords.** Images carry a bootstrap login only; controllers rotate each gateway to a unique password verified before the old login retires.

## Managers and the bus

Each manager runs in its own process from the same executable, using a manifest file in `crates/dot1os/managers/` (or `/etc/dot1os/managers/` for vendor managers) declaring its UID, rights, owned paths, read scope, and settings.

- `core` validates types, ranges, enums, and row references before any manager applies a commit.
- On routers, configuration commits append to a checksummed log on shared raw flash so settings survive upgrades and power cuts.
- Managers expose typed commands (such as diagnostics or firmware downloads) with async completion tracking in `Device.LocalAgent.Request.`.
- See [write a manager](managers.md) to extend dot1os in Rust or any other language.

## Networking

Every network object is a TR-181 row referencing its lower layer (interface, VLAN, bridge, or PPP link).

- **`network` reconciles Linux declaratively**, diffing bridges, VLANs, addresses, and routes on each commit and reacting to kernel link events.
- **Default-closed `nftables` firewall.** Rules replace atomically before forwarding turns on, and established connections move into a flowtable with hardware offload when supported (falling back to software flowtables automatically). Ports with active `Device.QoS.` shaping or queues, and flows matched with `HardwareOffloadEnabled = false`, bypass the flowtable so shaping and DSCP marking stay accurate.
- **WAN, IPv6, DNS, and NTP.** Supports DHCPv4, PPPoE, DHCPv6 prefix delegation (including downstream routers per RFC 9818), a local DNS relay (`.lan` names, caching, failover, rebind protection), and NTPv4 time sync. See [standards](standards.md) for RFC coverage and deliberate deviations.
- **Inbound access stays closed.** IPv4 port forwarding (`Device.NAT.PortMapping.`), IPv6 pinholes (`Device.Firewall.Pinhole.`), and key-only SSH (`Device.SSH.Server.`, home network only by default) open only when explicitly configured.

## Wi-Fi

- **Hardware-reported capabilities.** Each radio publishes supported bands, channels, widths, and standards directly from the driver.
- **Isolated per-radio `hostapd`.** A fault on one radio leaves the others running. Adding an SSID does not disrupt existing clients.
- **Smart defaults.** Automatic channel selection avoids congested and DFS channels at boot; band steering moves clients between radios and logs events in `SteeringHistory`.
- **Join failure diagnostics.** Failed joins emit typed Wi-Fi status/reason codes so support tools can tell a wrong password from weak signal.
- **Write-only passphrases.** Nobody outside `wifi` can read wireless keys back over the bus.

## Apps

dot1os runs OCI apps (`cpecontainers`) in sandboxed Linux containers without modifying the firmware image.

- **Network isolation.** Each app gets a dedicated point-to-point `veth` link and firewall isolation; apps cannot reach each other by default.
- **USP Broker.** An unprivileged `broker` manager gives each app its own Unix socket bound to a `ControllerTrust.Role`. Apps can also register scoped dynamic USP Service subtrees that are removed automatically when the app stops.
- **Persistent data and flash budgets.** `ApplicationData` mounts a capped `tmpfs` saved atomically to shared storage (UBI static volumes on NAND). Daily flash-write budgets prevent runaway apps from wearing out flash.

### Core vs OCI apps

Core firmware holds only what must own the kernel dataplane, boot, or recovery: WAN, LAN, and Wi-Fi bring-up, routing, NAT, firewall, QoS, hardware offload, crash recovery, telemetry, and USP management.

Subscriber and value-add services that sit above IP and the USP Broker run as sandboxed OCI apps rather than in the core image. Examples include Dynamic DNS, VPN clients (such as WireGuard or IPsec), captive portals, parental controls, DNS filtering, local Web UIs, and USB or NAS storage. This keeps the base image small, isolates failures, and lets providers update services independently of firmware.

## Remote diagnostics

A USP controller can run `Device.DNS.Diagnostics.NSLookupDiagnostics()`, `Device.IP.Diagnostics.IPPing()`, traceroute, and HTTP download/upload tests via the `diag` manager. Bounded, secret-redacted logs are exposed under `Device.DeviceInfo.VendorLogFile.`. PPPoE, DHCPv4, DHCPv6, and the DNS relay also keep bounded, collapsed typed fault tables (`X_ISPX-CO_Fault.`) and emit companion events (`X_ISPX-CO_Fault!`) without recording passwords or queried domain names. `core` keeps recent typed events in a bounded, per-source fair RAM ring (zero flash writes) queryable via `Device.LocalAgent.X_ISPX-CO_ReplayEvents()` with `Since`, `Until`, and `ReferenceList` filtering under each controller's `Notify` role. Live delivery stays on standard TR-369 `Subscription.` streams. See [reference](reference.md#data-model) for command parameters and results.

## How a router starts

On split-image routers, `dot1os-stage1` opens the active system slot, verifies its read-only SquashFS root with `dm-verity` using the root hash inside the signed kernel FIT, mounts it with no writable overlay, and execs `/init`. Mutable runtime files live in `tmpfs`.

1. `init` mounts virtual filesystems, loads signed wireless modules, and starts the hardware watchdog.
2. `init` starts `core`, which launches all managers in parallel with no startup ordering dependencies.
3. Managers bring up links, firewall, forwarding, time sync, and USP connectivity.
4. Once every condition in `DOT1OS_PROOF` holds (firewall up, SSH if enabled, controller reached), `dot1os` resets the bootloader retry counter. Otherwise the router reboots and falls back after three failed starts.

### A new image

`/init slot write FILE` (for root) or `Download()` and `Activate()` (for controllers, signed images only) writes to the inactive slot and verifies readback before updating the boot pointer:

```mermaid
flowchart LR
    running[runs from slot 1, proven good] -->|writes slot 2| try[starts from slot 2]
    try -->|proven good| new[runs from slot 2, slot 1 is the way back]
    try -->|three starts without proof| running
```

Full signing, verification, and rollback details live in [upgrades](upgrades.md).

## Hardware interface

`network` and `wifi` already delegate platform work through a backend trait; moving `firewall` and `flash` behind the same boundary is on the [0.3.0 roadmap](plan.md).

| Back end | Purpose | Used in |
|---|---|---|
| Simulated | Fake ports, radios, and fault injection | Unit and integration tests |
| Linux | Kernel netlink, `nftables`, `hostapd` | Containers and routers |
| Chipset | Vendor-specific offload and drivers | Production routers |

## The code

<!-- crates start -->
| Crate | What it is |
|---|---|
| `apps` | The apps manager: Device.SoftwareModules. install, update and removal |
| `bus` | The messages, and how they are sent |
| `clock` | The kernel's clock: whether it is right, and how it is set. It has unsafe code, for one call that Rust has no safe form of |
| `core` | Starts the managers, carries the bus, holds the commits |
| `device` | The device manager: identity, uptime, memory |
| `dhcp` | The DHCP manager: clients towards the providers and servers for the networks at home. They read the network, so they have no rights |
| `diag` | Remote TR-181 diagnostics and bounded in-memory logs |
| `dns` | DNS relay with bounded caching, local DHCP names, failover, and rebind protection |
| `dot1os` | The executable, its settings, and the tests of the whole |
| `easymesh` | Pure-Rust IEEE 1905.1, WSC M1/M2, and Wi-Fi EasyMesh onboarding protocol |
| `firewall` | The firewall manager: what may pass, NAT, and forwarding, which it turns on last |
| `flash` | Reads, writes and erases raw flash. It has unsafe code, for the call that erases |
| `hostapd` | hostapd, as a part of the program, so that both have one copy of OpenSSL. It has unsafe code, for the one call that starts it |
| `init` | The first program: mounts, signed kernel modules, the watchdog, and the proof of a good start |
| `jail` | Linux container isolation: namespaces, mounts, cgroup v2, capabilities and seccomp. It has unsafe code for kernel calls that Rust has no safe form of |
| `led` | TR-181 LED manager over Linux /sys/class/leds |
| `management` | The ways in: USP with its own MQTT client, and SSH for finding faults |
| `mesh` | Isolated EasyMesh onboarding and DataElements manager speaking IEEE 1905.1 over raw Layer 2 frames |
| `net` | How to talk to the kernel, the calls that change ports, bridges, VLANs, addresses and routes, and the state of a port |
| `network` | The network manager: ports, VLANs, bridges, IP interfaces, addresses and routes, any number of each |
| `ppp` | The PPP manager: finds a provider over PPPoE, logs in, and gets an address. The kernel carries the traffic |
| `pppox` | The kernel's side of PPPoE: frames to find a provider with, and a session that the kernel carries traffic over. It has unsafe code, for calls that Rust has no safe form of |
| `sdk` | What a manager is made with: objects of the data model described once, and a bus that says only what is new |
| `sign` | Host-only ML-DSA-65 firmware key generator and image signer |
| `speed` | Measures a processor by the work dot1os does, to set the emulated routers by. Never in an image |
| `stage1` | Stage-1 init for split images: exposes ubiblock or block slot, verifies dm-verity, mounts read-only SquashFS and execs /init. It has unsafe code for dm-ioctl, chroot and execv |
| `time` | The time manager: asks servers what time it is over NTP, and sets the clock. That is its only right |
| `tls` | An encrypted connection to somebody whom the provider's authority vouches for. Everything that calls out uses this one, by the same rules |
| `usp` | Zero-dependency TR-369 USP UDS client, TLV framing, and protobuf codec |
| `voice` | TR-104 VoiceService manager and minimal sans-I/O SIP client |
| `wifi` | The Wi-Fi manager: what each radio can do, the networks on it, and who is connected. It runs hostapd |
<!-- crates end -->

`image/` builds chip kernels, router models, tools, containers, and QEMU emulators:

| Folder | Contents |
|---|---|
| `chips` | Per-chip pinned `dot1os-linux` commit and kernel config |
| `routers` | Board models (`router.toml`, optional `board.dts`) |
| `kernel` | Kernel fetch, build, verification, and ephemeral module signing |
| `tools` | OpenSSL, `hostapd`, SSH, and BusyBox build definitions |
| `container` | Container image build for labs |
| `emulator` | Speed-calibrated QEMU test machine |

Kernel and wireless drivers live in [`ispx-limited/dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) (GPL-2.0), carrying Linux, OpenWrt patches, `mac80211` backports, and `mt76` drivers across a shared `linux-6.12` base branch and one `chip/<chip>-6.12` branch per chip family. Wireless modules are signed per build (`CONFIG_MODULE_SIG_FORCE=y`) and loaded by `dot1os-init` via `finit_module`.

## Where a change is tested

| Stage | Covers | When |
|---|---|---|
| `make test` | Schema, commits, protocols, faults, manager restarts | Every change |
| `make image-test` | Full kernel, boot speed, RAM, flash, NAT, Wi-Fi in QEMU | Image or kernel changes |
| `make labs` | DHCP, PPPoE, IPv6, NAT, diagnostics in containerlab | Protocol or network changes |
| `make fuzz` | MQTT, USP, DHCP, NTP, Wi-Fi beacon and scan parsers | Parser changes and releases |
| `make advisories` | Dependency vulnerabilities, licenses, duplicates | Every change |
| Real hardware | Drivers, offload, bootloaders, recovery rollback | Before release or pin bumps |
