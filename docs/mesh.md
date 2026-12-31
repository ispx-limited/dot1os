# Multi-AP mesh and extenders

This note records the research and design rules behind [0048](decisions/0048-extenders-speak-easymesh-and-run-the-same-image.md) for Multi-AP mesh and extenders in milestone 0.3.0 and later.

## Standards and reference implementations

dot1os builds on open Multi-AP standards and studies mature open-source stacks as protocol references and interop test peers:

- [Wi-Fi EasyMesh Specification v6.1](https://www.wi-fi.org/system/files/Wi-Fi%20EasyMesh%20Specification%20v6.1.pdf) and the [EasyMesh Technology Overview](https://www.wi-fi.org/system/files/Wi-Fi_CERTIFIED_EasyMesh_Technology_Overview_202401.pdf) for roles, onboarding, TLVs, metrics, backhaul, VLAN traffic separation, and steering.
- [IEEE 1905.1-2013](https://standards.ieee.org/ieee/1905.1/4995/) (with 1905.1a-2014 extensions) for the Layer 2.5 control transport (`0x893a`), neighbor discovery, topology, and link metrics.
- [Broadband Forum TR-181 Issue 2](https://device-data-model.broadband-forum.org/) (2.22.0) for `Device.WiFi.DataElements.` and `Device.Hosts.Host.{i}.`. The older `Device.WiFi.MultiAP.` subtree and `MultiAPDevice.Backhaul.LinkType` are deleted in 2.22.0 and are not used.
- [prplMesh](https://gitlab.com/prpl-foundation/prplmesh/prplMesh) for agent and controller state machines, WPS onboarding flows, WSC M1/M2 quirks, and interop fixes.
- [RDK-B Unified-WiFi-Mesh-Software](https://github.com/rdkcentral/Unified-WiFi-Mesh-Software) for EasyMesh controller and agent behaviors on gateway platforms.
- [IOPSYS EasyMesh components](https://dev.iopsys.eu/iopsys/) (`ieee1905d`, `map-agent`, `map-controller`) for compact C reference handling of 1905 CMDUs, TLV parsing, and interop edge cases.
- [OpenWrt hardware offload docs](https://openwrt.org/) for Wireless Ethernet Dispatch (WED) with `mt76` drivers and eBPF-assisted Layer 2 bridge flow offload (`bridger`).

## Reference-first compatibility discipline

Third-party EasyMesh interoperability rarely fails on the happy path. It fails on subtle TLV encoding, bit ordering, fragmentation, and state-machine quirks that mature stacks have already encountered and fixed in the field.

Before implementing any EasyMesh sub-protocol in dot1os, contributors must:

1. Inspect the corresponding code and fix history in `prplMesh`, RDK-B `Unified-WiFi-Mesh-Software`, and IOPSYS.
2. Cover 1905 CMDU/TLV codecs, WSC M1/M2 and Multi-AP Extension subelement flags, 4-address WDS and VLAN traffic separation, channel selection and DFS, steering and unassociated STA measurements, and TR-181 `DataElements` mapping.
3. Capture known wire quirks as deterministic golden-packet tests in `crates/easymesh`.
4. Run bidirectional container interop against reference EasyMesh stacks (`prplMesh` or IOPSYS peers) before claiming support on real hardware.

## Why compact Rust instead of embedding prplMesh

Embedding `prplMesh` directly brings a large C++ runtime (`beerocks`, `libmapf`, `ambiorix`) that exceeds dot1os RAM and binary targets and duplicates existing `hostapd` and `DataElements` code.

Instead, dot1os splits mesh support cleanly:

- A hardware-free `crates/easymesh` library crate containing the IEEE 1905.1 codec, CMDU fragmentation and deduplication, WSC M1/M2 crypto, TLV parsers, and controller/agent state machines.
- An isolated `mesh` manager holding only the `packets` right for raw `0x893a` Layer 2 frames. It owns `Device.WiFi.DataElements.` and coordinates with `wifi`, `network`, and `dhcp` over the `core` bus.

Measured headroom at the time of this decision:

- ARMv7 `dot1os` check limit in `Makefile`: `5,270,000` bytes (with `4,616,192` of `33,554,432` bytes used on the WHW03 V2 split SquashFS volume, leaving `28.94 MB` free).
- ARM64 `dot1os` check limit in `Makefile`: `6,350,000` bytes (with `4,567,040` of `33,554,432` bytes used on the Cudy WR3000H v1 split SquashFS volume).

## Release staging

- **0.3.0 (EasyMesh R1 and R2 core):** 1905 discovery and topology, WSC M1/M2 autoconfiguration, Ethernet and 4-address WDS wireless backhaul, AP/STA/link and unassociated-STA metrics, BTM and Client Association Control steering, VLAN traffic separation, and TR-181 Data Elements R2.
- **Follow-up before 1.0.0 (EasyMesh R3):** DPP onboarding (Wi-Fi Easy Connect) and 1905-layer encryption.
- **After 1.0.0 (EasyMesh R6):** Wi-Fi 7 AP MLD and bSTA MLD configuration and affiliated link metrics.

## Unified image, roles, onboarding, and USP

### One image and safe role entry

Each router model ships one unified `dot1os` image with a runtime role setting: `Controller`, `Agent`, or `Auto`.

- In `Agent` mode, WAN, NAT, firewall-WAN, DHCP server, DNS relay, and OCI `apps` stay stopped so idle RAM stays low while preserving one signed OTA artifact per board ([0038](decisions/0038-whoever-makes-an-image-signs-it.md), [0043](decisions/0043-the-kernel-and-the-system-live-in-separate-slots.md)).
- Cargo feature boundaries stay clean so a trimmed extender-only binary can still be produced later if sub-64 MB RAM extender-only hardware is ever targeted.
- `isp.toml` sets the SKU default (`Controller` for gateways, `Agent` for extenders, `Auto` for dual-purpose units).
- On a factory-unconfigured `Auto` unit with no WAN link, hearing a 1905 Controller on Ethernet or holding the WPS/Pair button (`gpio-keys`) for 3 to 5 seconds switches it to `Agent` mode and starts onboarding. An already-configured gateway never flips to `Agent` on a WAN outage.
- Role can always be forced via `isp.toml`, USP `ControllerOperationMode`, or `dot1oscli`.

### Deny-by-default onboarding

Both Ethernet and Wi-Fi links deny onboarding by default:

- WSC M2 credentials are issued only during an explicit timed onboarding window (physical WPS/Pair button or standard USP `Device.WiFi.DataElements.Network.Device.{i}.InitiateWPSPBC()`) or when the extender's AL-MAC or serial number is on an ISP pre-approved allowlist pushed over USP.
- Accepted joins emit `Device.WiFi.DataElements.Network.AgentOnboard!`.
- Unapproved AP-Autoconfiguration Search attempts are rejected and recorded as a fault event.

### Hybrid USP management without STUN or XMPP

dot1os uses TR-369 (USP) over outbound MQTT with TLS ([0018](decisions/0018-usp-is-the-only-way-to-manage-a-gateway.md)), so neither STUN nor XMPP is required to reach nodes behind NAT.

- The gateway runs the EasyMesh Controller and aggregates every mesh node (dot1os or third-party) under `Device.WiFi.DataElements.Network.Device.{i}.`.
- Once a dot1os extender acquires a LAN IP over DHCP, it also opens its own dial-out MQTT over TLS USP session to the provider broker. Signed A/B `Download()` and `Activate()` upgrades, diagnostics, and `dot1oscli` reuse the exact same pipeline as the gateway with zero inbound ports.

## Backhaul links and hardware offload

### Topology and radio assignment

- Support both Ethernet (Logical Ethernet Link) and 4-address WDS wireless backhaul.
- Prefer Ethernet automatically when plugged in, with Layer 2 loop prevention when both wired and wireless paths exist.
- On tri-band or higher hardware (for example 2.4, 5, and 6 GHz, or dual 5 GHz), a radio may be dedicated to backhaul while the remaining radios serve clients. On dual-band hardware, 5 GHz carries both fronthaul and backhaul.
- Prefer star topology and cap wireless hops at 2.

### Hardware offload across backhauls

Mesh forwarding must not fall back to pure software when the chipset provides hardware acceleration. All offload wiring lives behind the chipset and hardware backend boundary ([0016](decisions/0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)) with automatic software fallback per chip:

1. **Gateway L3 NAT to wired backhaul:** Already accelerated by `nftables` `NFT_FLOWTABLE_HW_OFFLOAD` with leaf-port expansion over bridges, VLANs, and DSA ports.
2. **Gateway L3 NAT to Wi-Fi fronthaul and backhaul:** Enable chipset Wireless Ethernet Dispatch (such as `mt7915e` or `mt7996e` WED options in `dot1os-linux` chip configs where supported) and register wireless and 4-address interfaces in the flowtable, falling back cleanly to software flowtables when a driver declines hardware offload.
3. **Extender Layer 2 bridged forwarding (Wi-Fi client to Ethernet or 4-address WDS backhaul):** DSA switch hardware FDB offload handles Ethernet-to-Ethernet. Because Layer 3 `nftables` forward hooks do not fire on a pure Layer 2 bridge, integrate kernel Layer 2 flow offload into the chipset PPE/WED path (following OpenWrt's `bridger` eBPF/tc plus `nf_flow_table` model or native kernel bridge flow offload where supported by the chip).

Mandatory correctness rules for hardware offload in a mesh:

- Flush or expire stale PPE/WED hardware flow entries immediately on client roam (`Disassociated!`), BTM steer, or backhaul topology change so roamed clients are never blackholed.
- Verify hardware flow byte and packet counters sync back into Linux netdev counters so `DataElements` and interface statistics stay accurate.
- Benchmark throughput, CPU utilization, latency, jitter, and roam packet loss with offload enabled versus disabled on real hardware (#107, #109).

## TR-181 DataElements invariants

Common vendor defects in EasyMesh and TR-181 implementations are captured as explicit invariants in dot1os:

- **Non-deleted paths only:** Populate TR-181 2.22.0 paths (`Device.{i}.BackhaulMACAddress`, `BackhaulALID`, `BackhaulMediaType`, `BackhaulPHYRate`, `MultiAPDevice.Backhaul.Stats.`, `ControllerOperationMode`, `InitiateWPSPBC()`, `AgentOnboard!`, `BackhaulChange!`). Never expose deleted `Device.WiFi.MultiAP.*` or deleted `MultiAPDevice.Backhaul.LinkType`.
- **No hardcoded backhaul SSID names:** Use a hidden random per-home backhaul SSID and set `BSS.{i}.BackhaulUse` and `FronthaulUse` booleans explicitly. External controllers must never have to regex-match SSID names such as `<ssid>bh`.
- **No multi-table correlation for extender clients:** Populate `IPV4Address`, `IPV6Address`, and `Hostname` directly on every `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.` row (for gateway and extender clients alike, fed from gateway `dhcp` leases). Also expose a synced `Device.Hosts.Host.{i}.` table on the gateway covering wired and wireless hosts.
- **Strict RCPI encoding and clean lifetimes:** Encode `STA.{i}.SignalStrength` as IEEE 802.11 RCPI (`0..220`, where `dBm = RCPI / 2 - 110`, and `255` for unmeasured). Never emit `0` as a placeholder. Remove disassociated stations promptly and emit `Disassociated!`.
- **Explicit operating classes:** Populate `CurrentOperatingClasses` and radio capabilities on every radio so band and channel width are never guessed from radio indices.

## Implementation risks

- **IEEE 1905.1 wire edge cases:** CMDU fragmentation over a 1500-byte MTU, MID deduplication, multicast relay loops, and preserving unknown or vendor TLVs.
- **WSC M1/M2 and Multi-AP Extension subelement bits:** A wrong bit or attribute order causes third-party agents to reject autoconfiguration silently.
- **4-address WDS, VLANs, and loop prevention:** Dynamic 4-address bridge port handling differs across `mt76`, `ath10k`, and `mac80211_hwsim`, and plugging Ethernet into a wireless extender creates an immediate Layer 2 loop without prevention.
- **Off-channel scanning and DFS:** Unassociated STA off-channel listening can stall active traffic on some radios, and uncoordinated 5 GHz DFS channel switches break wireless backhaul.
- **Flow offload desync:** Stale PPE/WED entries after a client roams between APs or switches from wireless to wired backhaul drop packets until flushed.
- **Size and RAM limits:** Keep `crates/easymesh` compact with zero duplicated crypto ([0025](decisions/0025-openssl-is-the-one-cryptography-library.md)) and stop non-extender managers in `Agent` mode.

## Verification and certification ladder

1. **Pure-Rust unit and schema tests:** Golden-packet tests for IEEE 1905.1 TLVs, CMDU fragmentation, WSC M1/M2 crypto, state machines, and BBF TR-181 2.22.0 `DataElements` validation.
2. **Virtual multi-AP lab (#104):** `mac80211_hwsim` plus containerlab running dot1os-to-dot1os and bidirectional cross-interop against containerized `prplMesh` or IOPSYS reference peers.
3. **Real hardware soak (#109):** Dual-unit dot1os hardware plus at least one third-party EasyMesh-certified extender, including wired/wireless failover, VLAN separation, client roaming, direct dial-out OTA upgrade of a dot1os extender, and hardware offload benchmarks (enabled versus disabled).
4. **Formal certification:** Wi-Fi Alliance EasyMesh and Data Elements certification testbed targeted for 1.0.0 and commercialization rather than blocking 0.3.0.
