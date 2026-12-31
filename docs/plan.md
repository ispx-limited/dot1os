# Roadmap to 1.0.0

Start here. This page says what we are building towards, where we are, and what is next. A pull
request that finishes a step updates it.

Live issues are on [the board](https://github.com/orgs/ispx-limited/projects/3) and in
[the milestones](https://github.com/ispx-limited/dot1os/milestones). Measured numbers are on
[the goals page](goals.md#measured).

## What 1.0.0 means

**dot1os is the whole operating system.** The router starts our kernel, our kernel starts dot1os,
and nothing of another system sits underneath.

An internet provider can put dot1os on supported FTTx routers, in real homes, and leave it there:

- The router carries gigabit and multi-gigabit home traffic, wired and over Wi-Fi.
- Providers manage, diagnose, and upgrade it over USP, using humans or scoped AI operators
  ([ai.md](ai.md), [0040](decisions/0040-the-gateway-is-built-for-ai-operators.md)).
- A bad change or a bad upgrade undoes itself without a visit.
- Every [target](goals.md#targets) is met and measured on real hardware.
- It has run for 30 days in more than one home without a visit or a power cut to fix it.

## Where we are now

The foundations already work and are tested on emulated routers, in containerlab, and on real
hardware (see [routers.md](routers.md) and [goals.md#measured](goals.md#measured)):

- **Core and isolation:** 15 isolated processes on one bus in one Rust binary (including the `led` manager for `Device.LEDs.`), separate UIDs and
  minimal rights, atomic commits, crash restarts, flash-backed settings, and 90-second automatic
  rollback when a change cuts off the controller.
- **Networking and standards:** declarative multi-network VLAN/bridge tables, NAT with `nftables`
  flowtable, default-closed firewall, IPv4 port forwarding (`Device.NAT.PortMapping.`) with hairpin NAT,
  MAC-tracked IPv6 pinholes (`Device.Firewall.Pinhole.`), custom RFC-documented DHCPv4, DHCPv6
  (addresses, prefix delegation, RFC 9818 downstream routers), DNS relay (UDP/TCP over IPv4 and IPv6,
  bounded cache, DHCP option 12 local names under `.lan`, rebinding protection, failover), PPPoE
  (VLAN, 1500-byte MTU, IPv4 and IPv6), and NTPv4.
- **Wi-Fi:** hardware-reported capabilities, WPA3, multiple radios and SSIDs, neighbor scanning,
  automatic channel selection, band steering with `SteeringHistory` and join-refusal events.
- **Management and security:** multiple USP controllers and MQTT brokers with TLS 1.2/1.3,
  `ControllerTrust.Role` permissions, per-gateway password rotation, unified `isp.toml` profiles,
  row-based SSH access (home only by default), and signed A/B upgrades with 3-boot rollback.
- **Speed and labs:** under 10 seconds from kernel start to managed over TLS and Wi-Fi on a real
  home router, 922 Mbps NAT, and an 8 MB `dot1os-router` containerlab image.

## Roadmap

### 0.1.0: Public foundation

Safe to publish, build, and manage over the open internet.

- Secrets on flash (#93): settled in [0041](decisions/0041-secrets-on-flash-are-per-unit.md) (per-unit rotated secrets, no software-only encryption on boards without hardware secure storage). **Done.**
- Vulnerability reporting policy (#94): [SECURITY.md](https://github.com/ispx-limited/dot1os/blob/main/SECURITY.md) (GitHub Private Vulnerability Reporting and `security@ispx.co`). **Done.**
- Signed upgrades (#91): landed in #138 and #140 ([0038](decisions/0038-whoever-makes-an-image-signs-it.md)). Physical plug-pull during flash write moved to #110. **Done.**
- Automated CI checks on every pull request (#85).
- Public repository readiness and clean history (#95).

### 0.2.0: Home-ready, OCI apps, and AI-first operations

Everything an ordinary home needs, an app ecosystem compatible with `cpecontainers`, and safe AI
operations outside the gateway.

- Local DNS server (#96): bounded in-memory cache plus DHCP option 12 local names (default `.lan`), failover, and rebind protection. **Done.**
- Port forwarding / opening a port to a device at home (#98): `Device.NAT.PortMapping.` for IPv4 (with hairpin NAT), MAC-tracked `Device.Firewall.Pinhole.` for IPv6, UPnP/PCP deferred. **Done.**
- Subscriber configuration layer (#97): settled in [0042](decisions/0042-subscriber-settings-are-a-usp-role-layer.md) (provider and subscriber controller roles over USP; local UI as an OCI app over the Broker socket).
- Sandboxed OCI apps manager `apps` (#116, [0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)), in this order.
  Each step is shown in a lab with the `cpecontainers` samples before the next begins:
  1. Groundwork: a command may take up to an hour, and the kernels have namespaces, cgroups, veth and UBI. **Done.**
  2. Switch `ipq40xx` to the small kernel config (reclaims 150 KB unused block layer) so `apps` fits in the WHW03 V2's 6 MB limit.
  3. `Device.SoftwareModules.`: install, update and remove, with states, events and faults (#160). **Done.**
  4. Fetch an OCI image from a registry, by digest (#161). **Done.**
  5. Run it in a container that our program makes, with a test app that tries every way out (#162). **Done.**
  6. A network for each app (#163). It needs the DNS server (#96) and opened ports (#98). **Done.**
  7. The USP Broker socket for clients, with roles for apps. The portal sample serves its page (#164). **Done.**
  8. The socket for services, so that an app has objects of its own (#165). **Done.**
  9. What an app keeps, the budget for flash, and a real router (#166). **Done** (verified on emulation, labs, and real WHW03 V2 SLC NAND).
- Provider interoperability: optional BNG lab (#100), real-router PPPoE and IPv6 PD (#101), prefix
  persistence via a shared runtime-state API on `core` (#102), and a day with a phone (#103).
- Remote diagnostics and bounded structured fault records (#99): dedicated unprivileged `diag` manager (`packets` right only).
- **AI-first operator primitives** ([0040](decisions/0040-the-gateway-is-built-for-ai-operators.md),
  [ai.md](ai.md)):
  - Causal, typed diagnostic state for WAN, IPv6, DNS, and fault timelines (#152).
  - Preflight dry-run commit validation via `Device.LocalAgent.X_ISPX-CO_Validate()` (#150).
  - Machine-readable JSON schema export at `docs/schema.json` via `make docs` (#151).
  - External USP-to-MCP bridge (separate repo) and containerlab digital twin workflow (#153).

### 0.3.0: Modern FTTx hardware, core cleanup, and Mesh

Move beyond a single legacy 6 MB board to affordable 64-bit ARM, 2.5G FTTx hardware
([hardware.md](hardware.md)), finish core backend boundaries, and ship Mesh.

- `aarch64-unknown-linux-musl` build target (`make arm64`) and `image/chips/filogic/` kernel profile with signed `mt76`/`mt7915e` Wi-Fi 6 modules and `cudy-wr3000h-v1` model. **Done on real hardware** (5.74 s boot, 24.8% RAM used idle vs 76% stock; #156).
- Finish hardware backend boundaries in `firewall` and `flash` (matching `network` and `wifi`).
- Hardware flow offload (`NFT_FLOWTABLE_HW_OFFLOAD`) in `nftables` with automatic fallback to software flowtables and leaf-port expansion for bridges, VLANs, and DSA ports. **Done on real hardware** (940 Mbps upload, 938 Mbps download, and 1.81 Gbps bidirectional NAT at under 1% CPU on 1 Gbps links; multi-client 2.5G WAN test pending, #156).
- TR-181 LED manager (`Device.LEDs.`, #195): auto-discovers `/sys/class/leds`, optional `router.toml` `[leds]` defaults, global and per-LED `BrightnessLimiter`, `CycleElement.{i}.` patterns, and role-governed access for controllers and OCI apps.
- Multi-AP Mesh (#104 to #109): extender architecture decision, joining and trust, wireless
  backhaul, client steering across APs, and tests on matching dual-unit hardware.

### 1.0.0: Proven in real FTTx homes

Nothing new in scope. Prove reliability, speed, and operability in homes.

- 20 restarts in a row, including 5 power cuts, with no manual help (#110).
- Second router model on modern 2.5G FTTx hardware (#111).
- Every [target](goals.md#targets) met on real hardware, including under 20 s restart to internet
  and Wi-Fi (#112, #113).
- 30-day soak across multiple real homes (#114).
- An independent operator deploys and manages a gateway from the docs alone (#115).

### After 1.0.0: Multi-gig Wi-Fi 7 and integrated PON gateways

- 10G FTTx and Wi-Fi 7 MLO (e.g. dual 10G SFP+ platforms, [hardware.md](hardware.md#tier-4-post-10-10g-fttx-and-wi-fi-7-mlo)).
- Per-gateway client certificates (#132).
- Controller discovery over DHCP (#137).
- Integrated PON gateways via isolated vendor managers owning `Device.Optical.` and `Device.XPON.`
  ([0024](decisions/0024-whoever-writes-a-manager-describes-it-the-same-way.md)).
- Generic PC image (#117) and eBPF forwarding research (#118).

## Core code items to finish before 1.0.0

A short checklist of core architecture work that should land before 1.0.0:

1. **Finish the hardware backend interface** in `firewall` and `flash`, so chipset specifics never
   leak into managers.
2. **Add the `aarch64` target and hardware flow offload** for modern 2.5G FTTx hardware. **Done on real hardware** (bidirectional hardware flow offload measured at under 1% CPU on 1 Gbps links, #156).
3. **Add preflight dry-run commit checks** in `core` and `usp` (runs schema checks and manager
   `Check` hooks without applying or saving).
4. **Add structured causal fault records and bounded logs** (#99) with no secrets or subscriber
   activity.
5. **Resolve secret storage on flash** (#93). **Done** ([0041](decisions/0041-secrets-on-flash-are-per-unit.md)).
6. **Split kernel and read-only SquashFS with `dm-verity` (no writable overlay)** ([0043](decisions/0043-the-kernel-and-the-system-live-in-separate-slots.md)). **Done** (verified in emulation and on both slots of a real WHW03 V2).

## It must not be bricked

The first home router, a Linksys WHW03 V2, has two slots, each with a kernel and a file system.
The bootloader counts starts, and after three that the system did not mark as good it uses the
other slot. The bootloader, the radio calibration, and the device's identity are in read-only
areas, so the kernel refuses to write to them.

These rules apply on every router we test:

1. **One slot always holds a system that works.** An image goes in the slot that the running system
   did not come from, and only when the running one is proven good. For the first image, the system
   that works is the maker's.
2. **Nothing else is written** but the configuration, in flash shared by both slots, the
   bootloader's slot setting, and (once [0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)
   ships) verified OCI app layer copies. Not the bootloader, not calibration, not identity.
3. **dot1os runs from memory.** The image is a kernel with everything inside it. It writes no file
   system, so a crash cannot leave one damaged.
4. **A start is good only when it is proven.** dot1os marks it as good after the firewall is in
   place, SSH (if enabled) answers, and the controller has been reached. If the mark cannot be
   written, the start is not good either. If that has not happened in five minutes, it restarts.
5. **A watchdog runs from the first second.** If the system hangs, the hardware restarts it. Three
   of these and the router is back on the other slot, with nobody touching it.
6. **The way back is tested before it is needed.** The failure test below runs first.
7. **A person agrees before each write to the router**, and is there to cut the power.

What can still go wrong: a hang before the watchdog starts needs the power cut by hand, up to three
times. If all of this fails, the last way in is the serial port on the board.

### Proving the way back

Build a real image with a proof that can never come true: `DOT1OS_PROOF=never.True` and
`DOT1OS_PROOF_SECONDS=60`. It can be logged in to while it runs, so the test also checks the
kernel, ports, and SSH.

1. Check which slot the router is running from. The image goes in the other one. Keep a copy of
   what is there.
2. Check the image: `pack.sh` says that it fits, and `mkimage -l` lists it as it does one that is
   known to start.
3. Write it to the other slot's kernel part with the tools of the system that is running. Read it
   back and compare.
4. Tell the bootloader to use that slot, and restart.
5. The router should start the image, end it after a minute, do that three times, and then be back
   on the slot that works. That is about five minutes.
6. If nothing has come back after ten, cut the power for ten seconds, up to three times, with a
   minute between.

Passed means that it came back with nobody touching it.

### Known about the WHW03 V2

- The device definition in OpenWrt allows a kernel of 6 MB. With split images
  ([0043](decisions/0043-the-kernel-and-the-system-live-in-separate-slots.md)) and signed OpenWrt wireless modules from
  [`dot1os-linux`](https://github.com/ispx-limited/dot1os-linux)
  ([0044](decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)), the real WHW03 V2 kernel FIT
  (including `dot1os-stage1`, no early `/lib/firmware`) is 3.10 MB (3,098,600 bytes) of 6.29 MB (3.19 MB free), and
  the zstd SquashFS plus `dm-verity` system image (with stripped signed `backports-6.18.67` and `ath10k` modules,
  1.4 MB, plus the firmware of all three radios) is 4.28 MB (4,276,224 bytes) of 33.55 MB (29.28 MB free), or 4.62 MB (4,616,192 bytes) with SSH and BusyBox. All three radios are verified on hardware. The
  bootloader's own settings say that it loads 13 MB, and dot1os does not use the rest of its slot.
- The Ethernet chip must be reset by the kernel, or both ports can be dead after a restart.
  OpenWrt's fix is in commit
  [25a9767](https://github.com/openwrt/openwrt/commit/25a9767749316d2b037d950b4675a0cc969cd558).
  Without it, a good image looks like a failed one.
- One port is WAN and one is LAN. Management uses the WAN port, with an address from DHCP.
- The first image is written from the system in the other slot. After that, dot1os writes it with
  `/init slot write`, or a controller sends a signed image with `Download()` and `Activate()`.

### SSH

It is for finding faults. Keys only, no passwords, and it is off unless the image is built for
debugging or the provider turns it on
([0010](decisions/0010-root-is-not-locked-behind-a-vendor.md),
[0012](decisions/0012-security-is-built-in-by-rule.md)).

## What was done before versions

Summary of the completed early milestones (28 to 29 December 2026):

- **Milestone 0:** Control plane in a container, managed over USP.
- **Milestone 1 (steps 1 to 4):** Built for 32-bit ARM, packed with Linux 6.12, booted on a
  Ubiquiti USG (MIPS bench) and a Linksys WHW03 V2, and proven automatic 3-boot rollback.
- **Milestone 2 (steps 1 to 4, 5 to 10 in labs/emulators):** NAT, firewall, flowtable,
  `scripts/home.py`, 90 s rollback on bad WAN changes, RFC-based DHCPv4, PPPoE, IPv6 PD and
  RFC 9818 downstream routers, containerlab router, and NTPv4.
- **Milestone 3 (steps 1 to 9):** Declarative row-based networking, flash-backed commits, manager
  manifest files, external model checks, multi-band WPA3 Wi-Fi, neighbor scan and channel choice,
  and band steering verified on a real phone.
- **Signed upgrades and multi-controller USP:** Multiple controllers and brokers, `ControllerTrust.Role`
  permissions, unified `isp.toml` profiles, per-unit password rotation, row-based SSH access, and
  controller-driven signed A/B upgrades (35 s end-to-end on a WHW03 V2).
