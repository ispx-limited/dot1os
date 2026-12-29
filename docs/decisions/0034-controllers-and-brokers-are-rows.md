# 0034: Controllers and brokers are rows

Status: Accepted
Date: 2026-12-29

## Context

A gateway had one controller behind one broker, and both were settings of the program. [0023](0023-every-part-of-a-network-is-a-row.md) says that there is never one of
anything, and names controllers. A provider may want a second one for its support or a partner, and a second broker for when the first is down.

## Decision

- **They are the tables of TR-181**: `Device.MQTT.Client.` for brokers, and `Device.LocalAgent.Controller.` with `MTP.` for who is reached over which. Whether a broker is TLS is its
  `TransportProtocol`.
- **All controllers are connected at once**, each over one broker at a time. The brokers of a controller are tried in the order of its rows, each once without a wait. When one that worked is
  lost, it begins with the first again. It does not leave one that works to go back to the first.
- **A controller counts only on the broker that it is on.** A broker can put any name on what it sends, so the broker of a partner cannot speak for the provider.
- **Each hears what it subscribed to.** A subscription is for whoever makes it.
- **Whoever made a change has to be reached after it**, if it may cut the gateway off, or it is undone. Another one that is still there does not count. If the USP manager was started
  again in between, nobody knows who it was, and whoever answers first counts.
- **The password of a broker is told to no controller**, and to no other broker.
- **`DOT1OS_USP_BROKER` and `DOT1OS_USP_CONTROLLER` stay.** They are the first rows, unless the image has rows of its own for these, and follow the image like the rest
  ([0033](0033-a-setting-that-nobody-changed-follows-the-image.md)).

The owner chose on 29 December 2026 that there are several of both, who has to answer, and that the settings stay. The rest follows from that or was needed to build it.

## Consequences

- A controller can move the gateway to another broker, and a move that does not work is undone.
- One authority file counts for all brokers. It can hold several authorities.
- Two rows for brokers at the same address need a `ClientID` each, because a broker lets one of the same name in at a time.
- What a controller may do is the same for all until there are roles.

## Alternatives

- **Settings for a second one.** Two is as arbitrary as one, and nobody could change them later.
- **A list of brokers that are all connected.** Each more is memory and a connection that has to be kept.
- **To go back to the first broker as soon as it is there.** It needs tries all the time, and a break in a link that works.
