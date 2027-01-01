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

### Verified wire-format invariants and reference peer status

Pure-Rust onboarding in `crates/easymesh` and `crates/mesh` (#106) was checked against IEEE 1905.1-2013 Table 6-6, Wi-Fi EasyMesh Specification v6.1, `prplMesh`, RDK-B `Unified-WiFi-Mesh-Software`, and IOPSYS (`ieee1905d`, `map-agent`, `map-controller`):

- EtherType `0x893a` with multicast destination `01:80:c2:00:00:13`, bound per port via `AF_PACKET` because Linux bridges drop link-local `01:80:c2:00:00:13` frames.
- AP-Autoconfiguration TLVs `0x0d` (`SearchedRole`), `0x0e` (`AutoconfigFreqBand`), `0x0f` (`SupportedRole`), `0x10` (`SupportedFreqBand`), `0x11` (`WSC`), `0x80` (`SupportedService`), `0x81` (`SearchedService`), `0x82` (`AP Radio Identifier`), `0x84` (`AP Operational BSS`), and `0xb3` (`Multi-AP Profile`). Unknown and vendor-specific (`0x0b`) TLVs are preserved untouched during fragmentation and reassembly.
- WSC DH Group 5 (1536-bit RFC 3526 MODP) public keys are zero-padded left to 192 bytes, and peer public keys are range-checked to `[2, p - 2]`. Modular exponentiation runs directly through OpenSSL `BigNum::mod_exp` so the stripped router OpenSSL build keeps `no-dh`.
- WFA Vendor Extension (`0x1049`, OUI `00:37:2a`) parsers skip unknown or trailing subelements so Profile-2/3/4 extensions never break Profile-1/2 onboarding. Multi-AP Extension subelement `0x06` packs `bSTA` (`0x80`), `Backhaul BSS` (`0x40`), `Fronthaul BSS` (`0x20`), and `Tear Down` (`0x10`).
- `kdf_256` uses `"Wi-Fi Easy and Secure Key Derivation"` to derive `auth_key` (32), `key_wrap_key` (16), and `emsk` (32).
- Back-to-back multi-band `AP-Autoconfiguration Renew` frames are coalesced on the agent while WSC discovery is already in flight so earlier `pending_m1` contexts are not overwritten.

Automated third-party peer interop in CI awaits a reproducible container build of current `prplMesh` or IOPSYS `map-agent`: `prplmesh-runner:latest` and recent CI tags (`179525360`) on GitLab are 2020-07-01 Ubuntu dependency base images without compiled EasyMesh binaries, `iopsys/dockeropsys:latest` is from 2020-06-24, and current IOPSYS `ieee1905`/`map-agent` require OpenWrt `libubox`, `libubus`, `libuci`, `ubusd`, and `uci`. Today `labs/mesh/` validates dot1os Controller-to-Agent onboarding, raw `0x893a` stranger rejection, direct dial-out MQTT USP from both nodes, passphrase rotation via `Renew`, and restart persistence.

### Backhaul wire-format invariants (#107)

Wireless backhaul, traffic separation, and anti-flapping code in `crates/easymesh`, `crates/wifi`, `crates/network`, `crates/firewall`, and `crates/mesh` was verified against Wi-Fi EasyMesh v6.1, IEEE 1905.1-2013, and `prplMesh` headers (`eTlvTypeMap.h`, `eMessageType.h`, `tlvf`):

- CMDUs: `Link Metric Query` (`0x0005`), `Link Metric Response` (`0x0006`), `Multi-AP Policy Config Request` (`0x8003`), `Operating Channel Report` (`0x8008`), `Backhaul Steering Request` (`0x8019`), and `Backhaul Steering Response` (`0x801a`).
- TLVs: `TxLinkMetric` (`0x09`), `RxLinkMetric` (`0x0a`), `OperatingChannelReport` (`0x8f`), `BackhaulSteeringRequest` (`0x9e`), `BackhaulSteeringResponse` (`0x9f`), `Default8021QSettings` (`0xb5`), `TrafficSeparationPolicy` (`0xb6`), and `BackhaulBssConfiguration` (`0xd0`).
- Backhaul credentials use a random 16-hex-character hidden SSID (`ignore_broadcast_ssid=1`, `multi_ap=1`, never derived from the fronthaul SSID or suffixed with `bh`) and a random 32-character WPA3-SAE passphrase.
- Embedded `wpa_supplicant` is built alongside `hostapd` as a relocatable, symbol-localized archive (`libwpasupplicant.a`) with `wpa_supplicant_main` as its sole global symbol ([0032](decisions/0032-one-program-one-openssl-and-whose-word-counts.md)) and dispatched from `dot1os wpa_supplicant`. It omits `CONFIG_CTRL_IFACE`, RC4, TKIP, stdout debug, config write, and config blobs, and links with `--gc-sections` and `--strip-debug` (5,725,404 bytes ARMv7, +333,848 bytes vs #106; 6,941,896 bytes ARM64, +517,032 bytes vs #106).
- Single-channel AP + 4-address WDS backhaul STA operation holds colocated APs off while an active `bsta` is unlinked so `wpa_supplicant` can scan and follow the Controller across channel changes (for example `36` to `44`), then restarts colocated APs on the parent's channel.
- Dynamic kernel-created WDS child interfaces (`wifi*.sta*`) inherit bridge membership and VLAN tags from their parent Wi-Fi port, and `network` keys its cached bridge VLAN state by `(ifindex, members)` so recreated interfaces reusing the same name re-receive VLAN programming.
- Agents without a `Device.WiFi.EndPoint.1.` row skip backhaul `EndPoint.1.` writes so Ethernet-only extenders still apply 5 GHz fronthaul commits atomically.
- In `labs/mesh-backhaul/`, `scripts/hwsim.py` acknowledges transmitted 802.11 frames unconditionally (`TX_INFO_OK`), so the client phone re-associates cleanly after the Controller and `ext1` move from channel `36` to channel `44`.

### Client steering and unified host invariants (#108)

AP/STA metric collection, cross-AP client steering, and unified host correlation in `crates/easymesh`, `crates/mesh`, `crates/wifi`, `crates/dhcp`, and `crates/firewall` follow Wi-Fi EasyMesh R2 and TR-181 2.22.0:

- CMDUs: `AP Metrics Query/Response` (`0x800b`/`0x800c`), `Associated STA Link Metrics Query/Response` (`0x800d`/`0x800e`), `Unassociated STA Link Metrics Query/Response` (`0x800f`/`0x8010`), `Beacon Metrics Query/Response` (`0x8011`/`0x8012`), `Client Steering Request` (`0x8014`), `Client Steering BTM Report` (`0x8015`), `Client Association Control Request` (`0x8016`), and `Steering Completed` (`0x8017`).
- TLVs: `AP Metrics` (`0x94`), `Associated STA Link Metrics` (`0x96`), `Unassociated STA Link Metrics Query/Response` (`0x97`/`0x98`), `Beacon Metrics Query/Response` (`0x99`/`0x9a`), `Steering Request` (`0x9b`), `Steering BTM Report` (`0x9c`), and `Client Association Control Request` (`0x9d`, `0x00` block and `0x01` unblock).
- Linux bridge `AF_PACKET` binding: `__netif_receive_skb_core()` delivers specific-EtherType (`0x893a`, `ptype_base`) `AF_PACKET` sockets after `br_handle_frame()` rewrites `skb->dev` to the master bridge. Enslaved Ethernet and WDS ports drop `0x893a` delivery, so `mesh` resolves each enslaved port to its master bridge (`br1`) via `/sys/class/net/<port>/master` and excludes unbridged management ports (such as container `eth0`).
- Local AL-MAC stability: `local_al_mac` ignores ephemeral bridge interfaces and prefers Ethernet interface addresses. The Controller also maps enrolled peer L2 source addresses to AL-MACs so CMDUs omitting `Tlv::AlMac` still resolve.
- Steering discipline (`ClientSteerer`): measured-first selection (`Unassociated STA` and 802.11k Beacon Report observations) with unmeasured peer fallback only when a client falls below `weak_rcpi` (preferring 5/6 GHz over 2.4 GHz when unmeasured). Dwell window is `4 s` across at least two samples, busy hold-off is `6 Mbps` unless RCPI is below `60` (`-80 dBm`), `disassoc_timer` is set 2 s past `BTM_WAIT` (`5 s`) so `AssocControl` fallback fires deterministically ahead of the AP backstop, and cooldowns prevent ping-ponging (`60 s` moved escalating to `300 s` and `1800 s` on repeated moves from the same radio within `10 min`, `300 s` failed, `24 h` after 3 failures). Local `wifi` band steering defers (`Policy::Never`) whenever `Role` is `Agent` or the Controller has an enrolled Agent, so intra-node 2.4 GHz fallback never preempts cross-AP mesh steering.
- Beacon report sequencing: off-channel internal `wifi.AccessPoint.{i}.ReqBeacon()` queries run only after `ClientSteerer::tick` and action dispatch, skip any client that is active or in cooldown, and target each peer BSS `(op_class, channel)` rather than sweeping channel `0`. `REQ_BEACON` and `BSS_TM_REQ` Neighbor Reports map 80/160 MHz center-frequency operating classes down to their IEEE 802.11 Table E-4 20 MHz primary class (`128` to `124` for channel `153`), with active 50 TU LE duration (`3200`), wildcard BSSID, and reporting detail `020100`. The Controller sends `Beacon Metrics Query` (`0x8011`) to serving Agents for clients below `-55 dBm` (`RCPI 110`) every `12 s`, Agents reply asynchronously via `0x8012` when internal `wifi.BeaconReport!` arrives, measured candidates are scoped per `sta_mac` (and stored in standard `STA.{i}.MeasurementReport`), and opportunistic steers above `weak_rcpi` (`-70 dBm`) send gentle BTM (`disassoc_imminent=false`, `mbo=0:0:0`) with no `AssocControl` kick if declined.
- Ghost-STA suppression and flowtable flush: local `STA` rows are suppressed while an Agent reports that MAC in `remote_stas` (cleared on local `Associated!`). Steering emits `Device.WiFi.DataElements.Network.X_ISPX-CO_ClientSteered!`, and `firewall` flushes the flowtable on `BackhaulChange!`, `Disassociated!`, `Steered!`, and `X_ISPX-CO_ClientSteered!`.
- Strict RCPI and host correlation: `dhcp` publishes DHCPv4 Option 12 hostnames as hex under `Device.DHCPv4.Server.Pool.{i}.Client.{i}.Option.{i}.`. `mesh` correlates Option 12, ARP, and IPv6 neighbor discovery directly into `DataElements` `STA` rows (strict RCPI `0..220` or `255` unmeasured) and `Device.Hosts.Host.{i}.` (linking wireless hosts to their `AssociatedDevice` row).
- Measured `mac80211_hwsim` roam latency without 802.11r: `0` to `1` missed ping at `200 ms` intervals (`gap_ms=0` to `gap_ms=200`). Whether 802.11r Fast Transition is needed stays deferred to real-hardware measurement in #109.
- Real-hardware mesh invariants (#109): `mesh` resolves TR-181 search-expression references (`[Alias=="..."]`, `[Name=="..."]`) whenever reading `LowerLayers` or `SSIDReference`; `is_uplink_eth_up()` checks bridged non-WAN Ethernet ports from `Device.Bridging.Bridge.{i}.Port.` rather than hardcoding `eth1` (preventing simultaneous wired and 4-address WDS backhaul loops); `OperatingChannelReport` updates remote BSS operating classes per `ruid` rather than overwriting every radio on an agent; `CurrentOperatingClassProfile` timestamps refresh once NTP syncs past `Time(None)`; and local `bus.find` strips `cpe-` from radio aliases so `Radio.` rows are reused instead of duplicated.
- Port-agnostic `Agent` networking (#109): when entering `Role::Agent`, `mesh` automatically converts gateway defaults into a single-bridge extender layout (disables non-bridge `Device.IP.Interface.` rows, static `IPv4Address` entries on the bridge IP interface, and non-bridge `Device.DHCPv6.Client.` rows; points `Device.DHCPv4.Client.1.` at the bridge IP interface; and bridges remaining non-`lo`, non-`eth0` `Device.Ethernet.Interface.` ports into the primary bridge with matching `VLANPort` rows when a `VLANID` matches `PVID`). Because a subscriber may plug a local Ethernet client into a spare port on a wireless extender, `Agent` mode verifies the Controller's AL-MAC in the Linux bridge FDB (`/sys/class/net/<br>/brforward` against `brport/port_no`) and sends multicast `AP Metrics Query` (`0x800b`) probes whenever an Ethernet port comes up without seeing the Controller on it. On DSA and wireless platforms, single-bridge `Agent` mode keeps switch-to-switch traffic in `switchdev` and leaves L2 Wi-Fi/WDS offload compatible with `bridger`-style eBPF/tc-to-`nf_flow_table` (PPE and WED) acceleration beneath the bridge.
- Upstream reference audit fixes (#109): verified against `prplMesh` (`3122dc1`), `iopsys/map-agent` (`1b58074`), `iopsys/map-controller` (`3b9b1f5`), `iopsys/ieee1905` (`50e1c97`), OpenWrt `package/network/services/hostapd` (`c7f7e5c`), and `nbd168/bridger` (`8c0806b`), grounded in the live Cudy WR3000H v1 plus Linksys WHW03 V2 `0.3.0-mesh4` downstairs wireless WDS baseline (`331 Mbps` down, `87.2 Mbps` up, `17 ms` ping, `3 ms` jitter, `301.5 MB` RX / `150.4 MB` TX, `0` errors):
  - `read_current_op_class()` prefers live `ChannelsInUse` over configured `Channel`, and `channel_to_op_class(band, channel, bw_mhz)` encodes 20/40/80/160 MHz operating classes (for example `128` for 80 MHz channel `153`).
  - `BSS_TM_REQ` sends `bssid_info=0x0000008f`, bandwidth/standard-aware `phy_type` (`7` HT, `9` VHT, `14` HE), and `mbo=0:100:0` (`0:0:0` when advisory). `UnassocReport` matches strictly on `(agent, channel, ssid)` without falling back to another SSID.
  - Enrolled Agents stay `Configured` / `Joined` across early reboots before `wifi` finishes loading `AccessPoint.` rows, deferring M2 profile commits until AP rows exist; Controller authorizes enrolled Agents on both `al_mac` and `src` and restores `JoinState` after transient WPS status windows expire.
  - `image/tools/hostapd.config` enables `CONFIG_MBO=y` and `CONFIG_WPS=y`; `client.config` enables `CONFIG_WPS=y` and `CONFIG_CTRL_IFACE=y`. Fronthaul APs (`HaulType = "Fronthaul"`) receive `multi_ap_backhaul_ssid` and `multi_ap_backhaul_wpa_passphrase` when a backhaul BSS is active, `Device.WiFi.AccessPoint.{i}.WPS.InitiateWPSPBC()` dispatches `WPS_PBC` on APs, and internal `wifi.EndPoint.{i}.WpsPbc()` dispatches `WPS_PBC multi_ap=1` on `EndPoint.{i}.`.
  - Added `BackhaulBlacklist` (4 failed `bsta` joins in 120 s block for 120 s), `DfsFallbackGuard` (holds island teardown on its own timer during radar fallback), and L3 retry settle reset on `bsta1` transitions; `TLV_AKM_SUITE_CAPABILITIES` (`0xcc`) filters WSC M2 credentials by advertised AKMs; `TLV_DEVICE_IDENTIFICATION` (`0x15`) populates `Device.{2+}.Manufacturer` and `ManufacturerModel`; `BackhaulMediaType` reports `IEEE 802.11ac` (`0x0105`) vs `IEEE 802.11ax` (`0x0107`); and `build_hosts()` excludes enrolled Agent AL-MACs and locally administered sibling `bsta` MACs from wired Ethernet host rows.
  - Note on Herder async `Operate`: `dot1os` answers `X_ISPX-CO_ReplayEvents()` and `InitiateWPSPBC()` with TR-369 async `OperateResp` (`req_obj_path`) followed by `OperationComplete!`; Herder task correlation for `dispatched` timeouts is tracked separately on the controller side.

## Why compact Rust instead of embedding prplMesh

Embedding `prplMesh` directly brings a large C++ runtime (`beerocks`, `libmapf`, `ambiorix`) that exceeds dot1os RAM and binary targets and duplicates existing `hostapd` and `DataElements` code.

Instead, dot1os splits mesh support cleanly:

- A hardware-free `crates/easymesh` library crate containing the IEEE 1905.1 codec, CMDU fragmentation and deduplication, WSC M1/M2 crypto, TLV parsers, and controller/agent state machines.
- An isolated `mesh` manager holding only the `packets` right for raw `0x893a` Layer 2 frames. It owns `Device.WiFi.DataElements.` and coordinates with `wifi`, `network`, and `dhcp` over the `core` bus.

Measured headroom at the time of this decision:

- ARMv7 `dot1os` check limit in `Makefile`: `5,270,000` bytes (with `4,616,192` of `33,554,432` bytes used on the WHW03 V2 split SquashFS volume, leaving `28.94 MB` free).
- ARM64 `dot1os` check limit in `Makefile`: `6,350,000` bytes (with `4,567,040` of `33,554,432` bytes used on the Cudy WR3000H v1 split SquashFS volume).

## Status

- **Implemented and tested (#106):** `crates/easymesh` (IEEE 1905.1 CMDU codec, fragmentation/reassembly, MID deduplication, WSC M1/M2 with DH Group 5 `BigNum::mod_exp`, `Controller`/`Agent`/`Auto` state machines, allowlist and timed WPS PBC onboarding, `Renew` rotation), isolated `mesh` manager (`packets` right only, `reads_secrets` for `Device.WiFi.AccessPoint.`, `KEY_WPS_BUTTON` watcher), `agent_off` runtime pausing of router-only managers (`dhcp-server`, `ppp`, `apps`, `firewall`) in `Agent` mode, `wps` and `mesh` LED triggers watching `Device.WiFi.DataElements.`, and the `labs/mesh/` end-to-end containerlab test suite (dual-band WPA3 onboarding, raw-1905 stranger rejection, direct dial-out MQTT USP from both nodes, `Renew` rotation, and restart persistence).
- **Implemented and tested (#107):** Embedded `wpa_supplicant` (`libwpasupplicant.a`) with 4-address WDS backhaul (`Device.WiFi.EndPoint.` referencing `Device.WiFi.SSID.` with `Upstream = true`), random hidden per-home backhaul SSIDs (`DataElements.Network.SSID.{i}.HaulType` and `BSS.{i}.{BackhaulUse,FronthaulUse}`), `Default8021Q.{i}.` / `SSIDtoVIDMapping.{i}.` / `SetTrafficSeparation()` 802.1Q policy push, dynamic `wifi*.sta*` bridge and VLAN inheritance with `(ifindex, members)` tracking, `BackhaulChange!` offload sync/flush hooks in `network` and `firewall`, Ethernet flap debounce and loop prevention (`X_ISPX-CO_EthDebounceSec`), periodic `0x0006` link metrics and `MultiAPDevice.Backhaul.Stats.`, `TopologySteerer` anti-flapping policy (`SteerWiFiBackhaul()`), and the `labs/mesh-backhaul/` end-to-end containerlab test suite (51/51 checks passing, plus `labs/mesh/` 42/42 passing).
- **Implemented and tested (#108):** EasyMesh R2 AP/STA/unassociated/beacon metric and steering CMDUs (`0x800b` to `0x8017`, TLVs `0x94` to `0x9d`), `ClientSteerer` (measured-first selection, dwell, busy hold-off, BTM then `AssocControl` fallback, cooldown and 24 h backoff), standard `STA.{i}.ClientSteer()`, `DataElements.Network.STABlock.{i}.`, `STA.{i}.MeasurementReport`, and `DataElements.Network.SetSSID()`, internal `wifi.` bus hooks (`wifi.AccessPoint.{i}.{Steer,AssocControl,ReqBeacon}()`, `wifi.EndPoint.{i}.{Steer,WpsPbc}()`, `wifi.BeaconReport!`) with flowtable flush in `firewall`, master-bridge `AF_PACKET` binding (`br1`), DHCPv4 Option 12 hex export, strict RCPI `0..220`/`255`, unified `Device.Hosts.Host.{i}.` correlation across Ethernet and Wi-Fi, ghost-STA suppression, and the `labs/mesh-steer/` end-to-end containerlab test suite (including R2 peer wire checks).
- **Planned (#109):** Dual-unit hardware soak, WED/PPE offload benchmarks, third-party EasyMesh extender interop, and real-hardware roam gap measurement to settle whether 802.11r FT is needed.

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

### LED feedback in a mesh

The `led` manager stays decoupled from `mesh` by watching `Device.WiFi.DataElements.` over the `core` bus alongside its existing watched prefixes. `mesh` never touches `/sys/class/leds` directly.

- **`wps` trigger (dedicated WPS LEDs):** Off when idle (`WPS.Status = Configured` or `Disabled`). Blinking during the 120-second pairing window (`WPS.Status = InProgress`), whether triggered by the physical button or USP `InitiateWPSPBC()`. Brief solid confirmation on join (`AgentOnboard!`), and rapid fault blink on timeout, `WPS.Status = Error`, or a rejected join.
- **`mesh` trigger (extender status or online LEDs):** In `Agent` mode, WAN is off by design so a `wan`-triggered LED would stay dark. A `mesh` trigger pulses slowly while unconfigured or searching, blinks fast during `WPS.Status = InProgress` (covering single-LED boards with no separate WPS LED), stays solid when backhaul is healthy (Ethernet or Wi-Fi RCPI above -65 dBm), shows a warning color or slow warning blink when Wi-Fi backhaul is weak (RCPI below -70 dBm, guiding physical placement), and shows a fault color or fast fault blink when backhaul is down.
- **Remote locate and night mode:** TR-181 `Device.LEDs.LED.{i}.CycleElement.{i}.` overrides default triggers over an extender's direct USP session to identify a specific node, and `Device.LEDs.BrightnessLimiter` dims or disables LEDs across every node.

## Backhaul links and hardware offload

### Topology and radio assignment

- Support both Ethernet (Logical Ethernet Link) and 4-address WDS wireless backhaul.
- Prefer Ethernet automatically when plugged in, with Layer 2 loop prevention when both wired and wireless paths exist.
- On tri-band or higher hardware (for example 2.4, 5, and 6 GHz, or dual 5 GHz), a radio may be dedicated to backhaul while the remaining radios serve clients. On dual-band hardware, 5 GHz carries both fronthaul and backhaul.
- Prefer star topology and cap wireless hops at 2.

### Backhaul stability and anti-flapping

Without explicit damping, a mesh with a gateway and multiple extenders will flip an extender back and forth between parents whenever signal strength fluctuates near a threshold, or form a parent cycle.

- **Controller-only parent selection:** Joined agents do not autonomously hop between parents; they only re-scan on hard backhaul link loss. Only the EasyMesh Controller issues a `Backhaul Steering Request` (`SteerWiFiBackhaul()`).
- **Hop penalty, hysteresis, and sustained dwell:** Prefer a direct 1-hop star link to the gateway over a 2-hop chain. Steer an extender to a new parent only when the candidate beats the current path by a clear hysteresis margin (for example at least 10 to 15 dB RCPI or net effective throughput after accounting for the shared-radio hop penalty) sustained across multiple consecutive metric intervals, never on a single noisy sample.
- **Per-agent cooldown and churn guard:** Lock an extender's parent for a cooldown period (for example 5 to 10 minutes, unless the active backhaul drops) after any backhaul steer or parent change. Apply a longer backoff against steering back to the just-left parent, and track the `BackhaulChange!` rate to flag topology churn.
- **Cycle prevention before steering:** Before steering agent A to parent B, verify B is not a descendant of A in the 1905 topology tree and that `hop_count(B) + 1 <= 2`, preventing mutual-parent loops.
- **Ethernet link debounce:** Debounce brief Ethernet link flaps before falling back to wireless backhaul so a loose cable or switch renegotiation does not oscillate the backhaul path.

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
- **Backhaul topology oscillation:** An extender can flip repeatedly between the gateway and another extender when RSSI hovers near a threshold, or form a parent cycle unless controller-only selection, hysteresis, cooldowns, and DAG checks are enforced.
- **Size and RAM limits:** Keep `crates/easymesh` compact with zero duplicated crypto ([0025](decisions/0025-openssl-is-the-one-cryptography-library.md)) and stop non-extender managers in `Agent` mode.

## Verification and certification ladder

1. **Pure-Rust unit and schema tests:** Golden-packet tests for IEEE 1905.1 TLVs, CMDU fragmentation, WSC M1/M2 crypto, state machines, and BBF TR-181 2.22.0 `DataElements` validation.
2. **Virtual multi-AP lab (#104):** `mac80211_hwsim` plus containerlab running dot1os-to-dot1os and bidirectional cross-interop against containerized `prplMesh` or IOPSYS reference peers.
3. **Real hardware soak (#109):** Dual-unit dot1os hardware plus at least one third-party EasyMesh-certified extender, including wired/wireless failover, VLAN separation, client roaming, direct dial-out OTA upgrade of a dot1os extender, and hardware offload benchmarks (enabled versus disabled).
4. **Formal certification:** Wi-Fi Alliance EasyMesh and Data Elements certification testbed targeted for 1.0.0 and commercialization rather than blocking 0.3.0.
