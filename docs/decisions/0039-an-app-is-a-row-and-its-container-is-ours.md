# 0039: An app is a row, and its container is ours

Status: Accepted
Date: 2026-12-29

## Context

A provider wants to add a service to a gateway without a new image: a probe, a filter, a page for the home.
[0024](0024-whoever-writes-a-manager-describes-it-the-same-way.md) says that such an app runs in a container and gets what a role allows. It left open which runtime, and where
an app is kept ([#116](https://github.com/ispx-limited/dot1os/issues/116)).

Apps for this exist. The [cpecontainers](https://github.com/cpecontainers) samples are OCI images of under 0.5 MB that reach the data model over the two sockets of a USP Broker, and
[run on three other systems](https://github.com/cpecontainers/guides/blob/main/runtime.md) as they are. That page lists eleven things that an app needs from a gateway. An app must
not have to be changed for dot1os.

TR-181 2.20 has a field for nearly all of it, much of it added for [prplLCM](https://gitlab.com/prpl-foundation/lcm): `InstallDU()` takes `RequiredRoles`, `RegisterTrustPaths`,
`RequiredUserRoles`, `Resources.`, `NetworkConfig.`, `ApplicationData.`, `EnvVariable.` and `Signature`. So there is nothing to invent in the model.

What we read on 29 December 2026, in prplLCM as prplOS 5.2.1 builds it (cthulhu 4.14.3, cthulhu-lxc 1.6.1, cthulhu-plugin-usp 0.6.1, rlyeh 2.10.0, timingila 3.13.3):

- 17 parts and three daemons, 65,000 lines of C without the tests, on LXC, a USP agent and a bus of its own.
- An app can have an endpoint and a password of its own, a controller row with its roles, and the paths that it may register. Apps that mount the plain sockets are not asked who
  they are.
- Its seccomp profile refuses five system calls and allows the rest.
- The layers of an image are under overlayfs, with a layer on top that the app can write.
- Limits for memory and CPU. We found none for writes to flash, and none for how much an app may ask of the agent.
- What is installed is in the databases of the daemons.

On another gateway that we looked at, each company has a container template of its own, and what an app can do follows from the template. One of them shares the network of the
gateway and may administer it.

**What it costs**, measured on 29 December 2026 as the size of the packed kernel for a WHW03 V2, built on a developer's machine. Its image has 0.22 MB left of 6 MB, and its
flash is NAND with no block layer in between. The kernel has a block layer today that nothing of ours uses. It is 150 KB, and the small configuration takes it out.

| Added to a kernel without a block layer | Packed |
|---|---|
| Namespaces, cgroups for memory, CPU and processes, and veth | 60 KB |
| The same, and UBI, to keep whole files on NAND | 91 KB |
| The same, and UBIFS, for a file system that apps write to | 167 KB |
| The same as the first, and a block layer, loop devices, EROFS, a check of each block, and UBI with blocks, to mount an image from flash | 306 KB |

A runtime of somebody else, as OpenWrt 24.10.4 packs it for this kind of chip: crun 179 KB, with libseccomp 44 KB, libcap 14 KB, libgcrypt 391 KB and libgpg-error 53 KB. That is
681 KB, and a C library that an image of ours does not have. LXC is 372 KB before its libraries. What a container costs in memory was not measured.

## Decision

**The manager is called `apps`.** It answers for `Device.SoftwareModules.`, and is made with the SDK like the rest ([0026](0026-everything-is-built-with-the-sdk.md)).

**What is installed is configuration, and what is on flash is a copy.**

- A `DeploymentUnit` row holds the image by its digest, its roles and its limits. To install is a commit ([0003](0003-the-configuration-is-declarative-and-changes-are-commits.md)).
- At a start the copies are compared with the rows. What no row names is deleted. What is missing, or does not have its digest, is fetched again.
- The system starts from memory as before, and needs nothing of this to be online and managed.
- **An image of the system holds rows, and never the files of an app.** A provider names apps in [its profile](0036-a-provider-has-one-profile-for-every-model.md), and a gateway
  fetches them. So an upgrade needs no rule of its own: a row that came with the image and was not changed follows the next image, and one that a controller made stays
  ([0033](0033-a-setting-that-nobody-changed-follows-the-image.md)).

**An app runs from memory, as the system does.**

- An image is OCI, by reference: from a registry over HTTPS with [our TLS](0032-one-program-one-openssl-and-whose-word-counts.md), with an index for several architectures, and
  by digest.
- **Its layers are kept as they came**, each a whole file with its digest as the name. There is no file system on flash, and no format of ours.
- **At each start they are read, checked against the digest, and unpacked into memory.** What was changed on flash since the install does not run.
- **The memory that this takes counts against the limit of the app.** A provider sees it in `AllocatedMemory` before it agrees.
- **An app writes files as any program does, and never to flash itself.** The folder that it asked for in `ApplicationData` is in memory, as large as its `Capacity`. What is in
  it is there again when the app is started again.
- **`apps` saves that folder to flash**, as one whole file: a few seconds after it changed, and when the app stops. After a power cut an app has what was saved last, and dot1os
  answers for no more than that.
- **Flash has a budget.** A router's file says how often its flash may be erased. From that and the size of the part, the gateway knows how much may be written in a day for the
  flash to last ten years, or what the provider set, and the apps that are installed share it evenly. A save counts, and so does a commit of an app, which writes the configuration. An app that has used its
  share is saved when it stops and its commits are refused, until the next day.
- **The gateway knows how worn the part is**, as UBI counts it, and a controller can read it.
- **A router says where they are kept**, in `[flash]` of [its file](0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md), and how: as UBI volumes on NAND, as files where
  the flash has a block layer and a file system already, and in a folder for a container. For a WHW03 V2 it is in `alt_rootfs`, before the configuration, where no image reaches.
- **A controller of the provider names the image by its digest**, over its own link. A tag alone is refused. No signature is asked for, and `Signature` is not used.

**Nothing is refused for good. What is risky is off until the provider turns it on, by its name.**

- `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_Allowed` is a list of what apps there may ask for beyond the fence: `ShareParentNetwork`, `HostObject` and `Privileged`. It is
  empty until a provider's profile or a controller sets it. An install that asks for what is not in it fails, and says which.
- An app that has one of these is marked, and the subscriber's page shows it, as below.
- The limits that we chose are settings too: the memory for all apps, what an app gets that asks for none, and how long the flash should last.

**The container is made by our program**, with what the kernel has: namespaces for mounts, processes, the network, IPC and users, a root that cannot be written, cgroup v2, no
capabilities, no new privileges, and a seccomp list of what is allowed.

- **There is one kind.** Nothing of the gateway's own files is in it.
- **The image decides the program and its arguments, and nothing else.** There is no `config.json` of the author's.
- **Nobody gets into one that runs**: no exec, no console, no hooks.
- **Its `/proc` has its own processes, and the figures of the whole gateway**, such as memory and load, which apps report. Nothing in it can be written.
- **The seccomp list begins as [the one that Docker ships](https://github.com/moby/profiles/blob/main/seccomp/default.json)**, which years of apps run under, less what a
  role would have to give. The calls that two samples make were traced on 29 December 2026, and all are in it.
- **`HostObject` puts a file or a folder of the gateway into the app**, where it is allowed. Most of what a gateway knows is in the data model, and an app should look there first.
- **`Privileged` takes the fence away**, where it is allowed: every right, no user namespace and no list of calls. Its memory and its processes are still limited.
- **All apps together have one limit of memory**, which the router's file sets, so that they cannot take what the system needs. When one has no memory left, it is stopped, and
  never a manager. An app that asks for none gets 8 MB.
- **An app that fails does not make a start bad.** `apps` and the Broker start once the gateway is managed, and are not in the time of the start.
- **An update keeps the data of an app, its network and who it is.**
- **A router has apps only if its file names a place for them.**
- **It is stopped with SIGTERM and five seconds**, and then the cgroup is killed.
- **Its output goes to the log, which is in memory** ([#99](https://github.com/ispx-limited/dot1os/issues/99)). Each app has a part of it, so one that writes without end pushes out
  its own lines and nobody else's.

**An app has a network of its own, and nothing passes that no row allows.**

- **A link between the app and the gateway**, with an address at each end, from a range that is a setting and may not meet any other. IPv6 too, from a range that the gateway
  makes for itself. `apps` makes the rows for it in the tables of `network` and the firewall, as a controller would, and they go when the app goes.
- **`AccessInterfaces` says where it may send**: a policy of the firewall from its link to each interface that is named. To the internet it goes through NAT like the home.
- **`PortMapping` lets the home or the internet reach it**, as [a port that is opened](https://github.com/ispx-limited/dot1os/issues/98) to a device at home.
- **Its resolver is the gateway**, in an `/etc/resolv.conf` that we write ([#96](https://github.com/ispx-limited/dot1os/issues/96)).
- **It may send a ping without a right**, by the kernel's ping sockets.
- **The gateway's own network is for an app that asks for it** with `ShareParentNetwork`, where it is allowed. Two of the samples measure the line as the gateway itself and need
  it. Such an app sees every packet. It is in no user namespace, because a right over that network cannot be held from inside one. It is not root, and has that one right and
  the rest of the fence.

**What an app may do is asked for at the install, in the fields of TR-181, and the provider sees it.**

| It needs | Field | Until then |
|---|---|---|
| To read or change the data model | `RequiredRoles`, `OptionalRoles`: the roles of [0035](0035-what-a-controller-may-do-is-in-its-roles.md) | Nothing |
| Objects of its own | `RegisterTrustPaths` | None |
| A right from Linux | `RequiredUserRoles`, by `Device.Users.Role.{i}.RequiredCapabilities`. It holds in the app's own namespaces only | None |
| A network | `NetworkConfig.AccessInterfaces` and `PortMapping`, each a row of ours | Loopback |
| Memory, CPU | `Resources.` | A small default |
| To keep data | `ApplicationData.{i}.`, with its `Capacity` | Nothing is kept |

dot1os has a few roles with names for what apps often need, such as to read the devices at home, to block one, and to choose a channel. A provider adds its own as rows.

**An app reaches the data model over USP**, on the two sockets that TR-369 has for it, at the paths that apps look for.

- **The Broker is a process of its own**, with a user of its own and no rights, because it reads what apps send. It uses the code for roles that `usp` has.
- **Each app has sockets of its own**, in its container only. Who is there is known by the socket, and not by what it says its name is.
- **An app is a controller row**, with the roles that it was given, and [0035](0035-what-a-controller-may-do-is-in-its-roles.md) holds for it as for any other.
- **It registers only below its `RegisterTrustPaths`**, and becomes an owner on the bus like a manager.
- **Each app has a budget**: messages in a second, commits in a day as above, rows and bytes that the core holds for it, and events passed on to a controller. An answer has a largest size, and
  past it an error.
- **Between an app and a controller, whoever set a value last has it**, as between two controllers. There are no layers yet
  ([0007](0007-provider-and-subscriber-settings-are-separate-layers.md)), and when there are, an app writes where a controller does.
- **A change of an app that may cut the gateway off is undone**, unless a controller that is not an app answers after it
  ([0034](0034-controllers-and-brokers-are-rows.md)).
- **A role that gives the lookups or the connections of the home is marked**, and so is each thing that the provider had to allow. The data model lists which apps have one, so that
  [the subscriber's page](https://github.com/ispx-limited/dot1os/issues/97) can show them and turn them off ([0011](0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md)).
- **What an app wrote is known to be its own.** The core keeps what each value was before. When the app is removed, its rows go, and a value that nobody set since is as before.

**A controller hears what happened to an app, in the ways that TR-181 has, and nothing is said that did not happen.**

- **`InstallDU()`, `Update()` and `Uninstall()` end with `OperationComplete`**, and with the event `DUStateChange!`: what was done, whether it is `Installed`, `Uninstalled` or
  `Failed`, when it began and ended, and the fault.
- **`DeploymentUnit.{i}.Status` and `ExecutionUnit.{i}.Status` say where it is** on the way. `Installed` means fetched, checked against the digest and saved. `Active` means that
  the program runs, and not that it was started.
- **A fault says which thing was missing**: a role that there is none of, a name that is not in `X_ISPX-CO_Allowed`, a digest that is not the one, a registry that did not answer.
- **What the gateway does by itself is said in the same places.** An app that was stopped for its memory, started again, is past its share of the flash, or had a change undone, has
  it in `ExecutionFaultCode` and its message. A copy that was lost and is fetched again is `Installing` and then `Installed`.
- **An install may take longer than other commands.** A command fails after five minutes today. The SDK gets a longest time for each command, and a fetch that stands still fails
  with a fault.

**Each known way out of a container, and what closes it here.** A test app tries every line, with each change.

| The way out | Seen as | Closed by |
|---|---|---|
| Writing over the program that made the container | [CVE-2019-5736](https://nvd.nist.gov/vuln/detail/CVE-2019-5736) | Nobody enters a container that runs. Its root is nobody outside |
| An open file of the gateway left in the app | [CVE-2024-21626](https://nvd.nist.gov/vuln/detail/CVE-2024-21626) | Every file but its output and its sockets is closed before the app starts |
| A link in the image that sends a mount elsewhere | [CVE-2021-30465](https://nvd.nist.gov/vuln/detail/CVE-2021-30465) | We make the root and its mount points first. Unpacking stays below it, and follows no link |
| A file in a layer that lands outside, a device, or a program that runs as root | Unpacking as root | The same, and no devices, and nothing gains rights when it runs |
| The gateway's own `/proc` and `/sys` | Core patterns, helpers of the kernel | No `/sys`. In `/proc` the processes are the app's, and nothing can be written |
| Devices | Disks and memory as files | Five harmless ones. A user namespace cannot make more |
| A right such as to administer or to load code | `CAP_SYS_ADMIN`, `CAP_SYS_MODULE` | None are given. What a role gives counts in the app's namespaces. All of them only with `Privileged`, where a provider allowed it |
| A new namespace in which the app is root again | [CVE-2022-0185](https://nvd.nist.gov/vuln/detail/CVE-2022-0185) | The seccomp list has no call to make one, or to mount |
| Old cgroups | [CVE-2022-0492](https://nvd.nist.gov/vuln/detail/CVE-2022-0492) | cgroup v2 only, and it is not in the container |
| The socket of the runtime, mounted in the app | Whoever has it has the system | There is none. The sockets of USP are the app's own, with its roles |
| The network and the files of the gateway | A shared namespace, a mount | Only where the provider allowed it by name and the install asked. Marked, and shown to the subscriber |
| Using all of something | Processes, memory, CPU, the log, flash | Limits in the cgroup, a part of the log for each, a budget at the Broker and one for flash |
| A flaw in the kernel | [CVE-2022-0847](https://nvd.nist.gov/vuln/detail/CVE-2022-0847) | Not closed by any container. The list of calls makes it harder, and an upgrade ends it |

**This changes what 0024 says.** An app may change the firewall, Wi-Fi and the rest, as far as a role allows it. 0024 had: never the firewall. It also changes rule 2 of
[the plan](../plan.md#it-must-not-be-bricked): the copies of apps are written too, by `apps` alone, as whole files. Rule 3 stays as it is, and holds for apps now.

The owner chose on 29 December 2026: a runner of our own, USP for apps so that those that exist run unchanged, rights by the fields of TR-181 and not by templates, that an app may
change what a role allows, the firewall included, that this is for 0.2.0, and that the rule of the plan about memory did not have to be kept. It is kept all the same, because of
what was measured. Also: that nothing is refused for good, and what is risky is for the provider to turn on by name, that a change of an app that cuts the gateway off is undone, that roles which look at the home are marked, and that a digest from the provider is enough
without a signature. The owner accepted the rest on the same day.

## Consequences

- A copy that is damaged costs a download. A gateway that is replaced has its apps again once it has its configuration.
- An app that is offline when the copy is lost stays stopped until the registry is reached.
- **An app of 30 MB holds 30 MB of memory.** The samples hold under 0.5 MB each. If large apps come, an image that is mounted from flash is the next record, and it costs the
  0.2 MB of kernel more that the table shows.
- An app loses in a power cut what it wrote since the last save: seconds as a rule, and more for one that used its share of the flash. It cannot keep more than fits in memory.
- Nothing limits today how often a controller commits, and each commit writes the whole configuration to 8 MB of flash that is used in turn. The budget is made for apps. A
  controller is the provider, and stays without one.
- Of the twelve samples that are containers, nine run with what is here: portal, probe, bufferbloat, usp-metrics, device-identity, parental-control, dns-filter, iot-guard and lmap,
  once the tables that each reads are there. bfd and ipoe-health run where the gateway's own network is allowed, and inventory where files of the gateway are.
- An app with the gateway's own network or its files is fenced in less than the others, and a privileged one not at all. A provider that allows one trusts that app with the
  gateway, and the test of the ways out does not hold for it.
- A provider is never stopped by us from running an app. It is stopped until it has said so.
- An app on its own link hears nothing that devices at home say to all, so it cannot find them by itself.
- It needs from 0.2.0: the DNS server (#96), opened ports (#98), the log (#99) and the subscriber's page (#97).
- An app made for another system runs here, and is refused more often: it has to ask for each thing.
- The code that fences an app in is ours, and so are its flaws. The table above is its test.
- The kernel grows by 91 KB. What `apps` adds to the program is measured as it is built, by `make arm`.
- The first app to run is the [portal](https://github.com/cpecontainers/app-sample-portal): it reads, and serves a page to the home. The eleven things of the list are the test, in
  a lab.

## Alternatives

- **crun or LXC.** Used by many and read by many. They fence an app in and set its limits. To fetch, the network, restarts, roles and the model stay ours with either. As packed
  for this chip they do not fit in what an image has left.
- **An OCI runtime in Rust as a library.** Less of our own code, with a `config.json` again. Its size was not measured.
- **Apps on the bus, as managers are.** Less to build. Every app that exists would have to be written again.
- **One shared socket, and a password for each app**, as TR-181 has it. It works, and puts a secret into the environment of each app.
- **A template for each kind of app.** What the context describes.
- **An image mounted from flash, with each block checked as it is read.** A large app costs only the memory that it uses. 0.2 MB more of kernel, a format of ours to write, and
  nothing that the samples need.
- **A file system on flash that apps write to.** As others have it. 76 KB more of kernel, an app can wear the flash out unless every write is counted there too, and nothing says afterwards whether an image is still
  what was installed.
- **To put back what an app changed to what the image says.** Simpler to keep. A value that a controller had set before the app would be lost.
