# Roadmap to 1.0.0

What comes in each version, and when it is done. What 1.0.0 means is in [the plan](plan.md#what-100-means): an internet provider can put
dot1os on one supported router, in a real home, and leave it there.

**There are no dates.** A version is ready when everything in it is done and tested. The order inside a version is the order of work.

## 0.1: what works today

A home is online through dot1os, over DHCP and PPPoE, with IPv4, IPv6 and Wi-Fi. A controller manages it over USP, and a bad change undoes
itself. This version gives that a number.

| | What | Done when |
|---|---|---|
| 1 | The checks run by themselves | Every pull request runs `lint`, `test`, `arm` and `advisories`, and cannot be merged without them |
| 2 | Versions | A release is made from the titles of the pull requests, with a list of changes, and the gateway says its version to the controller |
| 3 | What a release holds | The router in a container, and the list of everything that it is made of. No image with firmware of others until its licence is looked at |

## 0.2: safe to manage

A provider can manage a gateway over the open internet, and give it a new system from far away. dot1os becomes public with this version.

| | What | Done when |
|---|---|---|
| 1 | A clock | It has the right time soon after every start, from the servers that the provider names. Events and logs carry it |
| 2 | An encrypted link to the controller | It talks to a controller only over TLS, and only to one that the provider's authority vouches for |
| 3 | Each unit proves who it is ([0020](decisions/0020-one-image-for-every-unit-and-each-proves-who-it-is.md)) | It makes its own key at the first start. A second gateway with the same serial number is noticed |
| 4 | Signed upgrades, asked for by the controller | A signed image is installed, proves itself or goes back, and the controller is told. One that is not signed is refused |
| 5 | Nothing open towards the internet | SSH answers from the home only, in images for finding faults as well |
| 6 | Secrets on flash | Somebody who takes a router apart finds no password that is good for another one |
| 7 | A way to report flaws | It is written down where, and how fast there is an answer |
| 8 | Ready to be public | Read as a stranger would: no internal names, nothing about our lab, no private reasoning. A new repository with a history of its own |

## 0.3: an ordinary home

Somebody who does not know that dot1os exists has nothing to complain about, and the provider's support can help them.

| | What | Done when |
|---|---|---|
| 1 | A DNS server in the gateway | Computers at home ask the gateway. It answers from memory, and goes on when one of the provider's servers is away |
| 2 | Settings for the subscriber ([0007](decisions/0007-provider-and-subscriber-settings-are-separate-layers.md)) | Provider and subscriber each have a layer, and the gateway says which one a value is from. It starts with a decision about how USP writes to each |
| 3 | Opening a port | A game console or a camera at home is reached from outside, if the subscriber or the provider wants that, for IPv4 and IPv6 |
| 4 | Finding faults from far away | A controller has the gateway ping, trace, look up a name and measure its speed, and reads its log |
| 5 | osvbng as the provider | In a lab, a home is online through osvbng over PPPoE and DHCPv6, and stays online when it moves to another node |
| 6 | PPPoE and IPv6 on a real router | A home uses both, and the speed over PPPoE is on [the goals page](goals.md#measured) |
| 7 | The old prefix after a restart | A computer that did not notice the restart hears that its address is no longer good ([9096](standards.md#ipv6)) |
| 8 | A day with a phone | A phone stays connected from morning to evening, and its moves between radios are in the log |

## 0.4: mesh

One home, several access points, and nobody has to choose one.

| | What | Done when |
|---|---|---|
| 1 | Wi-Fi in the labs | In containerlab, phones join dot1os over pretend radios, and one can walk away |
| 2 | How an extender works | A decision: how it joins and proves who it is, how the two are linked, and whether it is a smaller program or the same one with a setting |
| 3 | An extender joins | In a lab, one that is new gets its settings from the gateway, and one that is not ours gets nothing |
| 4 | The link between them | Over a cable and over Wi-Fi. It comes back by itself |
| 5 | Moving devices between them | In a lab, a phone that walks through a home is always on the better one, with 802.11k |
| 6 | On real routers | Two extenders and a gateway in a real home, with the speed at each measured |

## 1.0.0: proven

Nothing new. What is there is shown to last.

| | What | Done when |
|---|---|---|
| 1 | It comes back | 20 restarts in a row, 5 of them by cutting the power, with no help |
| 2 | A second router model | Another chip or another maker, and what had to change for it is written down |
| 3 | The [targets](goals.md#targets) | Each is met on a real router, or changed with the reason |
| 4 | Restart time | Internet and Wi-Fi within 20 s of switching it on |
| 5 | 30 days | In more than one home, without a visit or a power cut to fix it |
| 6 | For whoever runs it | A provider that has never seen dot1os puts it on a router and into its controller, with the documents alone |

**Mesh does not hold up 1.0.0.** If the real extenders are not proven by then, they come right after it.

## Later

Wanted, and in no version yet: apps in containers, installed by the provider. A generic image for PCs, and forwarding in eBPF where measurements
ask for it. Links over several bands of Wi-Fi 7. Transmit power, WPS and 802.11r, when a provider asks.
