# dot1os in a container

A whole router in a container of 10 MB: PPPoE, DHCP, IPv6, VLANs, NAT, the firewall, and Wi-Fi (with embedded `hostapd`), managed over USP. It runs the same control plane as a real router, built for labs and tests.

```bash
make router
```

That builds the image `dot1os-router`. In a git worktree in `.worktrees` every image has the name of that folder in it, such as `dot1os-apps-router`, so that two
trees on one machine do not use each other's. `image/name.sh` says which. It uses the kernel of the machine that it runs on, which has to be Linux with nftables, and with
`pppoe` for PPPoE.

## Try a whole network

With [containerlab](https://containerlab.dev) and the image of `make image-parts`, which has the servers of the providers:

```bash
make lab LAB=pppoe                      # a provider, a router and a home
docker exec -it clab-dot1os-pppoe-home sh
scripts/lab.sh pppoe down
```

| Lab | The provider has |
|---|---|
| `dhcp` | DHCP and DHCPv6, by ISC Kea, with a prefix for each home, and a server of the time, by chrony |
| `pppoe` | PPPoE with CHAP on VLAN 101, full packets of 1500 bytes, and IPv6 on the same link |
| `two-routers` | The same as `dhcp`. The home has a second router in it, with a home of its own |
| `diag` | An `away` host behind `isp`, verifying IPv4 and IPv6 ping, 2-hop traceroute, DNS lookup, TR-143 HTTP speed tests, and redacted `VendorLogFile` upload |
| `qos` | An `away` host behind `isp`, verifying `Device.QoS.` shaping under UDP saturation, DSCP marking and checksum rewrite, VoIP priority preservation, live `QueueStats`, and clean row deletion |
| `voice` | An Asterisk PJSIP registrar behind `isp`, verifying TR-104 `VoiceService.{i}.` registration over UDP and TCP, Digest auth, `OPTIONS` qualify replies, bad-credential fault isolation, recovery, and clean deregistration |
| `wifi` | Two dot1os routers and three phones over virtual `mac80211_hwsim` radios, verifying WPA3, online traffic, live signal attenuation, and band steering from 5 GHz to 2.4 GHz |
| `mesh` | A dot1os Controller, a dot1os `Agent` extender, a raw `0x893a` stranger, and two phones over virtual `mac80211_hwsim` radios, verifying `agent_off`, direct dial-out MQTT USP from both nodes, deny-by-default onboarding, `InitiateWPSPBC()`, `Renew` passphrase rotation, and restart persistence |
| `mesh-backhaul` | A dot1os Controller and two dot1os `Agent` extenders over virtual `mac80211_hwsim` radios, verifying random hidden backhaul SSIDs, Ethernet flap debounce, 4-address WDS wireless failover, VLAN 10/20 traffic separation over WDS, RSSI health hysteresis, 2-extender anti-flapping, 5 GHz channel change recovery, and Ethernet re-plug switchback |
| `mesh-steer` | A dot1os Controller, a dot1os `Agent` extender, a raw `0x893a` peer, a wired host, and two phones over virtual `mac80211_hwsim` radios, verifying `CurrentOperatingClassProfile`, DHCPv4 Option 12 and strict RCPI on `STA` rows, unified `Device.Hosts`, BTM steering, `AssocControl` fallback, cooldown, flowtable activity, roam latency, and R2 metric/steering CMDUs |

Labs with a `radios.json` manifest (such as `wifi`) require root (`sudo`) to load `mac80211_hwsim` and manage virtual radios. `scripts/lab.sh` starts `scripts/hwsim.py` inside a private network namespace (`netgroup`) so parallel labs never interfere, adjusts per-link signal strength in dBm over a local Unix socket instead of `wmediumd` (which is minimally maintained and absent from Debian/Ubuntu packages), and destroys every virtual radio on teardown.

`make labs` starts each of them, does what a home does, and takes it away. A lab is a folder in `labs`: a file for containerlab, what the
provider runs, and for each router a folder with a `router.toml`, which says what is different about it. If it has a `check.sh`, that is tried as well.

## In a lab of your own

```yaml
topology:
  nodes:
    cpe:
      kind: linux
      image: dot1os-router
      binds: ["first.json:/etc/dot1os/first.json:ro"]
      env: { DOT1OS_USP_BROKER: "mqtts://broker.example:8883", DOT1OS_USP_CONTROLLER: "self::controller", DOT1OS_OUI: "02D105" }
```

- **`eth1` faces the provider, and `eth2` to `eth5` are the home**, at first. `eth0` belongs to containerlab. Nothing uses it, so dot1os leaves it
  alone. The way out that came with it is taken away at the start, because the home's way out is the provider.
- **What it starts with** is made as for a [real router](routers.md#describe-a-model), from a folder with a `router.toml`:
  `python3 image/model.py container <folder> <output folder>`, which writes `first.json`. Without one it asks for an address on `eth1`, and has one
  home network, 192.168.1.0/24.
- **With the profile of a provider**, see [there](profile.md).
- **A controller can change all of it** while it runs. The settings are in [the reference](reference.md#settings). Its serial number is the
  name of the container, if none is given. `mqtts://` is for a broker with TLS, and `mqtt://` for one without. If its authority is your own, mount its certificate and name the file in
  `DOT1OS_USP_AUTHORITY`.
- **It does not set the clock**, which is that of the machine below. It asks for the time all the same, and says whether the clock is right.
- **Without containerlab**, `docker run --privileged` starts it. It has to be allowed to change its own network. Ports can come later.
- **What it is told is in `/var/lib/dot1os`.** Mount something there to keep it for the next container.

## Rust OCI app integration (`dot1os-usp`)

Sandboxed OCI apps never receive host `dot1oscli` or `/run/dot1os/local.sock`. Rust container apps can depend on the zero-dependency, `#![forbid(unsafe_code)]` workspace crate `dot1os-usp` (`crates/usp`) to talk TR-369 (USP 1.3) over their role-scoped `/run/usp/broker_agent_path` socket (`Client::connect_default()`), with `get`, `get_objects`, `get_instances`, `get_supported_dm`, `set`, `set_grouped`, `add`, `delete`, `operate` (sync and async with buffered `Notify` handling), and `next_notify`.

**What it does not show**: our own kernel, how long a router takes to start, its speed, setting the clock, flash, and upgrades. These are tested in
[emulated routers](architecture.md#where-a-change-is-tested) and on real ones.
