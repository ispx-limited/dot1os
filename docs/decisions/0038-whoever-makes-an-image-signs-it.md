# 0038: Whoever makes an image signs it

Status: Accepted
Date: 2026-12-29

## Context

A controller has to be able to bring a new system to ten thousand gateways, and nobody else may. Images are made by a provider for itself, by an integrator for many providers, or by us for everybody.

OpenWrt and prplOS sign an image with a key of whoever built it, and check it only if that is turned on. Without that an image that is not signed is installed. An image also has a checksum, which finds
damage and which anybody can make.

## Decision

- **The key belongs to whoever makes the image.** The image has the public half, and there can be several. An image of ours has ours, and that of an integrator has the integrator's.
- **A signature allows, and the controller decides.** Nobody can install anything with the key alone.
- **What a controller brings has to be signed.** There is no way to turn that off. Root on the router can install what it likes ([0010](0010-root-is-not-locked-behind-a-vendor.md)), so trying things stays easy.
- **The keys are rows, and a controller can add one.** So a provider changes to images of its own without asking anybody. The last key cannot be taken away.
- **An image names its provider.** A gateway of one provider refuses the image of another. A gateway without a name takes any, which is how it gets one.
- **An older image may be installed**, down to a day that the one that runs can name.
- **Without a key an image is made with a warning**, and a gateway that has it refuses upgrades.
- **ECDSA on the curve P-256, with SHA-256.** It is in the program already for TLS, and the hardware and services that keep keys have it.
- **The commands are those of TR-181**, `Download()` and `Activate()`, in the program that proves a start. Another process would cost time at each start.

The owner chose on 29 December 2026 whose keys count, that a controller can add one, and what happens with older images and without a key.

## Consequences

- Whoever takes over a controller that may add keys can bring any system. A provider that does not want that gives the right to another controller ([0035](0035-what-a-controller-may-do-is-in-its-roles.md)).
- Whoever loses the only key cannot upgrade their gateways from far away any more.
- The bootloader does not check anything. Somebody with the router open can start what they like, as before.
- We need a key of our own that is kept offline before we publish images ([#87](https://github.com/ispx-limited/dot1os/issues/87)).

## Alternatives

- **Only our key.** Nobody could make an image without us.
- **A key of ours in every image as well.** Whoever steals it could bring a system to every gateway there is, with one controller.
- **We sign the first image of somebody who leaves.** They would have to ask us.
- **A main key that vouches for others.** Better when a key is stolen. It can be added later, because the keys are rows.
- **Ed25519.** Smaller, and fewer places that keep keys have it.
- **Checks by the bootloader.** It cannot be changed on the routers that we have.
