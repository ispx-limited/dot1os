# 0011: Traffic is inspected only for a service the subscriber can see

Status: Proposed
Date: 2026-12-28

## Context

A gateway sees every device in a home and everything those devices talk to. Some services
need that. Parental controls and malware blocking act on DNS lookups. Spotting an infected
camera means looking at its connections. The same access can also record how a family lives.

So "the gateway never looks" is the wrong rule. It would rule out services that subscribers
want.

## Decision

dot1os itself inspects nothing beyond what it needs to route, filter and answer. A service
that looks at DNS, connections or traffic may do so under these rules:

- **It says so.** It declares what it looks at and why. The subscriber can see that, and
  whether it is on.
- **It works on the gateway.** Lookups and connections are used there and dropped. What
  leaves is the result, such as "this camera looks infected", and not the list it came from.
- **If more must leave the home**, such as a lookup sent to a filtering service, that is
  declared too, with where it goes.
- **The subscriber can turn off what is there for them.** A provider may keep on what
  protects its network, and that stays visible.

The bus enforces it. DNS and connection data are granted to a named service, and are not open
to every manager and app.

## Consequences

- Parental controls, malware blocking and infected device alerts are all possible, from us or
  from an app.
- What a subscriber chose to log for themselves, such as a parent's report, stays on the
  gateway and is theirs.
- Providers do not get browsing history through dot1os. One that needs records by law keeps
  them in its own network.
- Household data that the standards define, such as device names, is off until the provider
  asks for it, and shown to the subscriber when on.
- The code is open and a provider can change it. We cannot stop that, and we will not ship it.

## Alternatives

- **Never inspect.** Simple to promise, and it rules out useful services.
- **Leave it to each provider.** Then the default is whatever is easiest, and nobody at home
  can tell what is on.
