# 0021: A radio says what it can do

Status: Accepted
Date: 2026-12-28

## Context

Wi-Fi changes every few years. 6 GHz came with Wi-Fi 6E and links over several bands with Wi-Fi 7, and there will be more.
A list of bands, channels or widths in our code is out of date the day after it is written. It can also be wrong at once:
channel 1 is in the 2.4 GHz band and in the 6 GHz band, so a channel does not say which band it is in.

Linux knows all of this. The driver of each radio reports its bands, channels, widths, standards and how many networks it
can carry, and the kernel applies the rules of the country. TR-181 has a place for it: version 2.22 has 6 GHz, 802.11be,
320 MHz and links over several radios.

## Decision

- **dot1os asks the radio.** What a radio can do is read from the kernel when it appears, and published as TR-181 has it:
  `SupportedFrequencyBands`, `SupportedStandards`, `PossibleChannels`, `SupportedOperatingChannelBandwidths`. Our code holds
  no list of channels, and does not work out a band from a channel.
- **What it should do is configuration.** Radios, networks, access points and their security are rows in `Device.WiFi.`,
  changed by a commit like everything else. A network can be on one radio or on all, and a radio carries as many as its
  driver allows. A setting that the radio cannot do is refused, with the reason.
- **Bands and standards are values that pass through.** One that we have never seen is shown to the controller and left
  alone. To use it takes a driver, a hostapd that knows it, and at most a change where hostapd's settings are written.
- **WPA3 from the start.** A new network takes WPA3, and WPA2 beside it where the band and the provider allow that. In
  6 GHz there is WPA3 only, as the standard asks. Nothing older than WPA2 is offered.
- **The country is a setting, and there is no default.** Without one the radios stay off. The rules themselves are in the
  kernel's database, which is updated apart from us.
- **hostapd runs without root**, as its own user, with the two rights that it needs.
- **Tested without the hardware.** The kernel can pretend to have radios, with 6 GHz and Wi-Fi 7 among them. The emulated
  router has these, and a client that connects to them, in a test on every change.

## Consequences

- A router with 6 GHz or Wi-Fi 7 needs its driver and firmware, and no change to the Wi-Fi manager to be described.
- Drivers do not always tell the truth about what they can do. What is wrong for one router is put right in its
  description ([0022](0022-a-model-is-a-description-that-its-maker-owns.md)), and not in the manager.
- WPA3 needs a cryptography library that hostapd can use, and the one built in to it is not enough. The link to the
  controller needs one too, and [0013](0013-an-image-holds-only-what-its-router-needs.md) allows one of each. Which one
  is still open.
- A controller that knows an older TR-181 does not know the newer values. It sees them as text.

## Alternatives

- **A table of bands and channels in the code.** Quick, and it is what we wrote first. It could not tell 6 GHz from
  2.4 GHz.
- **One fixed setup for each router.** Easy to test, and every provider would need its own build to change a channel.
- **Write our own hostapd.** [0005](0005-linux-and-its-drivers-stay.md) says no.
