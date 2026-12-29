# 0038: An app is a row, and its container is ours

Status: Proposed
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

## Decision

**The manager is called `apps`.** It answers for `Device.SoftwareModules.`, and is made with the SDK like the rest ([0026](0026-everything-is-built-with-the-sdk.md)).

**What is installed is configuration, and what is on flash is a copy.**

- A `DeploymentUnit` row holds the image by its digest, its roles and its limits. To install is a commit ([0003](0003-the-configuration-is-declarative-and-changes-are-commits.md)).
- At a start the copies are compared with the rows. What no row names is deleted. What is missing, or does not have its digest, is fetched again.
- The system starts from memory as before, and needs nothing of this to be online and managed.

**An image is OCI, by reference, and is not changed after it is installed.**

- From a registry over HTTPS with [our TLS](0032-one-program-one-openssl-and-whose-word-counts.md), with an index for several architectures, and by digest.
- Its layers are made into one read-only file system when it is installed, in a file with the digest as its name. It is mounted, and not unpacked into memory.
- The kernel checks each block that it reads against a hash that the row holds.
- A file is written whole and then given its name. None is changed afterwards.
- A signature is checked as [an image of the system](https://github.com/ispx-limited/dot1os/pull/138) is.

**The container is made by our program**, with what the kernel has: namespaces for mounts, processes, the network, IPC and users, a root that cannot be written, cgroup v2, no
capabilities, no new privileges, and a seccomp list of what is allowed.

- **There is one kind.** Nothing of the gateway's own files is in it.
- **The image decides the program and its arguments, and nothing else.** There is no `config.json` of the author's.
- **Nobody gets into one that runs**: no exec, no console, no hooks.
- **It is stopped with SIGTERM and five seconds**, and then the cgroup is killed.
- **Its output goes to the log.**

**What an app may do is asked for at the install, in the fields of TR-181, and the provider sees it.**

| It needs | Field | Until then |
|---|---|---|
| To read or change the data model | `RequiredRoles`, `OptionalRoles`: the roles of [0035](0035-what-a-controller-may-do-is-in-its-roles.md) | Nothing |
| Objects of its own | `RegisterTrustPaths` | None |
| A right from Linux | `RequiredUserRoles`, by `Device.Users.Role.{i}.RequiredCapabilities` | None |
| A network | `NetworkConfig.AccessInterfaces` and `PortMapping`, each a row of ours | Loopback |
| Memory, CPU, flash | `Resources.` | A small default |
| To keep data | `ApplicationData.{i}.`, with its `Capacity` | Memory, gone at a stop |

dot1os has a few roles with names for what apps often need, such as to read the devices at home, to block one, and to choose a channel. A provider adds its own as rows.

**An app reaches the data model over USP**, on the two sockets that TR-369 has for it, at the paths that apps look for.

- **Each app has sockets of its own**, in its container only. Who is there is known by the socket, and not by what it says its name is.
- **An app is a controller row**, with the roles that it was given, and [0035](0035-what-a-controller-may-do-is-in-its-roles.md) holds for it as for any other.
- **It registers only below its `RegisterTrustPaths`**, and becomes an owner on the bus like a manager.
- **Each app has a budget**: messages and commits in a second, rows and bytes that the core holds for it, events passed on to a controller, and writes to flash. An answer has a
  largest size, and past it an error.
- **What an app wrote is known to be its own.** When it is removed, its rows go and the values that it changed are as before.

**This changes what 0024 says.** An app may change the firewall, Wi-Fi and the rest, as far as a role allows it. 0024 had: never the firewall. It also changes rule 3 of
[the plan](../plan.md#it-must-not-be-bricked): the system runs from memory and never needs a file system to start, and apps have a partition of their own.

The owner chose on 29 December 2026: a runner of our own, USP for apps so that those that exist run unchanged, rights by the fields of TR-181 and not by templates, that an app may
change what a role allows, the firewall included, that the rule of the plan does not have to hold for apps, and that this is for 0.2.0. The rest is proposed here.

**Still open, and to be settled before this is accepted:**

- **What the kernel needs for this costs**: a read-only file system, loop devices and the check of blocks. And what `apps` adds to the program. Both are to be measured on a router
  ([0013](0013-an-image-holds-only-what-its-router-needs.md)), beside crun, which is the runtime that we would take otherwise.
- **Each known way out of a container**, and how ours closes it or why it cannot happen here. Until that list is whole, nobody may say that ours is safer.
- **Which file system the partition has** on each kind of flash, and where it is on each router ([0016](0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)).
- **Which layer an app writes to** ([0007](0007-provider-and-subscriber-settings-are-separate-layers.md)), and who wins when a controller sets what an app set.
- **What happens to apps at an upgrade** when a new image has another version of one.

## Consequences

- A copy that is damaged costs a download. A gateway that is replaced has its apps again once it has its configuration.
- An app that is offline when the copy is lost stays stopped until the registry is reached.
- An app made for another system runs here, and is refused more often: it has to ask for each thing.
- The code that fences an app in is ours, and so are its flaws. A test app that tries to get out, and to do what no role allows, runs with every change.
- A large app costs the memory that it uses, and not its size.
- The first app to run is the [portal](https://github.com/cpecontainers/app-sample-portal): it reads, and serves a page to the home. The eleven things of the list are the test, in
  a lab.

## Alternatives

- **LXC or crun.** Used by many and read by many. They fence an app in and set its limits. To fetch, the network, restarts, roles and the model stay ours with either. LXC brings
  templates and tools that we do not want, and crun a `config.json` to write and read. crun is what we take if the list of ways out cannot be closed.
- **An OCI runtime in Rust as a library.** Less of our own code, with a `config.json` again. Its size was not measured.
- **Apps on the bus, as managers are.** Less to build. Every app that exists would have to be written again.
- **One shared socket, and a password for each app**, as TR-181 has it. It works, and puts a secret into the environment of each app.
- **A template for each kind of app.** What the context describes.
- **To unpack an image into memory at each start.** No file system at all. A 30 MB app would hold 30 MB of memory.
- **A file system that apps write their root to.** Simple, and nothing says afterwards whether an image is still what was installed.
