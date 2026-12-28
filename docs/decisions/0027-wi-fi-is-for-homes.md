# 0027: Wi-Fi is for homes

Status: Accepted
Date: 2026-12-28

## Context

TR-181 describes far more Wi-Fi than a home needs: logins for companies, hotspots, and power for use outdoors. Other gateway
systems have nearly all of it. We looked at the code of two, [prplOS](https://gitlab.com/prpl-foundation) and
[RDK-B](https://github.com/rdkcentral), and did not run it. Each part of it would cost room in an image that has 6 MB, tests, and flaws to
follow for years.

dot1os is for the gateway that an internet provider puts in a home.

## Decision

**Something is built when a home or a provider needs it now.** That TR-181 has it, or that others ship it, is no reason. Each part takes room,
tests, and care for flaws for as long as the gateway is in use.

| Built | Later, or when a provider asks | Left out |
|---|---|---|
| A scan of the neighbours, and a better choice of channel | Mesh and extenders | Logins for companies (802.1X and RADIUS) |
| Moving devices to the better radio (802.11v) | Neighbour lists for devices (802.11k), with mesh | Passpoint |
| | Transmit power | Power for outdoors in 6 GHz (AFC) |
| | WPS | Motion sensing |
| | Links over several bands (Wi-Fi 7) | |
| | Fast roaming (802.11r) | |
| | A filter by MAC address | |
| | Open networks with encryption (OWE) | |

- **The first column is done.** The next thing to build is not Wi-Fi.
- **802.11k comes with mesh.** With one gateway, a device that is asked to move is told where to anyway.
- **Transmit power waits.** Nearly every home wants all that the country allows, and has it.
- **Mesh is the first of those that wait.** Many homes need more than one gateway to cover them. It gets a decision of its own.
- **Links over several bands wait for a router that has them.** We have none to try them on.
- **WPS waits.** A code to scan does the same for most devices. If it is built, it is off until somebody turns it on, and has a button and never a
  PIN, because a PIN can be guessed.
- **What is left out is not in the data model.** A controller does not see it, and hostapd is built without it.
- **A code to join by camera needs nothing from us.** The controller or the provider's app has the name and the password, and can draw it.

## Consequences

- A provider that serves companies needs another gateway, or a manager of its own in the place of ours
  ([0024](0024-whoever-writes-a-manager-describes-it-the-same-way.md)).
- Whoever wants something of the last column built changes this decision first.
- A home that one gateway does not cover has to wait for mesh.

## Alternatives

- **Everything that TR-181 has.** It would look complete in a table, and nobody in a home would notice.
- **Only what the first provider asks for.** Each would then find something missing that every home needs, such as a good channel.
- **Mesh first.** It rests on the scan and on moving devices, so these come first anyway.
