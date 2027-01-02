# Roadmap to 1.0.0

What we are building towards, what works today, and what comes next. Live issues are on [the board](https://github.com/orgs/ispx-limited/projects/3) and in [the milestones](https://github.com/ispx-limited/dot1os/milestones). Benchmarks live on [goals.md](goals.md#measured) and [routers.md](routers.md).

## What 1.0.0 means

dot1os is the whole operating system on supported FTTx routers, with no legacy control plane underneath:

- Gigabit and multi-gigabit home traffic, wired and over Wi-Fi 6.
- Managed, diagnosed, and upgraded over USP by humans or scoped AI tools ([ai.md](ai.md)).
- Bad configuration changes and failed upgrades roll back automatically without a truck roll.
- Every [target](goals.md#targets) is measured on real hardware, proven across a 30-day multi-home soak.

## Where we are now

- **Core and security:** 17 isolated processes on one bus in a single Rust binary, atomic TR-181 commits, flash-backed state, and 90-second automatic rollback when controller reachability breaks.
- **Networking and Wi-Fi:** declarative VLANs, bridges, NAT with hardware flow offload, default-closed firewall, IPv4 port forwarding, IPv6 pinholes, QoS shaping, DSCP classification, and queue stats, DHCPv4/v6 (with RFC 9818 downstream routers), DNS relay, PPPoE, NTPv4, and multi-radio WPA3 Wi-Fi with automatic channel selection and band steering.
- **Management and apps:** multi-controller USP over TLS 1.2/1.3, `ControllerTrust.Role` permissions, per-unit password rotation, unified `isp.toml` profiles, signed A/B upgrades with 3-boot rollback, remote TR-181 diagnostics, and sandboxed OCI apps (`Device.SoftwareModules.`, USP Broker sockets, flash budgets).
- **Hardware:** 64-bit ARM (`arm64`), signed Wi-Fi 6 modules, 5.74 s boot, and 1.81 Gbps bidirectional hardware-offloaded NAT at under 1% CPU on 1 Gbps links.

## Milestones

### 0.1.0: Public foundation

- Per-unit secret boundaries on flash (#93). **Done.**
- Vulnerability reporting policy via [SECURITY.md](https://github.com/ispx-limited/dot1os/blob/main/SECURITY.md) (#94). **Done.**
- Signed A/B upgrades (#91). **Done.**
- Automated CI checks on every pull request (#85). **Done.**
- Public repository readiness and clean history (#95). **Done.**

### 0.2.0: Home-ready, OCI apps, and AI operations

- Local DNS relay with caching, `.lan` names, failover, and rebind protection (#96). **Done.**
- IPv4 port forwarding with hairpin NAT and MAC-tracked IPv6 pinholes (#98). **Done.**
- Sandboxed OCI apps (`Device.SoftwareModules.`, registry fetch, container isolation, per-app networking, USP Broker client and service sockets, persistent `ApplicationData`, UBI storage, flash wear budgets; #116, #160 to #166). **Done.**
- [Remote diagnostics](architecture.md#remote-diagnostics) and bounded in-memory logs (#99). **Done.**
- Subscriber configuration layer as a USP role (#97).
- Local operator CLI (`dot1oscli`) over a root-only TR-369 UDS socket for break-glass troubleshooting, hardware and LED discovery, and `netconsole` (#202). **Done.**
- Provider interoperability: BNG lab (#100, moved to 1.0.0), real-router PPPoE and IPv6 PD (#101), prefix persistence across restarts (#102, **Done**), mobile soak (#103).
- AI operator tooling ([ai.md](ai.md)): preflight dry-run validation (`Device.LocalAgent.X_ISPX-CO_Validate()`, #150, **Done**), JSON schema export ([schema.json](schema.json), #151, **Done**), causal fault records (#152, **Done**), central in-memory event replay (`Device.LocalAgent.X_ISPX-CO_ReplayEvents()`, #208, **Done**), external USP-to-MCP bridge and digital twins (#153).

### 0.3.0: Modern FTTx hardware, core cleanup, and Mesh

- 64-bit ARM target, signed Wi-Fi 6 modules, and bidirectional hardware flow offload (#156). **Done on 1 Gbps links** (multi-client 2.5G WAN test pending).
- TR-181 LED manager (`Device.LEDs.`, #195) and mapped board LEDs. **Done.**
- Hardware backend boundaries in `firewall` and `flash` (matching `network` and `wifi`, #155). **Done.**
- Multi-AP Mesh (#104 to #109): virtual Wi-Fi labs with `mac80211_hwsim` and containerlab (#104, **Done**); extender architecture settled in [0048](decisions/0048-extenders-speak-easymesh-and-run-the-same-image.md) and [mesh.md](mesh.md) (#105, **Done**); EasyMesh joining, deny-by-default trust, `agent_off`, `wps`/`mesh` LED triggers, and `labs/mesh/` (#106, **Done**); 4-address WDS wireless backhaul, VLAN 10/20 traffic separation, Ethernet debounce, anti-flapping policy, flow offload flush hooks, and `labs/mesh-backhaul/` (#107, **Done**); AP/STA/link metrics, controller-only client steering, unified `Device.Hosts`, and `labs/mesh-steer/` (#108, **Done**); dual-unit hardware tests (#109, **Done**).

### 0.4.0: Standards depth, AIOps telemetry, release images, and VoIP/FXS

- Audit TR-181 Issue 2 Amendment 22 USP and companion BBF models (`TR-104`, `TR-140`, `TR-143`, `TR-157`, #250). **Done.**
- Fix TR-181 2.22 USP spec drift and standardize replaceable `X_ISPX-CO_` extensions (#255). **Done.**
- Wire USP Broker `Operate` commands with `direct_notify`, isolate app `Subscription.` rows, and add `dot1oscli supported` (#263). **Done.**
- Extract shared TR-369 UDS client crate and standalone container client CLI (#262).
- AIOps interface, system health, and routing telemetry (`Stats`, `ProcessStatus`, `TemperatureStatus`, `Routing`, `InterfaceStack`, #256). **Done.**
- Advanced AIOps diagnostics (TR-471 `IPLayerCapacity`, bounded `PacketCaptureDiagnostics`, `SelfTestDiagnostics`, #257). **Done.**
- `Device.BulkData.` periodic telemetry push for AIOps baselines (#258). **Done.**
- `Device.QoS.` queue stats, classification, and shaping for bufferbloat and VoIP (#259). **Done.**
- Release versioning (#86), release contents and licensing (#87), and per-model/chipset release images (#251).
- TR-104 Issue 2 Voice service and minimal SIP client for VoIP/FXS boards (#252). **Done.**
- TR-104 SIP carrier interoperability hardening (DNS SRV failover, `Realm`, `Capabilities`, `STUN`, `RegistrationPeriod`, `ContactURI`, multi-WAN; #290). **Done.**
- EcoNet EN751627 PPE hardware flow offload in `econet_eth` (#291). **Done.**
- Enable and verify Filogic WED Wi-Fi hardware offload (#292). **Done.**
- Research DSP/SLIC/FXS hardware offloading and ODM voice integration model (#295).
- Evaluate TR-140 Storage service as an optional OCI app (#253).

### 1.0.0: Proven in real FTTx homes

- 20 restarts in a row, including 5 power cuts, with no manual help (#110).
- Second modern 2.5G FTTx router model (#111). **Done.**
- Every [target](goals.md#targets) met on real hardware, including under 20 s restart to internet and Wi-Fi (#112, #113).
- 30-day soak across multiple real homes (#114).
- Independent operator deploys and manages a gateway from the docs alone (#115).

### After 1.0.0

- 10G FTTx and Wi-Fi 7 MLO ([hardware.md](hardware.md)).
- Per-gateway client certificates (#132) and DHCP controller discovery (#137).
- Integrated PON gateways via isolated optical managers.
- Generic PC image (#117) and eBPF forwarding research (#118).

## It must not be bricked

These rules apply on every router we flash and test:

1. **One slot always holds a working system.** Write only to the inactive slot, and only when the running slot is proven good.
2. **Protect bootloader and factory data.** Write only OS kernel, system volumes, and shared configuration state. Never touch bootloaders, radio calibration, or device identity.
3. **Run from immutable storage.** Read-only SquashFS verified by `dm-verity` means a crash cannot corrupt the system image.
4. **Prove every start.** dot1os marks a boot good only after the firewall is up, SSH (if enabled) answers, and the controller is reached. A hardware watchdog runs from the first second.
5. **Test rollback before relying on it.** Run the recovery check below before treating a new board as ready.
6. **Require human approval** before flashing or rebooting a real router.

### Proving the way back

On a dual-slot board, build a test image with `DOT1OS_PROOF=never.True` and `DOT1OS_PROOF_SECONDS=60`:

1. Confirm which slot is running and back up the inactive slot's contents.
2. Verify the test image fits and passes `mkimage -l` (or format checks).
3. Flash the inactive slot, read it back, and compare checksums.
4. Point the bootloader at the inactive slot and reboot.
5. Confirm it restarts three times (~1 minute each) and automatically falls back to the working slot with no manual intervention.
