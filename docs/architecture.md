# Architecture

How the parts fit together. Each choice has a [decision record](decisions/README.md)
with the reasons and what was turned down.

```mermaid
flowchart TB
    controller([controller]) <-->|USP over MQTT| usp
    subgraph gateway
        init -->|starts and watches| core[core: starts the managers, carries the bus, keeps the commits]
        core <--> apps & broker & device & dhcp-server & dhcp & diag & firewall & led & network & ppp & ssh & time & usp & wifi
        linux[Linux: ports, radios, addresses, routes, firewall, NAT]
        firewall & network & ppp & wifi -->|set up| linux
    end
    provider([provider and internet]) <-->|traffic| linux <-->|traffic| home([home])
```

This is what runs on a router today. `init`, the core and each manager around it are processes.

- **The core is the bus.** Every manager has one connection, to the core, and none to another manager.
- **`usp` is a manager like the rest.** It is the only external-facing manager that may commit. It calls the controller through an MQTT
  broker, by way of Linux like any other program, and over TLS if the provider's address of the broker says so.
- **`broker` is the unprivileged USP Broker for apps.** It binds per-app `broker_agent_path` (client) and `broker_controller_path` (service) sockets inside each app's socket directory. Apps acting as USP Services register subtrees permitted by `RegisterTrustPaths`; `core` holds their dynamic schema in memory (never persisted), proxies live TR-369 requests (`Get`, `GetInstances`, `Set`, `Add`, `Delete`) as raw hex-encoded `Msg.body` frames between `usp`/`broker` and the owning service, syncs matching subscriptions, and removes objects as soon as the app stops or disconnects.
- **Managers tell Linux what to do, and Linux does it.** `network` and `firewall` set ports, addresses, routes and
  rules. The traffic of the home passes through the kernel and through none of our processes.
- **`init` is the first program.** It starts the core, and watches whether the start is good. A small manager that is
  not in the picture, `proof`, helps it.

Decided and not there yet: a local API, and [a layer](#hardware-interface) between the managers and Linux. Apps use the kernel's namespaces, limits, veth links and UBI static volumes ([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)), and split-image routers use a small kernel FIT with `dot1os-stage1` and read-only SquashFS verified by `dm-verity` ([0043](decisions/0043-the-kernel-and-the-system-live-in-separate-slots.md)).

## Configuration and commits

Everything a gateway should do is in one configuration. Every change, whichever way it
arrives, becomes a commit: checked as a whole, applied as a whole, and recorded.
([0003](decisions/0003-the-configuration-is-declarative-and-changes-are-commits.md),
[0007](decisions/0007-provider-and-subscriber-settings-are-separate-layers.md))

Today a commit is checked, applied, recorded and saved. A new gateway starts with the rows of
its [model](routers.md#describe-a-model). They are ordinary configuration, and a controller can change or delete them.

**What nobody changed follows the image.** The rows and values that a gateway starts with come with its image. An upgrade brings the new ones where neither
a controller nor anybody else has set or deleted something, takes away rows that are no longer in it, and leaves the rest alone
([0033](decisions/0033-a-setting-that-nobody-changed-follows-the-image.md)).

**A change that cuts the gateway off undoes itself.** One to a network, the firewall or a DHCP client counts at once and is on trial.
The gateway asks the controller whether it is there. Without an answer in 90 seconds it goes back to the last configuration with
which there was one, and tells the controller what was undone, with the event `Device.LocalAgent.X_ISPX-CO_ChangeUndone!`. There is no
step for a person, because nobody sits at the command line of a gateway in a home.

- **If the old one does not reach the controller either**, the fault is elsewhere. Both are tried in turn, less and less often, until there is an
  answer. Whichever is in use then stays.
- **If the power goes in the middle**, the gateway starts with the old one.
- **What is on trial** is said by the managers. One whose settings may be the way to the controller has `link` in its file. The controller that made the change has to answer.
- **What it does not catch:** a change that leaves the controller in reach and the home without internet.

## The link to the controller

There can be several controllers, connected at once, and several brokers for each, the next one for when the first is gone
([0034](decisions/0034-controllers-and-brokers-are-rows.md)):

| Table | What it says |
|---|---|
| `Device.MQTT.Client.` | A broker: `BrokerAddress`, `BrokerPort`, `TransportProtocol`, and a login if the gateway is not known there by its endpoint |
| `Device.LocalAgent.Controller.` | Who may manage the gateway, by `EndpointID` |
| `Device.LocalAgent.Controller.{i}.MTP.` | Its brokers, in the order in which they are tried: `MQTT.Reference` is a row of the first table |

For one of each, `DOT1OS_USP_BROKER` and `DOT1OS_USP_CONTROLLER` are enough. They become the first rows. A controller counts only on the broker that it is on, so the broker of one cannot speak for another.

**What a controller may do** is in its roles ([0035](decisions/0035-what-a-controller-may-do-is-in-its-roles.md)). `AssignedRole` points at rows of
`Device.LocalAgent.ControllerTrust.Role.`, and each has entries that say what it may do where. Without a role it may do nothing. What it may not read is as if it was not there. This one
reads everything about the radios, may restart nothing and changes nothing:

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

**The login** in an image is the same for all that have it. A controller gives each gateway a password of its own by setting `Device.MQTT.Client.{i}.Password`
([0037](decisions/0037-each-gateway-gets-a-password-of-its-own.md)). It is answered over the connection from before, and then the gateway connects with the new one. If the broker does not take it, the
change is undone. Nobody can read a password. **A controller should take the login from before for another minute**: the new one counts only once the gateway has asked `AreYouThere!` over it
and was answered, and if the power goes before that, the gateway comes back with the old one.

With `TLS`, or an address that begins with `mqtts://`, it is TLS 1.2 or 1.3, and nothing is said before the broker
has shown who it is. Without, whoever is on the way can read the link and change it, passwords included ([0032](decisions/0032-one-program-one-openssl-and-whose-word-counts.md), [the rules](standards.md#the-link-to-the-controller)). With TLS:

- **Who vouches for the broker** is in `authority.pem` of the settings folder. Only those in there count. Without the file it is
  [a few public authorities](https://github.com/ispx-limited/dot1os/blob/main/crates/tls/src/public.pem), for a broker with an ordinary certificate.
- **The name of the broker** has to be in the certificate.
- **The gateway shows a certificate** if it has one, from `certificate.pem`. How each gets its own is not built yet.
- **What is wrong is on the console**, such as `its certificate is not good: certificate has expired`.
- **Without [the time](#the-time)** a certificate that seems to begin later is refused for a minute after the start, and then taken. Everything else is checked
  as always. Once the time is known, the gateway calls again and checks it all.

## Who controls the gateway

The provider manages it, and the subscriber will have settings of their own. Layers are to settle which setting wins.
They are decided and not built, so today there is one. They will not be a lock, and root is not held back by a vendor.
([0010](decisions/0010-root-is-not-locked-behind-a-vendor.md),
[0011](decisions/0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md))

## Managers and the bus

A manager owns one domain, such as the WAN or Wi-Fi
([0017](decisions/0017-managers-are-domains.md)), and runs in its own process. It is given the part of the
configuration it owns, works out what must change, and makes the change.

Managers meet only on the bus. They publish state and listen for state. None of them waits
for another, so they all start at once and in any order, and one that crashes comes back
without the rest noticing. On a router they ship as one executable, to share memory.
([0008](decisions/0008-separate-managers-on-one-bus-in-one-executable.md))

The core never waits for the disk either. A commit is saved by a thread of its own, and is announced
only once it is safe. Status and everything else carry on in the meantime.

In a container it is saved in a file. On a router it goes to a part of the flash that both systems share, so it survives
an upgrade. There is no file system there. Each save is a record with a number and a checksum, after the last one, and
the highest one that is whole is the configuration. A test cuts the power after every byte of a save. It is not
encrypted yet, and somebody who takes the router apart can read it.

The core starts each manager with its end of the connection already in place. There is no
socket on disk to find, and a manager cannot claim to be another. What each one may own, see and
change is in a file of its own, in `crates/dot1os/managers`. A maker adds managers with files of the same kind, or
puts its own in the place of one of ours ([how](managers.md)). No two may own the same thing. The later one is left out.

A manager runs as a user of its own. What may change ports and rules has that one right, and is not root. `time` may set the clock, and nothing else. `ssh` and
`proof` still are, and so are `init` and the core.

The core knows the shape of every value: numbers with a range, a choice of words, addresses, lists, and rows of other
tables. A commit that would leave a value pointing at a row that is not there is refused as a whole.

A commit goes past the managers that asked to be asked, and each looks at its own part. If one says no, nothing of the
commit applies, and the controller hears why. One that does not answer within two seconds counts as a no.

A manager can offer commands, such as `Device.X.Blink()`. The core passes one on to whoever answers for it, and the result back,
however long it takes, and waits for neither. A controller is told at once where its request is, in `Device.LocalAgent.Request.`, and
what came of it when it is done. If the manager dies or needs more than five minutes, that is told as a failure. A command that fetches something can say that it needs longer, up to an hour.

## Networks

Everything about a network is a row that stands on another one ([0023](decisions/0023-every-part-of-a-network-is-a-row.md)):

```mermaid
flowchart LR
    pool[DHCP pool] --> main[IP interface: main]
    guests[DHCP pool] --> guest[IP interface: guest]
    main --> bridge[bridge, VLAN 1]
    guest --> vlan[VLAN 20 of the bridge] --> bridge
    bridge --> lan1([socket]) & lan2([socket])
    client[DHCP client] --> internet[IP interface: internet] --> wan([socket])
    policy[firewall policies] -.-> main & guest & internet
```

- **`network` draws one picture** from all the rows: which bridges, VLANs, addresses and routes there should be. It hands
  that to the part that makes it real, which is Linux today and can be a chip. It does this again after each change, and
  changes only what differs. A row that makes no sense is left out and has the status `Error`, and the rest go on.
- **Linux says when a port changes**, so nothing is asked again and again. Only the counters are read, every ten seconds.
- **A socket is found by its name**, `Device.Ethernet.Interface.[Name=="wan"]`, or by the number of its row. A model
  can [choose the number](routers.md#describe-a-model), and it stays the same from then on.
- **What a network is for is in the rows that point at it.** One with a DHCP client and NAT faces a provider. One with a
  pool gives out addresses. With several providers, the first network in the table is preferred, and there is no
  switch to the other one yet when it only stops working further away.
- **Networks reach each other only where a policy says so.** The first row about a pair counts.
- **One request can make a whole network.** Its rows call each other by their `Alias`, because they have no numbers yet.

A DHCP client brings an address, the ways through its provider, and DNS servers. [The standards page](standards.md) says which RFCs it
follows. A provider may give an address whose mask has no room for the router, and may name networks that are reached through it. A row
in `Device.DHCPv4.Client.{i}.SentOption.` is an option to send, such as the one that tells a provider which line this is.

**PPPoE** is a row in `Device.PPP.Interface.` on a socket or a VLAN, and a network stands on it as on any other. Our program finds the
provider and logs in. The traffic goes through the kernel, which has a port `ppp<row>` for it.

- **Two processes, because one reads what strangers send.** `ppp` hears the provider and has no right to change the network. The kernel
  gives a session only to somebody who has, so a second process does that, and hears nothing but what `ppp` asks for: a port, or a session. It hands
  over an open file.
- **The unsafe calls are in `pppox`**, which holds them and nothing else.
- **What a session does is worked out apart from sockets and clocks**, in `session.rs`, from what is heard and what time it is.
- **The order of the networks is the order of preference**, whether a provider is on DHCP or PPPoE.

**IPv6** has four parts, and each is where the same is for IPv4:

```mermaid
flowchart LR
    provider([provider]) -->|router, address| linux[Linux]
    provider -->|address, prefix| dhcp
    dhcp --> network -->|a /64 for each| server[dhcp-server]
    server -->|SLAAC, DNS| home([home])
```

- **Linux itself listens to the provider's router**, as any computer does: its address on the link, SLAAC, and the way out.
- **`dhcp` asks for an address and a prefix**, whatever that router says, because some providers forget to say that there is one.
- **`network` divides the prefix.** A network at home gets the part with the number of its row, if there are so many, so that nothing changes for the
  others when one comes or goes. What no network has goes nowhere, and not back to the provider.
- **`dhcp-server` tells the home**, in router advertisements and over DHCPv6. It never promises more time than the provider gave. A prefix
  that is gone is said to be gone for 90 minutes, which is as long as a computer could still believe in it.
- **A router at home gets a /64 of its own** ([RFC 9818](https://www.rfc-editor.org/rfc/rfc9818)), from the end of the prefix, because the networks of the
  gateway have the beginning. `dhcp-server` says who has it, and `network` makes the way there, if it is out of what the provider gave.
- **An address over DHCPv6 is for networks that want it**, with `IANAEnable`. Computers make their own in any case, because some ask for none.
- **The firewall lets the home out only with addresses of its prefix.** Whoever sends from an old one is told so.
- **The home has one provider for IPv6 at a time**, the first network with a prefix. With addresses of two, each packet would have to leave by
  the one that it is from.

Each DHCP client and server hears and speaks on the port of its own network only. The gateway does not tell one network
where its address in another one is, and believes a computer that says it is an IPv6 router only on a network
that faces a provider. Who has which address is in `Device.DHCPv4.Server.Pool.{i}.Client.`.

**DNS** runs inside `dhcp-server` (no right to change the network) and owns `Device.DNS.`. It listens on UDP and TCP
port 53 on home interfaces only, never on WAN, and the firewall opens port 53 on home networks only when
`Device.DNS.Relay.Status` is `Enabled`. It answers DHCP option 12 hostnames under each pool's `DomainName` (default
`.lan`) without leaking them upstream, keeps a bounded in-memory cache honoring TTLs, fails over across static and
learned upstream servers with random ports and transaction IDs (RFC 5452), retries over TCP on `TC=1`, and strips
private and home addresses from upstream answers unless exempted by `Device.DNS.RebindProtection.`. An explicit
`DNSServers` list on a DHCPv4 pool still overrides the gateway address.

**SSH is only for the home** in an image that has it. Each row of `Device.SSH.Server.` is a network, a port, and who may come from where, and the firewall lets in nothing else
([how to open more](routers.md#describe-a-model)). A row whose network is not there lets nobody in.

The firewall is closed before it is opened. Its first rules let in answers, pings and what DHCP and IPv6 need. The
rest follows as the networks appear, and each new set replaces the old one in one step. Only then does the gateway start
to forward, and only with a way to a provider does a DHCP server call it a router. The rules are in the
kernel, so they stay if the process dies.

A DHCP client that has no address yet sends from 0.0.0.0, as RFC 2131 asks. Linux would lend it the address of another
port, such as the one of the home, so a rule sets it. Without it, two clients look like one connection to NAT, and the
kernel drops the packets of the second one.

The first packets of a connection go through the rules. After that it is in the kernel's flowtable, and its packets go
straight from one network to the other, with NAT. A new set of rules empties the table, so connections that are open are
looked at again.

**Incoming ports** stay closed unless a row opens them. `Device.NAT.PortMapping.{i}.` handles IPv4 with DNAT in
prerouting, a matching forward accept rule, and a hairpin masquerade rule so devices at home can reach the WAN address.
`Device.Firewall.Pinhole.{i}.` handles IPv6 using live kernel neighbor entries (`RTM_GETNEIGH`) when `DestMACAddress`
is set, opening only addresses inside active home `Child` prefixes and closing old addresses immediately when the
provider rotates the prefix. Both report their status and `X_ISPX-CO_Reason`.

## Apps

Apps get isolated point-to-point `veth` links (`app1`, `app2`, ...) allocated from `ExecEnv.{i}.X_ISPX-CO_NetworkRange`
(default `172.30.0.0/16`) with `/30` IPv4 and ULA `/64` IPv6 pairs. `apps` commits declarative `Device.IP.Interface.`,
`Device.Firewall.Policy.` (for `AccessInterfaces`), and `Device.NAT.PortMapping.` rows and deletes them on uninstall.
Two apps cannot reach each other by default. Gateway DNS listens on each app's gateway IP when the relay is enabled,
and apps can send ICMP echo requests over unprivileged ping sockets. `ShareParentNetwork` stays off unless named in
`ExecEnv.{i}.X_ISPX-CO_Allowed`, and still drops to non-root with zero capabilities and seccomp.

An unprivileged `broker` manager (uid `111`) gives each live execution unit its own TR-369 Unix domain socket
(`broker_agent_path`, mounted at `/var/run/usp` and `/run/usp`). Each app is a `Device.LocalAgent.Controller.` row
with `Protocol = UDS` and `EndpointID = app::<uuid>`, so authorization stays bound to its socket rather than its
claimed identity. Apps with no role may do nothing, and unpermitted paths look absent. Each app has rate, frame,
response, subscription, event, and store write budgets. `core` tracks app-created rows and prior values so uninstall
removes the app's rows and restores parameters nobody changed since, while link-affecting changes made by an app can
only be proved by an external controller. Roles with `X_ISPX-CO_InspectsHome`, `ShareParentNetwork`, `Privileged`,
or `HostObject` mounts mark the app in `ExecutionUnit.{i}.X_ISPX-CO_Marked` and `ExecEnv.{i}.X_ISPX-CO_MarkedApps`.
Install and update parameters in `EnvVariable.{i}.` are passed into the container environment.

**Persistent app data and flash wear.** Each `ExecEnv.{i}.ApplicationData.{i}.` row gives an app a memory-backed
`tmpfs` mount capped at `Capacity` MiB (no direct flash writes by the app). `apps` packs the folder into one
deterministic POSIX ustar tar archive and writes it atomically through the store: either debounced after a change or
once when the app stops. On routers with raw NAND, `apps` stores OCI layers (`b-<sha256>`) and saved app archives
(`d-<key>`) in `UBI_STATIC_VOLUME` volumes so exact byte lengths and per-block CRC-32 checksums are enforced by the
kernel. Updates write to a `~<name>` staging volume and swap atomically with `UBI_IOCRNVOL`, leaving the previous
copy intact on a power cut. A daily flash write budget derived from partition size, rated `erase_cycles`, and
`X_ISPX-CO_FlashLifeYears` (or overridden by `X_ISPX-CO_DailyFlashBudgetKiB`) is split evenly across installed apps;
both data saves and app configuration commits (`Hear::AppCommit`) count against it, and exceeding the share sets
`X_ISPX-CO_FlashBudgetExceeded` so `core` and `broker` refuse further commits from that app until the next day.
`ExecEnv.{i}.` reports `AvailableDiskSpace`, `X_ISPX-CO_FlashMaxEraseCount`, `X_ISPX-CO_FlashEraseCycles`,
`X_ISPX-CO_FlashWearPercent`, `X_ISPX-CO_FlashBadBlocks`, `X_ISPX-CO_FlashDailyBudgetKiB`, and
`X_ISPX-CO_FlashWrittenTodayKiB`.

## Remote diagnostics

A subscriber can reach the gateway but cannot open a website. From the USP controller, run
`Device.DNS.Diagnostics.NSLookupDiagnostics()` for the hostname, then
`Device.IP.Diagnostics.IPPing()` for an IP address. If the address responds but the lookup
fails, check the DNS server the gateway is using.

The `diag` manager also runs traceroute and HTTP download and upload tests. It keeps a bounded
log in memory. The [TR-181 reference](reference.md#data-model) lists each command's inputs and
results, along with the `Device.DeviceInfo.VendorLogFile.` entries.

## The time

Most routers have no clock that runs without power. `time` asks servers over NTP and sets the clock of the kernel
([0031](decisions/0031-the-gateway-asks-for-the-time-with-a-client-of-its-own.md)). [The standards page](standards.md#the-time) says what an answer has to be.

- **Whom it asks**: the servers in `Device.Time.Client.`, or else those that a provider names over DHCP or DHCPv6, or else rows with `X_ISPX-CO_AfterDHCP`, which are for a
  model. With none of them the time stays unknown.
- **A server that a provider names is asked in that provider's network**, with an address of that network.
- **The clock starts** with the time of the last change, or of the image if that is later. That is not the right time, and nobody is told that it is.
- **It jumps once, at the start**, and then moves little by little. Leases, waits and `UpTime` count from the start of the machine, so they do not notice.
- **Whoever wants the time asks the SDK**, with `Time::now()`. The kernel knows whether it is right, so the answer is nothing until it is.
- **`Device.Time.Status`** is `Synchronized` when it is right, and `Error` when the servers say something that cannot be. Turning `Enable` off and on
  starts over. `CurrentLocalTime` is in UTC, and said every ten seconds.

## Wi-Fi

Radios, names and access points are rows of `Device.WiFi.`, any number of each:

```mermaid
flowchart LR
    point[access point: password, WPA3] --> name[SSID: Guest] --> radio([radio])
    port[port of the bridge, VLAN 20] --> name
    port --> bridge[bridge]
```

- **A radio says what it can do**, and that is published as it is: bands, channels, widths, standards, how many names it
  carries ([0021](decisions/0021-a-radio-says-what-it-can-do.md)).
- **A name is a port.** The network manager puts it in a bridge and a VLAN as it does a socket. `wifi` knows nothing of
  networks, and `network` knows nothing of radios.
- **The rows and the radio are apart.** `wifi` checks the rows and says what each radio should do. A back end does it. On Linux
  that is hostapd, one for each radio, so that a fault of one leaves the others on. It is in the same file as dot1os, to share OpenSSL
  ([0032](decisions/0032-one-program-one-openssl-and-whose-word-counts.md)), and each is a process of its own. What is special about one band is in
  the back end. A chip with a driver of another kind gets a back end of its own, and a controller sees no difference.
- **What cannot be is refused before it is accepted**, with the reason, such as a channel that the radio does not have.
- **A new name on a radio does not disturb those who are connected to it.** A change of the channel, or of the oldest name on the
  radio, does.
- **Passwords go one way.** A controller can set one, and nobody but `wifi` can read it.
- **Who could not join is told, with the reason.** As an event when it happens, and in a table with the last 16. The numbers are those
  of the standard for Wi-Fi: status 15 is a wrong password, 17 is no room, reason 34 is a signal too weak or a channel too busy to be heard.
  They are not kept over a restart. While the gateway does not know [the time](#the-time), it is given as not known, and a
  controller has the time that it heard of it.
- **`Auto` for the width** is 80 MHz at most, and wider only where three such channels fit. In the 2.4 GHz band it is 20 MHz.
- **`Auto` for the channel** keeps away from the neighbours. A radio starts at once, on a channel that is another one for each router, because the home waits for it.
  After 10 to 20 s on the air it listens, and for each channel counts who is there, how loud, how wide, and how busy the air is. One access point with several names counts once. If
  another channel is clearly better it goes there, and tells everybody who is connected a second before, so that they go along. It uses only channels that need
  no wait for radar. In the 2.4 GHz band that is 1, 6 or 11, because the last channels are heard badly. In 6 GHz it is one where devices look
  for a network. It listens again when the radio is turned on or its settings change.
- **A controller can ask who is nearby**, with `Device.WiFi.NeighboringWiFiDiagnostic()`. Each radio that is on listens for some seconds, and
  the answer has the name, channel, width, strength and security of each access point, the loudest first and 128 at most. Our own are left
  out. A radio cannot listen on another channel and serve its own at once, so whoever is connected may notice short pauses. On a WHW03 V2 it was
  a quarter of a second at most in 5 GHz, with 6 of 700 pings lost, and nothing in 2.4 GHz.
- **A device is made to use the better radio** ([0028](decisions/0028-a-device-is-made-to-use-the-better-radio.md)). Where two radios have the same
  network, one that is close goes to the faster radio, and one that is far away to the one that reaches farther. It is asked, and after five
  seconds disconnected and kept off for ten. One that carries more than 6 Mbps is left until it is done, unless it is weak where it is. `SteeringPolicy` of each radio changes that, in `Device.WiFi.DataElements.Network.Device.`.
  Each move is logged there under the device, in `SteeringHistory`, and told at once as `X_ISPX-CO_Steered!`.
- **One password will do.** If only one of `KeyPassphrase` and `SAEPassphrase` is set, it counts for WPA2 and WPA3.

Links over several bands at once, which came with Wi-Fi 7, are not built.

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
| `firewall` | The firewall manager: what may pass, NAT, and forwarding, which it turns on last |
| `flash` | Reads, writes and erases raw flash. It has unsafe code, for the call that erases |
| `hostapd` | hostapd, as a part of the program, so that both have one copy of OpenSSL. It has unsafe code, for the one call that starts it |
| `init` | The first program: mounts, signed kernel modules, the watchdog, and the proof of a good start |
| `jail` | Linux container isolation: namespaces, mounts, cgroup v2, capabilities and seccomp. It has unsafe code for kernel calls that Rust has no safe form of |
| `led` | TR-181 LED manager over Linux /sys/class/leds |
| `management` | The ways in: USP with its own MQTT client, and SSH for finding faults |
| `net` | How to talk to the kernel, the calls that change ports, bridges, VLANs, addresses and routes, and the state of a port |
| `network` | The network manager: ports, VLANs, bridges, IP interfaces, addresses and routes, any number of each |
| `ppp` | The PPP manager: finds a provider over PPPoE, logs in, and gets an address. The kernel carries the traffic |
| `pppox` | The kernel's side of PPPoE: frames to find a provider with, and a session that the kernel carries traffic over. It has unsafe code, for calls that Rust has no safe form of |
| `sdk` | What a manager is made with: objects of the data model described once, and a bus that says only what is new |
| `speed` | Measures a processor by the work dot1os does, to set the emulated routers by. Never in an image |
| `stage1` | Stage-1 init for split images: exposes ubiblock or block slot, verifies dm-verity, mounts read-only SquashFS and execs /init. It has unsafe code for dm-ioctl, chroot and execv |
| `time` | The time manager: asks servers what time it is over NTP, and sets the clock. That is its only right |
| `tls` | An encrypted connection to somebody whom the provider's authority vouches for. Everything that calls out uses this one, by the same rules |
| `wifi` | The Wi-Fi manager: what each radio can do, the networks on it, and who is connected. It runs hostapd |
<!-- crates end -->

`image/` holds the rest of the system
([0015](decisions/0015-the-kernel-is-openwrts-source-in-our-own-shape.md),
[0016](decisions/0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md),
[0044](decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)):

| Folder | What it holds |
|---|---|
| `chips` | One folder for each chip family: its pinned `dot1os-linux` commit, kernel config, and optional `wifi.config` |
| `routers` | A folder for each [model](routers.md#describe-a-model): its parts, its flash, optional `board.dts` override, and what it starts with |
| `kernel` | How a kernel is fetched (`fetch.sh`), built, verified (`check.sh`, `order.py`), and signed with an ephemeral key |
| `tools` | OpenSSL and hostapd, to be linked into the program. SSH and a shell, for images made to find faults with |
| `container` | How dot1os starts [in a container](containers.md) |
| `emulator` | An emulated router that is as fast as a real one |

**Kernel and wireless drivers (`dot1os-linux`).** The kernel and wireless stack live in
[`ispx-limited/dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) (GPL-2.0), crediting and
preserving original licenses from [Linux](https://kernel.org/), [OpenWrt](https://openwrt.org/)
([`openwrt/openwrt`](https://github.com/openwrt/openwrt)), OpenWrt's
[`mac80211` backports](https://github.com/openwrt/backports), and
[`mt76`](https://github.com/openwrt/mt76). It uses a common `linux-6.12` base branch plus one
`chip/<chip>-6.12` branch per chip family. That layout is built for AI coding agents and security
audits: every line of compiled C for each chip sits directly in git (no stacked `.patch` files),
shared fixes land once on `linux-6.12` and propagate via `git merge linux-6.12` (never rebase or
force-push on shared branches) so every pinned `KERNEL_COMMIT` stays permanently reachable, and each
chip takes security updates and hardware proof independently. Boot-path and wired drivers stay built
in; wireless drivers build as signed `.ko` modules (`CONFIG_MODULE_SIG_FORCE=y`, SHA-256) signed with
an ephemeral per-build key that is deleted before committing the kernel image. `dot1os-init` loads
`/lib/modules/modules.order` via Linux `finit_module` with `/proc/cmdline` parameters, without
bundling `kmod`.

`pack.sh` puts it all in one file (or a split kernel FIT plus SquashFS/`dm-verity` image) for one router.

The settings and the data model are in [the reference](reference.md).

**Still planned:** fault records that explain the cause of a failure (#152) and the proposed tools in [ai.md](ai.md) and [0040](decisions/0040-the-gateway-is-built-for-ai-operators.md). Upgrades are signed and verified today; see [upgrades.md](upgrades.md). Flash secret boundaries are documented in [0041](decisions/0041-secrets-on-flash-are-per-unit.md), subscriber layers in [0042](decisions/0042-subscriber-settings-are-a-usp-role-layer.md), and vulnerability reporting in [SECURITY.md](https://github.com/ispx-limited/dot1os/blob/main/SECURITY.md).

## How a router starts

On a split-image router ([0043](decisions/0043-the-kernel-and-the-system-live-in-separate-slots.md)), the kernel
starts `dot1os-stage1` first. It opens the active slot's backing device (`ubiblock` over `UBI_STATIC_VOLUME`
`system-1` or `system-2` on raw NAND, or a plain block partition on eMMC/NVMe), wraps it in read-only `dm-verity`
(`restart_on_corruption`) using the root hash embedded inside the signed kernel FIT, mounts the SquashFS image
read-only with no writable overlay, and executes `/init`. Mutable runtime files (`/run`, `/tmp`, `/var/lib`,
`/etc/resolv.conf`, `/etc/dropbear`) live in `tmpfs`.

1. The kernel (or `dot1os-stage1`) starts `init`, which is dot1os. It mounts what programs expect and starts the hardware
   watchdog's clock.
2. `init` starts the core, and the core starts the managers.
3. The network manager finds the sockets and makes the networks. The DHCP clients, which have no rights, ask for
   addresses and put them on the bus, and the network manager uses them. The DHCP servers, which have no rights either,
   start to answer in their networks. The firewall manager closes the gateway, opens what the networks need, and turns
   on forwarding.
4. `time` asks for the time as soon as somebody names a server. The start does not wait for it.
5. The management process for USP calls the controller, and asks for an answer.
6. When the firewall is in place, SSH answers and the controller has too, the start is good. What has to be true is a
   setting, `DOT1OS_PROOF`. dot1os then sets the bootloader's count of starts back to zero. If the proof takes longer
   than allowed, the router restarts with the count one higher.

A router with two systems then looks after itself: after too many starts that were not good, its bootloader
uses the other one.

Root can choose as well. `/init slot` says which system the bootloader starts next, and `/init slot 2` changes it.
It changes that one setting and its checksum, reads them back, and writes nothing if the settings are not as
expected.

### A new image

`/init slot write FILE` puts a new image in the slot that the running system did **not** come from, and has the
bootloader try it next. The slots take turns, so the last system that worked is always whole:

```mermaid
flowchart LR
    running[runs from slot 1, proven good] -->|writes slot 2| try[starts from slot 2]
    try -->|proven good| new[runs from slot 2, slot 1 is the way back]
    try -->|three starts without proof| running
```

Before anything is written it checks that

- the running system is proven good, because it becomes the way back,
- the image is whole, and each part has the right checksum,
- the image was made for this router, by the name that the kernel has for it.

While it writes, the next start is still from the running system. The bootloader is told of the new one only after it was
read back. A system that starts and does not prove itself is ended by its own clock, or by the hardware's if it hangs.

This is how root does it, with any image. A controller does the same with `Download()` and `Activate()`, and only with an image that is signed by somebody whom the gateway knows:
[upgrades](upgrades.md).

**What this does not cover.** A fault that shows only after a start was proven good does not
go back by itself. The bootloader's settings are one block of flash, and if the power goes in the moment that it is
rewritten, the bootloader has only the settings it was built with. A kernel that hangs before it has started the watchdog
needs the power cut by hand.

## Hardware interface

**Decided, and only partly built.** It is to be the only way to touch the machine, with three kinds of back end. Today
the `network` and `wifi` managers each hand what they want to a back end, and Linux is the only one. `firewall` and `flash`
speak to Linux directly. There are pretend chips in the tests of `network` and `wifi` that refuse some things, and no real
one.

| Back end | What it does | Used in |
|---|---|---|
| Simulated | Pretend ports, radios and clients, and faults on demand | Tests |
| Linux | The kernel's own interfaces, and hostapd for Wi-Fi | Containers and routers |
| Chipset | What a vendor's parts need beyond that | Routers |

([0005](decisions/0005-linux-and-its-drivers-stay.md))

## Where a change is tested

| Stage | Covers | Runs |
|---|---|---|
| `make test` | Data model, commits, protocols, faults, on any machine | Every change |
| `make image-test` | Our kernel, start time, memory, flash, DHCP, NAT, the firewall, the clock and Wi-Fi, in emulated routers with computers on their ports and phones on their radios | Every change that goes in an image |
| `make labs` | PPPoE, DHCP, IPv6, NAT, the firewall and asking for the time, with dot1os as a router in [a container](containers.md) between a provider and a home, in containerlab | When one of them changed. It needs root |
| `make fuzz` | What a stranger can send: MQTT, USP messages, DHCP on both sides, the time, the beacons of neighbours, and what hostapd says of who is nearby. It makes up input for 20 s each, and keeps what reaches new code | When one of them changed, and longer before a release |
| `make advisories` | Known flaws, licences and doubles in the code of others | Every change |
| `make coverage` | Which part of the code `make test` runs, file by file | To see what is not tested |
| `make mips` | The unit tests on a processor that keeps numbers the other way round | Before the bench router is used |
| A real router | Drivers, speed, the bootloader and the way back | By hand, when one of them could have changed |

`scripts/home.py` is for long runs on a router. `use` runs on a computer in the home and does what people do: pings,
names, pages and speed tests. `watch` reads the gateway's load, memory and counters meanwhile. `report` lays the two
together and says, for each minute with a fault, whether it was before, in or beyond the gateway.

Two of the image tests start one file, as a router does. The others give the emulator the kernel and our files apart,
because putting one inside the other links the kernel again and writes hundreds of megabytes to disk each time.

An emulator has other drivers than a router. It cannot show a driver fault, so the last stage is
not optional. ([0004](decisions/0004-the-control-plane-runs-as-an-ordinary-process.md))

## Open questions

- Which router is the reference hardware for the restart time? The first router is in
  [the plan](plan.md).
- What does the configuration file look like, and how does each part map to TR-181?
- How does a chipset vendor ship a back end it cannot open?
