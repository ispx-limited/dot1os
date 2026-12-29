# 0033: A setting that nobody changed follows the image

Status: Accepted
Date: 2026-12-29

## Context

An image brings the rows and values that a gateway starts with, from its model and from the provider. Until now they counted at the first start, and were
then saved like anything that a controller set. A provider that has another address for its controller in the next image reached only new gateways with it, and nobody could
tell what was a default from what was a choice.

## Decision

- **The gateway keeps which settings came with the image and were not set since.** Setting one makes it the controller's, also to the same value.
- **After an upgrade these follow the new image**: a field, a row that is new, and a value that is in no table. A field that the new image says nothing about goes back to what dot1os has.
- **A row that is no longer in the image goes**, if nobody changed anything in it and nothing that stays points at it. A provider that moves from DHCP to PPPoE does not leave
  both behind.
- **What somebody set stays, and what somebody deleted does not come back.**
- **It is all or none.** If one of them makes no sense, nothing is changed, and the console says why.
- **An image that is given up on takes its defaults with it.** The one before finds its own to be missing, and brings them back, with the same numbers.
- **A gateway from before this keeps all that it has**, because nobody knows what of it was changed. It gets the values and the tables that it never had, and no more rows in a table that
  it uses. From then on it is as above.

The owner chose this on 29 December 2026.

## Consequences

- A provider changes the defaults of all its gateways with an image, and does not write over what was set for one of them.
- An upgrade can change how a gateway reaches the internet. If it is then not managed any more, its start is not proven, and it goes back
  ([the way back](../architecture.md#a-new-image)).
- A controller that wants to be sure of a value has to set it, even if it is that already.
- The configuration on flash has a list of names more.

## Alternatives

- **Only at the first start.** As it was.
- **The image always wins.** What was set for one home would be gone after each upgrade.
- **To compare with the defaults of the old image.** Whoever chose the same value on purpose would lose it.
- **To keep rows that are no longer in the image.** Two ways to the internet would be left on one socket.
