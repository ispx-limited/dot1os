# 0031: The gateway asks for the time with a client of its own

Status: Accepted
Date: 2026-12-29

## Context

Most routers have no clock that runs without power. They start in 1970, and the time comes over the network. A certificate cannot be
checked without it, and events cannot be put in order.

How others do it, read in their source on 29 December 2026:

- **[OpenWrt](https://github.com/openwrt/openwrt/blob/main/package/utils/busybox/files/sysntpd)** runs the `ntpd` of BusyBox, as a user of its own with two
  rights. Its servers are from DHCP and from the settings, which name a public pool at first. It sets the clock at once whenever it is wrong by more than a second. Before
  that, [the clock starts](https://github.com/openwrt/openwrt/blob/main/package/base-files/files/etc/init.d/sysfixtime) with the time of the newest file in `/etc`.
- **[prplOS](https://gitlab.com/prpl-foundation/components/core/plugins/tr181-time)** runs chrony behind `Device.Time.` of TR-181, with a public pool at first.
- **[RDK](https://github.com/rdkcentral/utopia/tree/main/source/scripts/init/service.d)** runs `ntpd`, or chrony where that is turned on. chrony sets the clock at
  once in its first three rounds, and again when the connection comes back and it is wrong by more than a second.

What reads the time reads what strangers send, and may set the clock. A flaw in it is a way in to every home at once.

## Decision

- **The client is ours, in Rust, and speaks NTP version 4 only.** A question and its answer are 48 bytes each. An answer of another size
  or version is dropped.
- **It is a manager with one right**, to set the clock. It is not root, cannot change the network, and has no port open while nobody was
  asked. `dhcp` keeps having no rights.
- **The servers are those that a controller sets, or else those of the provider's DHCP, or else those of the model.** None is built in. The public
  pool [must not be the default of a product](https://www.ntppool.org/en/vendors.html) unless its maker has asked for a zone.
- **Most of those who answer have to agree.** Whoever does not is left out. If nobody can tell who is right, none is believed.
- **The clock jumps once, at the start.** After that the kernel moves it little by little, and learns how fast it runs. If the servers say that a clock which
  was right is wrong by more than a minute, they are not followed, and the status says so.
- **It starts with the later of two times: when the image was made, and when the last change was saved.** No server is believed that says it is earlier than the
  image. The last change does not count for that, because its time may be from a server that lied.
- **The kernel says whether the time is known**, with the flag that it has for this. The year says nothing about it any more.
- **On a machine whose clock is not ours, it is not set.** A container has the clock of the machine below, and `DOT1OS_CLOCK=no` is in its
  start.

## Consequences

- There is no program of others to follow for flaws. Those in ours are ours to find. It is fuzzed, and tested against chrony and Kea.
- NTP has no signature. Whoever sits between the gateway and its servers can lie at the start, and with one server nobody notices. A certificate that was
  checked then was checked against that time. NTS (RFC 8915) would end this, and is not built.
- A clock that was set wrong at the start stays wrong until `Device.Time.Enable` is turned off and on, or the gateway restarts.
- A gateway to which nobody names a server does not know the time.
- A server that speaks only version 3 cannot be used.

## Alternatives

- **chrony.** Good, and used for years. It is written in C, and each of its fixes would have to reach every home. There is no signed upgrade yet to bring them.
  It is the one to go back to if somebody needs NTS, or the gateway has to give the home the time.
- **ntpd of BusyBox.** Small, and in C as well. BusyBox is only in images made to find faults with.
- **Part of `dhcp`.** It would save a process and about 0.1 s of the start, and give the right to set the clock to what reads DHCP.
- **Saving the time now and then.** It wears the flash, and the time of the last change does the same.
