# 0010: The subscriber can have root

Status: Accepted
Date: 2026-12-28

## Context

Providers often try to keep subscribers out of the gateway in their own home: hidden
accounts, secret passwords, disabled ports. It does not work. Someone with the box on their
desk, some patience and an AI tool gets in. The effort is spent working against customers,
and it hides real faults behind the belief that nobody can look.

## Decision

A subscriber can get root on their gateway in a documented way, from inside the home. It
takes a deliberate step, so that malware on a laptop cannot take it for them.

No part of the design may depend on the subscriber being kept out. There are no hidden
accounts, no shared passwords and nothing whose safety rests on not being known.

## Consequences

- Every credential on a gateway is for that gateway alone. Taking one apart gives access to
  nothing else.
- The provider's network must treat every gateway as untrusted, and set its limits on its
  own side. It should already.
- The provider can see that a gateway has been changed, and can decide what it supports. A
  factory reset always gives back a known state.
- Strangers are still kept out. Remote access is off unless turned on, updates are signed,
  and no two gateways share a default password.
- Root does not lift the law on radio power and channels.
- How the step works, and whether an owner can sign their own firmware, needs its own
  record.

## Alternatives

- **Lock it down.** It fails against the people who care, and annoys the rest.
- **Allow it only where the provider agrees.** Then most would say no by default, and the
  design would start to lean on the lock again.
