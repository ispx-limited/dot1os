# 0018: USP is the only way to manage a gateway

Status: Accepted
Date: 2026-12-28

## Context

Many providers manage gateways with TR-069 today, and earlier records here name it beside USP. dot1os is for the
gateways that providers will choose next. The Broadband Forum made USP to follow TR-069, with the same data
model.

TR-069 is XML over HTTP. The gateway calls in now and then, and the controller wakes it by connecting to a port
that is open to the network. USP keeps one connection open from the gateway to its controller, so the
gateway listens for nothing. Changes and events go both ways at once.

## Decision

dot1os is managed over USP and nothing else. There will be no TR-069 client.

Where an earlier record names TR-069, it is read without it. The rest of those records stands.

## Consequences

- One protocol to build, test and secure. No XML, and no port open towards the provider.
- A provider whose controller has no USP cannot manage dot1os. It needs one that does first. This will cost us
  some providers, and we accept that.
- The data model stays TR-181 ([0006](0006-tr-181-is-the-data-model.md)), so what a provider knows from TR-069
  carries over.

## Alternatives

- **Both.** The model and the commits could be shared, so it is possible. It is still a second protocol to keep
  safe for ten years, for the sake of systems that are being replaced.
- **A translator beside the controller.** Somebody can build one, and it needs nothing from the gateway.
