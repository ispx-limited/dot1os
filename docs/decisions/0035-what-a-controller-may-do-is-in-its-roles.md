# 0035: What a controller may do is in its roles

Status: Accepted
Date: 2026-12-29

## Context

With several controllers ([0034](0034-controllers-and-brokers-are-rows.md)) one of them may be a partner, or a tool of the support, that should see a part of a gateway and
change less. TR-181 and TR-369 have roles for this.

## Decision

- **The roles of TR-181, with every right they have**: `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.` To read, write, execute and be told, for parameters, objects, rows,
  and commands and events. A controller has them in `AssignedRole`, and may do what one of them allows.
- **Without a role a controller may do nothing.**
- **What it may not read is as if it was not there**, also in the description of the data model, and in what a search finds by it. What it may not do is refused with 7006.
- **A role with an entry that makes no sense allows nothing.** That entry may be the one that forbids something.
- **Two entries of a role with the same order make no sense**, because neither comes first.
- **A target is a path, with `*` for any row.** A search as a target is not taken: what it is about would change with each value.
- **The last way to change the roles stays open.** A change after which no controller could change them any more is undone, like one that cuts the gateway off.
- **The controller of `DOT1OS_USP_CONTROLLER` may do everything**, as before.

The owner chose on 29 December 2026 to have all of the roles of TR-181. The rest was chosen while it was built, each time what is closed over what is open.

## Consequences

- A role that may write `Device.LocalAgent.Controller.`, `Device.LocalAgent.ControllerTrust.` or `Device.MQTT.` can give itself all the rest. One for a partner leaves these out. It
  should not have `Device.LocalAgent.Subscription.` as a whole either, because the subscriptions of the others are in there.
- What a target allows counts for all that is below it, also below a single row.

## Alternatives

- **Full control or read only, for each controller.** Less to build, and a partner sees every home's Wi-Fi names.
- **All may do everything.** As it was with one.
- **Not here, and only in the controller.** Then the broker of a partner is all that stands between them and the gateway.
- **The rest of `ControllerTrust`**: roles by certificate, challenges, trust at first use, and roles for secrets. Nobody has asked for them.
