# Routers

What dot1os runs on, and what works there. A router is on this page once dot1os has started on it.

| Router | For | Works | Missing or not tried |
|---|---|---|---|
| Linksys WHW03 V2, a Velop | Homes, once 1.0.0 is out | Both ports, several networks on VLANs, NAT, the firewall, and the way back to the last system that worked | Wi-Fi |
| Ubiquiti UniFi Security Gateway | The bench only ([0019](decisions/0019-an-old-mips-router-is-on-the-bench.md)) | Start, management, the first LAN port | The second LAN port has not been tried. NAT is on, and nobody has used it |

How fast each one is, is on [the goals page](goals.md#measured).

## Make an image

    make image-parts
    make arm
    image/pack.sh <router> <settings folder> <output file>

The router is the name of a file in `image/routers`. The settings folder holds `dot1os.conf`, with lines of `NAME=value`
from [the reference](reference.md#settings). It may hold `first.json`, the rows to start with in
place of those of the model, `password`, for the broker, and `authorized_keys`, which adds
SSH and a shell. The bench router takes `make mips` instead of `make arm`.

Read [how not to break it](plan.md#it-must-not-be-bricked) before you write an image to a router. The way to do it the
first time on the WHW03 V2 is [in the plan](plan.md#proving-the-way-back). After that, a router with two slots takes a
new image from dot1os itself:

    ssh root@<router> "cat > /tmp/image" < <output file>
    ssh root@<router> "/init slot write /tmp/image && reboot -f"

## Radios

What a radio can do is asked of the radio. A model says only what cannot be found out:

- **Which firmware it needs**, in the file of the router: `WIFI_FIRMWARE`, and `WIFI_BOARD` for the name of the router's own data.
- **Which row it has**, as in the next part.

A gateway comes without a country. Until `RegulatoryDomain` is set, its radios are off.

## Numbers of rows

The profile of a model, `<router>.first.json`, says which number each part has, and that is the same on every unit and after
every restart:

```json
[
  {"table": "Device.Ethernet.Interface.", "number": 5, "place": "c000000.switch-p5", "values": {"Alias": "cpe-WAN"}},
  {"table": "Device.WiFi.Radio.", "number": 2, "place": "a000000.wifi"},
  {"table": "Device.IP.Interface.", "number": 10, "values": {"LowerLayers": "Device.Ethernet.Interface.5"}}
]
```

- **`place` is where a socket or a radio is**, by the name of its device in Linux. If the device has several ports or radios,
  which one it is follows: `-p5`, `-radio1`. The names that Linux gives, such as `eth0`, can depend on the order in which
  things start.
- **`Alias` is for people**, such as what is printed beside the socket. It begins with `cpe-`. Without one it is made from the
  place.
- **Numbers may have gaps.** A part that the profile does not know gets the lowest number that is free, and never one that
  the profile keeps for another. A part of the profile that is not there has the status `NotPresent`.
- **Other rows can have a number too**, such as a Wi-Fi name or an IP interface. Without one they follow the last. Those that a
  controller adds always do.
- **A number that was given stays**, also when a later profile has another.

**A controller should not read anything into a number.** Which band a radio is in, and two may share one, is in
`OperatingFrequencyBand`. Which part it is, is in `Alias`.

## Add one

A router with a chip that is already in `image/chips` needs a file in `image/routers`, a measurement of its speed, and a
start on the real thing ([0016](decisions/0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)).
