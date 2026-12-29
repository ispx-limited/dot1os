# Standards

Which standards the way to the provider and the time follow, and where we do something else on purpose
([0029](decisions/0029-the-way-to-the-provider-is-ours-and-follows-the-rfcs.md)). What is not on this page is not built. The data model is
TR-181, and [the reference](reference.md) has all of it.

## DHCP for IPv4, as a client

| RFC | What | How it is tested |
|---|---|---|
| [2131](https://www.rfc-editor.org/rfc/rfc2131) | Discover, request, renew with its own server, rebind with any, give back, and ask again for the same address after the cable was pulled. Waits that grow up to 64 s, with chance in them | Step by step, and against ISC Kea |
| [2132](https://www.rfc-editor.org/rfc/rfc2132) | Mask, routers, DNS servers, the times to renew and rebind. A provider sets any other option to send in `SentOption` | Against ISC Kea, which refuses who does not send it |
| 2132, 8.3 | The servers of the time | Against ISC Kea |
| [3396](https://www.rfc-editor.org/rfc/rfc3396) | An option in several pieces is one, also when it goes on in the fields for the server and file names | Step by step |
| [3442](https://www.rfc-editor.org/rfc/rfc3442) | Classless routes, and then the router option counts for nothing | The examples of the RFC, and against ISC Kea |
| [4361](https://www.rfc-editor.org/rfc/rfc4361) | A name of its own for the gateway, which stays the same | Against ISC Kea |
| [6842](https://www.rfc-editor.org/rfc/rfc6842) | An answer to another name is dropped | Step by step |

**Where we do something else**

| The RFC | What we do | Why |
|---|---|---|
| 2131, 4.1: SHOULD wait 4 s for the first answer, and twice as long each time | Ask again after 0.25 and 0.5 s, then six times after a second, and then twice as long each time, up to 64 s | A switch often lets nothing through for some seconds after the cable is in. With 4 s a start took up to 4 s longer |
| 2131, 4.4.1: SHOULD wait 1 to 10 s before the first question | Ask at once | Somebody waits for the internet. The later tries are spread by chance, which keeps a street apart after a power cut |
| 2131, 4.4.1: SHOULD check with ARP that nobody has the address | Do not | Many provider networks answer ARP for every address on behalf of others, so each address would look taken. It would also add seconds to every start |
| 2131, 4.4.2: MAY keep the address over a restart | Ask from the start | It would wear the flash. A server gives a client that it knows the same address |
| 3203: a server can force a renewal | Not taken | It must be signed, and nobody has asked for it |

**The name of the gateway** is the hardware address of its first socket, by number, for DHCP and DHCPv6 alike. It waits up to ten seconds for
that socket, because they come in any order, and a provider that sees another name sees another customer.

**A server may give another address after the first upgrade to this.** Before, a gateway sent no name, and servers knew it by its hardware
address. With the name of RFC 4361 it is a new client to them. That happened once on a WHW03 V2. A provider that ties an address or a line
to the hardware address looks at the message itself, or sets option 61 in `SentOption` to what it expects.

**What a provider cannot do.** A route for addresses of the home is left out, so that nobody can draw the home's own traffic away.

## PPPoE, as a client

| RFC | What | How it is tested |
|---|---|---|
| [2516](https://www.rfc-editor.org/rfc/rfc2516) | Finding a provider, by name or service if one is set, and a session with it. What the provider gives it to repeat is repeated, and a refusal is told with its reason | Step by step, and against the PPPoE server of Roaring Penguin |
| [4638](https://www.rfc-editor.org/rfc/rfc4638) | Packets of 1500 bytes, where the provider and the port have room for them, and 1492 where not | A full packet to pppd |
| [1661](https://www.rfc-editor.org/rfc/rfc1661) | The whole table of states, for the link and for IPv4 on it. Echoes both ways. What nobody knows is refused | Step by step, against pppd, and fuzzed |
| [1994](https://www.rfc-editor.org/rfc/rfc1994) | CHAP with MD5, also when the provider asks again later | Step by step, and against pppd |
| [1334](https://www.rfc-editor.org/rfc/rfc1334) | PAP, if the provider wants it | Step by step |
| [1332](https://www.rfc-editor.org/rfc/rfc1332), [1877](https://www.rfc-editor.org/rfc/rfc1877) | The address, and DNS servers | Step by step, and against pppd |

**What we do beyond them**

- **A provider that died is noticed** when three questions in a row, 10 s apart, have no answer. Both numbers can be set.
- **It comes back by itself**, after 1 s at first and then less often, up to once in a minute, with chance in it, so that a town does not come back
  all at once. After a login that was refused it is 5 s at first and up to 5 minutes, because some providers lock a line.
- **A session from before a power cut is ended.** While there is none, a packet of an old one is answered with the end of it. Some
  providers allow one session, and would keep the home waiting until they notice.
- **TCP is told what fits.** Where a packet has less room than usual, both ends of each connection hear so (MSS). Some networks on the
  way do not tell when a packet was too large, and pages would then not load.

**Where we do something else**

| The RFC | What we do | Why |
|---|---|---|
| 1661, 6: quality reports, smaller heads | Refused | RFC 2516 does not want the second, and nobody uses the first |
| 1332: compressed heads of TCP | Refused | They are for modems |
| 1994: MS-CHAP and others in the place of MD5 | Not there | The provider is offered CHAP with MD5. It can be added if one needs it |

## IPv6

| RFC | What | How it is tested |
|---|---|---|
| [9915](https://www.rfc-editor.org/rfc/rfc9915) | DHCPv6 as a client, which took the place of 8415: solicit, request, renew, rebind, release, and only asking for DNS servers. An address and a prefix, the best of several servers, and waits up to an hour or what the server says | Step by step, against ISC Kea and the server of the KAME project, and fuzzed |
| 9915 | As a server at home: DNS servers, addresses for each network that wants them, and prefixes. Who renews after the prefix changed hears of the old and the new one together | Step by step, against the client of ISC and our own, and fuzzed |
| [5908](https://www.rfc-editor.org/rfc/rfc5908) | The servers of the time, by address or by name | Step by step, and an address against ISC Kea |
| [9818](https://www.rfc-editor.org/rfc/rfc9818) | A /64 for each router at home, the way to it, and no more than the provider gave | One dot1os behind another, in a lab |
| [6603](https://www.rfc-editor.org/rfc/rfc6603) | A part of the prefix that the provider keeps for the line is given to nobody | The example of the RFC |
| [5072](https://www.rfc-editor.org/rfc/rfc5072) | IPv6 over PPP. It and IPv4 know nothing of each other, and one goes on without the other | Step by step, and against pppd |
| [4861](https://www.rfc-editor.org/rfc/rfc4861), [4862](https://www.rfc-editor.org/rfc/rfc4862) | Router advertisements and SLAAC. Towards the provider it is Linux that does it | Step by step, against radvd and Linux |
| [8106](https://www.rfc-editor.org/rfc/rfc8106), [4191](https://www.rfc-editor.org/rfc/rfc4191) | DNS servers, and the provider's prefix as a route, in what the home is told | In a whole image |
| [7084](https://www.rfc-editor.org/rfc/rfc7084) | What a home router has to do: a /64 for each network, no router without a way out, nothing sent round, and a word to who uses an old address | In a whole image |
| [9096](https://www.rfc-editor.org/rfc/rfc9096) | A prefix that changes: short times, the old one taken back at once, the same names after a restart, and nothing released then | A provider that changes the prefix, in a whole image |

**Where we do something else**

| The RFC | What we do | Why |
|---|---|---|
| 9915, 18.2.10.1: MUST decline an address that somebody else has | Linux finds it and does not use it, and `IPAddressStatus` says `Duplicate`. The server is not told | On a provider's line there is nobody else. It is open, and will be done if it is ever seen |
| 9915, 18.2.11: a server can ask for a renewal | Not taken, and not offered | It must be signed with a key that the server sends in the open first |
| 9915, 18.2.7: a release SHOULD be sent more than once | Once | It is only when a row is deleted, and the server forgets by itself |
| 9915, 18.2.12: nobody answers after a cable was pulled | We keep what we had, and look for a server at the same time | A provider that forgot us with the last PPPoE session never answers for it |
| 7084, WPD-4: ask for a prefix when the router says so | Ask always | Some do not say so and have one |
| 9096, 3.5: SHOULD remember prefixes over a restart | Do not yet | A computer that did not notice the restart may use an old address for 45 minutes. It would be written to flash only when a prefix changes |
| [6092](https://www.rfc-editor.org/rfc/rfc6092): let IPsec in | Nothing gets in | A home does not expect it. A provider can open a policy |
| 8106: DNS servers in the provider's own router advertisements | Not read | They come over DHCPv6 as well |
| 7084, 4.4: 6rd and DS-Lite | Not there | Nobody has asked for them |
| 9096, 3.5: SHOULD remember who has what over a restart | Only over one of the server, and not over one of the gateway | A router at home asks again when its cable comes back, and gets the same. One behind a switch may not notice, and is not reached for up to 22 minutes |
| 9915, 18.3.11: a server MAY ask its clients to renew | Do not | A router at home hears of a new prefix when it asks for more time, within 22 minutes |

**Nobody at home can take everything.** One computer gets four addresses and four prefixes at most, and there are 512 in all.

## The link to the controller

USP over MQTT 3.1.1 over TLS where the address of the broker is `mqtts://` ([0032](decisions/0032-one-program-one-openssl-and-whose-word-counts.md)). OpenSSL does the cryptography.

| RFC | What | How it is tested |
|---|---|---|
| [8446](https://www.rfc-editor.org/rfc/rfc8446), [5246](https://www.rfc-editor.org/rfc/rfc5246) | TLS 1.3 and 1.2. The older ones are not spoken | Each version against a server of OpenSSL |
| [9325](https://www.rfc-editor.org/rfc/rfc9325) | Only AES-GCM with keys made for this connection (ECDHE). No compression and no renegotiation | By its settings |
| [9525](https://www.rfc-editor.org/rfc/rfc9525) | The name or address that was called is in the certificate, and not only in its subject. `*` stands for one whole part of a name | Good ones, and ones for others |
| [5280](https://www.rfc-editor.org/rfc/rfc5280) | An authority that counts vouches for it, and it is good today | In an emulated router: another authority with the same name, one that ended, one for another address, one of its own |

**Where we do something else**

| The RFC | What we do | Why |
|---|---|---|
| 9325, 7.5: SHOULD see whether a certificate was taken back | Do not | It takes another service that has to answer before the gateway can be managed. A provider gives short ones |
| 5280: a certificate counts from its first day | Without the time, that is forgiven after a minute | Otherwise a gateway that never hears the time is never managed |
| 9325, 4.2: ChaCha20 is also good | Not there | Both ends have AES |

## What a controller may do

TR-369 of the Broadband Forum, issue 1 amendment 4, 8.9.2 ([0035](decisions/0035-what-a-controller-may-do-is-in-its-roles.md)).

| Part | What | How it is tested |
|---|---|---|
| 8.9.2.1 | Roles with rights for each target, and the highest order first | Its examples |
| 8.9.2.3 | Several roles are put together | Its example |
| R-GET.1, R-GET.4, R-GIN.0, R-GIN.1, R-GSP.0 | What may not be read is as if it was not there | Step by step |
| R-ADD.6, R-SET.3, R-DEL.2 | It is not in the answer to a change either | By reading. No test has a role that may change what it may not read |
| 7.4.3 | A value that may not be set is left out of an Add, unless it is needed | Step by step |

**Where we do something else**

| The standard | What we do | Why |
|---|---|---|
| A search can be a target | It makes the role allow nothing | What it is about would change with each value |
| 8.9.2.4: roles by certificate, and by a challenge | Not there | Nobody has asked for them |
| 8.9.2.2: a role for secrets | Not there. A secret is told to nobody | A controller sets passwords and need not read them |

## The time

A client of NTP version 4 ([0031](decisions/0031-the-gateway-asks-for-the-time-with-a-client-of-its-own.md)).

| RFC | What | How it is tested |
|---|---|---|
| [5905](https://www.rfc-editor.org/rfc/rfc5905) | The packet, how far the clock is off, and which servers agree. The seconds that start again in 2036 | Step by step, against chrony, and fuzzed |

**What an answer has to be**, or it is dropped:

- 48 bytes, version 4, from the server that was asked, to the port that asked. That port is another one each time, and closed after 1.5 s at most.
- With the number of 64 bits in it that the question had. It is made by chance, in the place of our own time, so nobody can answer who did not see the question.
- From a server that knows the time itself, to within a second, and that is not further than 15 steps from a real clock.
- Not earlier than when the image was made, and not kept by the server for longer than the whole way took.
- In agreement with more than half of those who answered. At the start more than half of all have to answer, for about a quarter of a minute. After that one alone is
  believed, so name three.

**Where we do something else**

| The RFC | What we do | Why |
|---|---|---|
| 5905, 7.3: our own time is in the question | A number by chance | It helps nobody but who wants to guess the answer, and tells strangers what our clock says |
| 5905, 10 and 11: the last eight answers of each server are weighed | The last one | A home needs the time to a second, and it is mostly right to some hundredths |
| 5905, 11.3: the clock jumps whenever it is wrong by more than 0.128 s | Once, at the start | Whoever can lie later could otherwise move it as they like |
| 5905: versions before 4 | Dropped | Nobody has asked for them |
| 5905: symmetric, broadcast and server modes | Not there | The gateway only asks |
| 5905, 7.3: keys. [8915](https://www.rfc-editor.org/rfc/rfc8915): NTS | Not there | Who is on the way to the server can lie at the start |
| 5908: a group that is spoken to all at once | Left out | It answers whoever is first |
| [4075](https://www.rfc-editor.org/rfc/rfc4075): the older option 31 of DHCPv6 | Not asked for | 5908 took its place |

A server that asks to be left alone (`RATE`) is, for an hour. One that says no (`DENY`, `RSTR`) is not asked for a day.

## DHCP for IPv4, as a server

RFC 2131, 2132 and 6842, as far as a home needs them. It is tested against the client of BusyBox.
