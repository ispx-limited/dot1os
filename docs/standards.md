# Standards

Which standards the way to the provider follows, and where we do something else on purpose
([0029](decisions/0029-the-way-to-the-provider-is-ours-and-follows-the-rfcs.md)). What is not on this page is not built. The data model is
TR-181, and [the reference](reference.md) has all of it.

## DHCP for IPv4, as a client

| RFC | What | How it is tested |
|---|---|---|
| [2131](https://www.rfc-editor.org/rfc/rfc2131) | Discover, request, renew with its own server, rebind with any, give back, and ask again for the same address after the cable was pulled. Waits that double up to 64 s, with chance in them | Step by step, and against ISC Kea |
| [2132](https://www.rfc-editor.org/rfc/rfc2132) | Mask, routers, DNS servers, the times to renew and rebind. A provider sets any other option to send in `SentOption` | Against ISC Kea, which refuses who does not send it |
| [3396](https://www.rfc-editor.org/rfc/rfc3396) | An option in several pieces is one, also when it goes on in the fields for the server and file names | Step by step |
| [3442](https://www.rfc-editor.org/rfc/rfc3442) | Classless routes, and then the router option counts for nothing | The examples of the RFC, and against ISC Kea |
| [4361](https://www.rfc-editor.org/rfc/rfc4361) | A name of its own for the gateway, which stays the same | Against ISC Kea |
| [6842](https://www.rfc-editor.org/rfc/rfc6842) | An answer to another name is dropped | Step by step |

**Where we do something else**

| The RFC | What we do | Why |
|---|---|---|
| 2131, 4.4.1: SHOULD wait 1 to 10 s before the first question | Ask at once | Somebody waits for the internet. The later tries are spread by chance, which keeps a street apart after a power cut |
| 2131, 4.4.1: SHOULD check with ARP that nobody has the address | Do not | Many provider networks answer ARP for every address on behalf of others, so each address would look taken. It would also add seconds to every start |
| 2131, 4.4.2: MAY keep the address over a restart | Ask from the start | It would wear the flash. A server gives a client that it knows the same address |
| 3203: a server can force a renewal | Not taken | It must be signed, and nobody has asked for it |

**What a provider cannot do.** A route for addresses of the home is left out, so that nobody can draw the home's own traffic away.

## DHCP for IPv4, as a server

RFC 2131, 2132 and 6842, as far as a home needs them. It is tested against the client of BusyBox.
