# 0048: Extenders speak EasyMesh and run the same image

Status: Accepted
Date: 2026-12-31

## Context

Many homes need more than one access point. Without a settled extender architecture, onboarding, wireless backhaul, cross-AP steering, and hardware testing (#106 to #109) cannot proceed safely.

Decision [0023](0023-every-part-of-a-network-is-a-row.md) requires nodes, radios, and BSSs to be rows in tables rather than special cases. Decision [0018](0018-usp-is-the-only-way-to-manage-a-gateway.md) makes USP the only management plane. Decisions [0027](0027-wi-fi-is-for-homes.md) and [0028](0028-a-device-is-made-to-use-the-better-radio.md) cover home Wi-Fi, 802.11k, and steering rules. Research notes, primary-source links, and compatibility rules live in [mesh.md](../mesh.md).

## Decision

### 1. Protocol, scope, and reference-first engineering

- dot1os implements Wi-Fi EasyMesh (IEEE 1905.1 plus TR-181 `Device.WiFi.DataElements.`) in compact Rust rather than embedding `prplMesh`.
- Milestone 0.3.0 targets EasyMesh R1 and R2 core: 1905 discovery and topology, WSC M1/M2 autoconfiguration, Ethernet and 4-address WDS backhaul, AP/STA/link and unassociated-STA metrics, BTM and Client Association Control steering, VLAN traffic separation, and Data Elements R2. EasyMesh R3 (DPP onboarding and 1905-layer encryption) follows before 1.0.0, and R6 (Wi-Fi 7 MLO) follows after 1.0.0.
- Before implementing any EasyMesh sub-protocol, contributors study the corresponding implementation and compatibility fixes in `prplMesh`, RDK-B `Unified-WiFi-Mesh-Software`, and IOPSYS (`ieee1905d`, `map-agent`, `map-controller`), encode quirks as golden-packet tests, and run bidirectional container interop against reference stacks before real hardware testing.

### 2. Crate and manager isolation

- Pure-Rust IEEE 1905.1, CMDU/TLV codecs, WSC M1/M2 crypto, and EasyMesh state machines live in a hardware-free `crates/easymesh` library crate.
- A dedicated `mesh` manager (holding only the `packets` right for raw `0x893a` Layer 2 frames) owns `Device.WiFi.DataElements.` and coordinates with `wifi`, `network`, and `dhcp` over the `core` bus ([0024](0024-whoever-writes-a-manager-describes-it-the-same-way.md)).

### 3. Unified image and runtime role

- Each router model ships one unified `dot1os` image with a runtime role setting: `Controller`, `Agent`, or `Auto`.
- In `Agent` mode, WAN, NAT, firewall-WAN, DHCP server, DNS relay, and OCI `apps` stay stopped so idle RAM remains low while keeping one signed OTA artifact per board ([0038](0038-whoever-makes-an-image-signs-it.md), [0043](0043-the-kernel-and-the-system-live-in-separate-slots.md)). Cargo feature boundaries stay clean so a trimmed extender-only binary remains possible if sub-64 MB RAM hardware is ever targeted.
- `isp.toml` sets the SKU default. On a factory-unconfigured `Auto` unit with no WAN link, hearing a 1905 Controller on Ethernet or holding the WPS/Pair button for 3 to 5 seconds transitions it to `Agent` mode and starts onboarding. An already-configured gateway never flips role on a WAN outage. Role can always be forced via `isp.toml`, USP `ControllerOperationMode`, or `dot1oscli`.

### 4. Onboarding and trust

- Onboarding is deny by default on both Ethernet and Wi-Fi.
- WSC M2 credentials are issued only during an explicit timed onboarding window (physical WPS/Pair button or standard USP `Device.WiFi.DataElements.Network.Device.{i}.InitiateWPSPBC()`) or when the extender's AL-MAC or serial number appears on an ISP pre-approved allowlist pushed over USP.
- Accepted joins emit `Device.WiFi.DataElements.Network.AgentOnboard!`. Unapproved attempts are rejected and recorded as a fault event.

### 5. Backhaul, topology, and hardware offload

- Support Ethernet (Logical Ethernet Link) and 4-address WDS wireless backhaul with automatic Ethernet preference and Layer 2 loop prevention.
- Tri-band or higher boards may dedicate a radio (such as 6 GHz or a second 5 GHz radio) to backhaul while the remaining radios serve clients. Dual-band boards share 5 GHz. Prefer star topology and cap wireless hops at 2.
- Backhaul SSIDs are hidden, random per home, and flagged explicitly with `BSS.{i}.BackhaulUse` and `FronthaulUse` booleans.
- Hardware offload stays enabled behind the chipset backend boundary ([0016](0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)) with safe software fallback:
  - Gateway Layer 3 NAT to wired backhaul uses `nftables` `NFT_FLOWTABLE_HW_OFFLOAD`.
  - Gateway Layer 3 NAT to Wi-Fi fronthaul and backhaul uses chipset Wireless Ethernet Dispatch (where supported) plus flowtable registration.
  - Extender Layer 2 bridged forwarding integrates kernel Layer 2 flow offload into the chipset PPE/WED path (following OpenWrt `bridger` or kernel bridge flow offload patterns where supported) alongside DSA switch FDB offload for Ethernet-to-Ethernet.
- Stale hardware flow entries are flushed on client roam (`Disassociated!`), BTM steer, and backhaul topology change, and hardware counters must sync back into Linux netdev counters.
- Backhaul parent selection is strictly controller-only (joined agents re-scan only on hard backhaul loss) with anti-flapping guards: 1-hop star preference with hop penalty, sustained hysteresis margin across multiple metric intervals, per-agent cooldown and reverse-steer backoff, DAG cycle check before steering (`hop_count(parent) + 1 <= 2`), and Ethernet link flap debounce.

### 6. Steering and 802.11r

- Steering authority is centralized on the gateway's EasyMesh Controller, extending `crates/wifi/src/steer.rs` under [0028](0028-a-device-is-made-to-use-the-better-radio.md) (BTM first, Client Association Control fallback, never mid-traffic, anti-ping-pong), fed by `AssociatedSTA`, `UnassociatedSTA`, and 802.11k beacon metrics.
- 802.11r (FT) is deferred until roam latency without it is measured in #108.

### 7. Management visibility, OTA upgrades, and TR-181 invariants

- The gateway exposes the whole mesh (dot1os and third-party extenders) through `Device.WiFi.DataElements.Network.Device.{i}.` using non-deleted TR-181 2.22.0 paths only.
- Once a dot1os extender obtains a LAN IP via DHCP, it also opens a direct dial-out MQTT over TLS USP session to the provider broker (no STUN, no XMPP, no inbound ports), reusing the proven signed A/B `Download()` and `Activate()` upgrade pipeline, diagnostics, and `dot1oscli`.
- The gateway populates `IPV4Address`, `IPV6Address`, and `Hostname` directly on every `DataElements...STA.{i}.` row (for gateway and extender clients alike, fed from `dhcp` leases) and keeps a standard `Device.Hosts.Host.{i}.` table in sync.
- `STA.{i}.SignalStrength` uses IEEE 802.11 RCPI (`0..220`, `255` for unmeasured, never `0` as a placeholder), disassociated stations are removed promptly with `Disassociated!`, and `CurrentOperatingClasses` is populated on every radio.

### 8. Verification and certification

- Progress through four stages: (1) pure-Rust unit, golden-packet, and TR-181 schema tests; (2) virtual `mac80211_hwsim` plus containerlab (#104) with dot1os-to-dot1os and bidirectional cross-interop against `prplMesh` or IOPSYS reference peers; (3) dual-unit real hardware soak (#109) plus at least one third-party EasyMesh-certified extender with offload benchmarks; (4) formal Wi-Fi Alliance EasyMesh and Data Elements certification targeted for 1.0.0 and commercialization.

### 9. Physical LED feedback

- The `led` manager watches `Device.WiFi.DataElements.` over the `core` bus alongside its existing watched prefixes; `mesh` never touches `/sys/class/leds` directly.
- Dedicated WPS LEDs bind `wps` (off when idle, blinking during `WPS.Status = InProgress`, brief solid confirmation on `AgentOnboard!`, rapid fault blink on timeout, error, or rejected join).
- Extender status LEDs bind `mesh` (slow pulse while unconfigured or searching, fast blink during `WPS.Status = InProgress` for single-LED hardware, solid on when backhaul is healthy, warning color or slow blink when Wi-Fi backhaul is weak, fault color or fast blink when backhaul is down).
- Remote node identification uses TR-181 `Device.LEDs.LED.{i}.CycleElement.{i}.` over the extender's direct USP session, and night mode uses `Device.LEDs.BrightnessLimiter`.

## Consequences

- Third-party EasyMesh extenders and standards-based USP controllers interoperate with dot1os without vendor-specific SSID regexes or multi-table client joins.
- Parsing untrusted IEEE 1905.1 frames stays isolated in the `mesh` manager away from `hostapd` and `nl80211` privileges.
- Each router model keeps a single signed OTA image and reuses existing dial-out USP upgrade workflows with no STUN or XMPP infrastructure.
- Supporting hardware offload on Layer 2 extender bridges requires kernel and chipset work beyond `nftables` Layer 3 flowtables, plus explicit roam flow flushing to avoid blackholing moving clients.
- Backhaul steering enforces hysteresis, cooldowns, and DAG checks so extenders do not oscillate between parents or form loops.
- `led` watches `Device.WiFi.DataElements.` to give consistent pairing and placement feedback on both multi-LED and single-LED hardware without coupling `mesh` to `/sys/class/leds`.
- Binary size must be watched as `crates/easymesh` lands; non-extender managers stay stopped in `Agent` mode to keep extender RAM low.
- Issues #106, #107, #108, and #109 are updated to follow this design.

## Alternatives

- **Embed `prplMesh` directly:** Rejected because `beerocks`, `libmapf`, and `ambiorix` exceed RAM and binary budgets and duplicate existing `hostapd` and `DataElements` code.
- **Proprietary mesh protocol:** Rejected because it prevents third-party extender interop and forces controllers onto custom data models.
- **Separate trimmed extender image by default:** Rejected for 0.3.0 because split SquashFS gives ample flash headroom, stopping unused managers keeps `Agent` RAM low, and one signed image per model simplifies fleet upgrades.
- **Gateway-only USP with custom LAN firmware relay:** Rejected because dial-out MQTT/TLS USP already traverses NAT cleanly and reuses the proven signed A/B OTA pipeline without a second upgrade transport.
- **Auto-trust any EasyMesh agent on LAN Ethernet:** Rejected because a rogue access point plugged into a home port could harvest WPA3 credentials; deny by default with a timed button/USP window or pre-approved allowlist protects the network.
- **Distributed agent-local steering:** Rejected as the default because a single controller with the multi-AP view avoids ping-ponging clients between access points.
- **Software-only Layer 2 extender forwarding:** Rejected as the target design because modern FTTx chips include PPE/WED hardware offload that keeps throughput high and CPU load low across wireless and wired backhauls.
