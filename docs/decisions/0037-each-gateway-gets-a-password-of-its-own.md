# 0037: Each gateway gets a password of its own

Status: Accepted
Date: 2026-12-29

## Context

[0020](0020-one-image-for-every-unit-and-each-proves-who-it-is.md) says that each gateway makes a key at its first start, and that the controller remembers it. The owner asked whether that
is too much, and how others do it. This is what their public sources said on 29 December 2026:

| | How a router shows who it is |
|---|---|
| OpenWrt | It has no controller. It makes its own keys for SSH and the web page at the first start |
| [OpenWISP](https://github.com/openwisp/openwisp-config/blob/master/docs/user/automatic-registration.rst), a controller for OpenWrt | A secret that all share is for the first contact, and each has a key after that. By default the key is worked out from the MAC address and the secret |
| [prplOS](https://gitlab.com/prpl-foundation/components/core/plugins/tr181-mqtt) | A name and password for the broker, or a certificate. The provider chooses |
| [RDK-B](https://github.com/rdkcentral/rdk-cert-config) | A certificate, from one of several places on the router |
| [USP](https://github.com/BroadbandForum/usp/blob/master/specification/security/index.md) | A certificate, a shared secret, or the word of a trusted broker (R-SEC.9). It advises against a secret that is not another one for each device |

Whoever has root on a router can claim any serial number, and can copy what is kept there. That is accepted. What is not accepted is that the owner of one router can be another one: with one image for
all, the password in it is known to everybody who takes one apart, and a serial number is no secret. Together they would be enough to get the Wi-Fi password of a neighbour.

## Decision

- **The login in the image is for the first contact.** It is in the provider's profile, and the same for all its gateways.
- **The controller gives each gateway a random password of its own**, with what TR-181 has for it: `Device.MQTT.Client.{i}.Password`, and `Username` if it wants. Each broker is a row, and each can have
  another password. dot1os adds no command and no step of its own.
- **A password that does not work is undone**, like every change that cuts the gateway off ([0034](0034-controllers-and-brokers-are-rows.md)). A new image does not bring the shared one back, because
  somebody changed it ([0033](0033-a-setting-that-nobody-changed-follows-the-image.md)).
- **A factory reset keeps it.** It belongs to what is needed to connect ([0007](0007-provider-and-subscriber-settings-are-separate-layers.md)).
- **The gateway makes no key by itself.** Certificates come later, for providers that want them. A provider that has them can put one in the settings today.

This takes the place of what 0020 says about the key and the first contact. The rest of it stays: one image, names that are read from the router, and no password that can be worked out.

The owner chose on 29 December 2026 that the controller gives a password, and that certificates come later.

**What a controller has to do.** This is not in dot1os, and nothing here is safer without it:

1. Let the shared login do no more than a first contact, for a serial number that has no password yet. It must not hear or say anything in the name of another gateway.
2. Send no secrets before something else agrees: the line that the gateway is on, a code that is used once, or a person. A provider can choose to accept everyone.
3. Set a random password over TLS, and take the shared login for this serial number no more once the gateway has come back with its own.
4. Report a second one that claims the same serial number. Let a person forget the password of a gateway whose flash was lost or replaced.

## Consequences

- A provider needs no authority for certificates, and a factory does nothing new.
- Whoever claims a serial number first gets it, if the controller has no check at the first contact.
- With a controller that does not do its part, all gateways share one login for good.
- The password is on flash as it is, until [#93](https://github.com/ispx-limited/dot1os/issues/93) decides about that. Whoever takes a gateway apart has that gateway and no other.
- Between a gateway and a broker without TLS, anybody on the way can read the password.

## Alternatives

- **A key that the gateway makes, as in 0020.** It never leaves the router, which is better. It needs code for certificates here, and a controller and a broker that remember them. It can come later without
  changing this.
- **A password worked out from the serial number or the MAC address and a secret.** Whoever gets the secret out of one gateway has the password of all.
- **The serial number alone.** Everybody could be everybody.
- **Certificates from a central authority.** The strongest, and somebody has to run it and get one onto each router.
