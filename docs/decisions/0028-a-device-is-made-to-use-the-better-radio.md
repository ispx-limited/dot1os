# 0028: A device is made to use the better radio

Status: Accepted
Date: 2026-12-28

## Context

A gateway has several radios with the same name on them, and the device chooses. Many choose badly: a phone beside the gateway
stays on 2.4 GHz, and one that was carried away holds on to 5 GHz until nothing gets through.

A gateway has two ways to change that. It can ask, which the standard has since 802.11v. The device may say no, and older ones do not
know the question. Or it can disconnect the device and not let it back on that radio for a moment, so that it has to join another one.
That also moves devices that do not listen. It breaks off what the device was doing, such as a call, and some devices may then avoid the
network for a while.

TR-181 has both, in the tables for networks of several gateways, with a setting for each radio: never, ask, or make it go.

## Decision

- **A device is asked first, and then made to go.** It has five seconds to follow. If it stays, or cannot be asked, it is disconnected and
  kept off that radio for ten seconds, or until it tried another one and did not get in.
- **A provider can soften that** for each radio, with `SteeringPolicy` of TR-181: 1 is as above and is what a new gateway does, 2 only
  asks, and 0 leaves everybody where they are.
- **Only between radios with the same network**, by name and password.
- **Only to where the device can go.** It says which bands it has when it joins, or it was seen there before. Many phones say nothing. Such a
  one is taken to have every band below the one it is on. To one above it is asked, and not made to go.
- **Towards the faster radio** when it would still be heard well there: 8 dB better than weak. **Towards the one that reaches farther** when it
  is weaker than `RCPISteeringThreshold`, -75 dBm at first.
- **Not in the middle of something.** One that carries more than 6 Mbps is left until it is done, unless it is weak where it is.
  [DAWN](https://github.com/berlin-open-wireless-lab/DAWN) for OpenWrt does the same.
- **Not back and forth.** It has to be in the wrong place at two looks, five seconds apart. After a move it is left alone for a minute, after a
  failed one for five, and after three failed ones for a day.
- **A controller sees what came of it**, in the counters that TR-181 has: how many were asked and followed, and how many were
  kept off and gave in.
- **Each move is logged**, with the device, from where and to where, how long it took, how loud the device was before and after, and why it
  failed. The last 16 of each device are in `SteeringHistory` of TR-181 while it is connected, until a restart. An event tells of each at once,
  so that a controller can keep them for longer.
- **Nothing depends on the name of a band.** A higher frequency carries more and reaches less far, and that is the whole rule
  ([0021](0021-a-radio-says-what-it-can-do.md)).

## Consequences

- A call can break off when a device is moved that does not follow by itself, because it carries far less than 6 Mbps. It is the price
  of moving those too.
- The same tables serve mesh, when it comes: another gateway is one more row.
- How busy a radio is plays no part yet.
- The numbers here are a first choice. They have to prove themselves in homes.
- Tried on a WHW03 V2 with a phone, carried to another floor and back. At -76 dBm on 5 GHz it was asked, did not follow, and was made to go. It
  was at -67 dBm on 2.4 GHz then. Back beside the gateway it followed when it was asked, within a second.
- A lower band should be heard better, and with that phone it was. One computer was heard 8 dB worse on it, so it does not hold for every device.
- Tried on a WHW03 V2 with that computer, both ways. One that follows is away for less than 0.1 s, and one that is made to for 0.2 to 1.8 s. In
  2 of 11 forced moves the first try to join 2.4 GHz failed, and it took 3 and 12 s. Joining by itself failed there in the same way.

## Alternatives

- **Only ask.** Kinder, and the devices that need it most are those that do not listen. It is one setting away.
- **Do not answer a device on 2.4 GHz at first.** It slows down every join, and devices that have only that band suffer.
- **One name for each band.** The subscriber then has to choose, and chooses once.
