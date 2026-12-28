# 0020: One image for every unit, and each proves who it is

Status: Proposed
Date: 2026-12-28

## Context

Every gateway needs things that no other one has: a serial number, addresses, passwords and a way to prove who it
is. Today `pack.sh` puts a serial number and a broker password in each image. That works for a lab. A maker cannot
build an image for each unit, and a provider will not type passwords for each home.

Makers have solved a part of this. The factory writes each unit's addresses and serial number to its flash, and
prints a label. The WHW03 V2 has a part of the flash for it, called
[`devinfo`](https://github.com/openwrt/openwrt/blob/9b2171e9c4934faed2e074f9075c26686b55b505/target/linux/ipq40xx/files-6.12/arch/arm/boot/dts/qcom/qcom-ipq4019-whw03v2.dts#L166).

Label passwords have a bad history. Some makers calculated them from the serial number or the MAC address, which a
Wi-Fi router sends to anyone nearby. The method is in the firmware, so one person who reads it can open every unit.
[Researchers found this](https://www.usenix.org/conference/woot15/workshop-program/presentation/lorente) in
routers all over the Netherlands. In the United Kingdom
[the law](https://www.legislation.gov.uk/uksi/2023/1007/schedule/1/made) now asks for a password that is unique to
each product or set by its user, and that is not based on a counter, on public information, or on a serial number
without proper cryptography.

A serial number is a name and proves nothing. Anyone can claim one.

## Decision

**One image for each router model, the same for every unit.** It holds nothing secret and nothing about one unit.
A provider adds one file that is the same for all its gateways: where its controller is, and which certificate
authority to trust for it. That is not secret either.

**What the factory wrote is read from the router.** The file in `image/routers/` says where each value is. A
maker with a new router says where its values are, or writes them in our format, one `NAME=value` on each line in a
part of the flash that is read-only afterwards:

| Value | Needed | What it is |
|---|---|---|
| Serial number, maker, MAC addresses | Yes | Names. Never used as a secret or to make one |
| Label password | No | Random, made in the factory, and printed on the label |
| Key and certificate | No | Made for this unit, and signed by the maker |

**No password can be worked out.**

- dot1os has no code that makes a password from a name, and does not accept a router whose maker does.
- There is no default password for an administrator, and no account that all units share.
- A random label password is used for the first Wi-Fi network and for the subscriber's login, from inside the home
  only. It never opens root, SSH or anything on the provider's side.
- Without one, the gateway makes a random password at its first start and tells its controller over the encrypted
  link once it is accepted. The subscriber sees it in the provider's app. Wi-Fi stays off until then.

**Each gateway proves who it is with a key.** It makes the key at its first start, keeps it in its saved state,
and only the USP manager can read it. A factory reset does not remove it. A chip that can hold a key does so
through its `chipset-*` crate. The certificate names the gateway's USP endpoint, as
[USP requires](https://usp.technology/specification/) (R-SEC.0a). The gateway talks to a controller only over an
encrypted link, and only if the authority in the provider's file vouches for it.

**The first contact decides nothing by itself.** What happens depends on what the gateway can show:

| It shows | The provider's side |
|---|---|
| A certificate from its maker, for a serial number the provider bought | Accepts it with nobody involved |
| Only its own key, as a router that was given dot1os later does | Holds it, with no settings or secrets sent, until something else agrees: the access line it is on, a code that is used once, or a person |

After that, the controller accepts this key and no other for that serial number (R-SEC.8). A second gateway with the
same serial number is refused and reported. A person must agree before a key is replaced.

**A maker can check its work.** One command reads a unit on the line and says what is missing. Given a batch, it
fails when a password repeats, counts up, is too short or contains the serial number or MAC address.

## Consequences

- A factory does what it does now, and at most writes one more value. A provider imports a list of serial numbers
  and ships the boxes.
- An old router keeps its label, where the label password is one we can read and trust. Which routers those are has
  to be looked at one by one. We have not read this part of a WHW03 V2 yet.
- Taking a gateway apart gives away that gateway and no other
  ([0010](0010-root-is-not-locked-behind-a-vendor.md)). Its key can be copied by somebody who has root on it, unless
  the chip holds the key.
- A router without a maker's certificate is as safe as the check at its first contact. A provider that accepts every
  one that calls has no check, so a controller must not do that unless it is told to.
- The batch check finds careless passwords. It cannot prove that a maker's method is a good one, so we ask for that
  in writing.
- The controller has work to do as well: hold, accept, refuse, and replace a key. This is not in USP, and each
  controller needs it.
- Settings must survive a restart before any of this can work, and they do not on a router today.
- Order of work: values read from the router, settings that are saved, the key with encryption, then passwords with
  Wi-Fi. `pack.sh` keeps its settings folder, for labs only.

## Alternatives

- **Calculate passwords from the serial number with a secret key.** The law allows it. The key must stay out of the
  image, and then the router cannot do the calculation, so the factory has to write the result anyway. Random is
  simpler and has no key to lose.
- **Use the chip's own number.** It is a name too, and programs can often read it. It adds nothing to a random value.
- **An image for each unit.** What we do in the lab. It puts secrets in files that are copied around.
- **[Secure Zero Touch Provisioning](https://www.rfc-editor.org/rfc/rfc8572.html) or
  [BRSKI](https://www.rfc-editor.org/rfc/rfc8995.html).** Standards for the first contact of network equipment. They
  start from a certificate that the maker installed, which the routers we begin with do not have, and they are a
  second protocol beside USP. A maker's certificate made for them can be used here.
