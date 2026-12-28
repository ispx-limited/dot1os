# 0010: Root is not locked behind a vendor

Status: Accepted
Date: 2026-12-28

## Context

On some gateways root needs a code that changes every so often and that only the vendor can
make, from a key it keeps offline. The provider that bought the gateway has to ask. So does
anyone trying to fix it.

This does not keep a determined person out. Someone with the box on their desk, some patience
and an AI tool gets in. The effort is spent working against the people who use the gateway.

## Decision

Root on a gateway is an ordinary login. There is no vendor code, no key held by this project
and no hidden account.

Root is not open out of the box. The login is off until the provider sets it up, and the
provider decides who gets it. That is its choice to make, and dot1os does not make it harder
or easier for a subscriber.

We do not spend effort on hiding things from the subscriber, and nothing may depend on them
being kept out.

## Consequences

- A provider can get into its own gateways without asking anyone.
- Every credential on a gateway is for that gateway alone, because we assume that someone
  will take one apart. What they find opens nothing else.
- The provider's network must treat every gateway as untrusted. It should already.
- Strangers are still kept out. Remote access is off unless turned on, updates are signed, and
  no two gateways share a default password.

## Alternatives

- **A code from the vendor.** It makes the provider depend on the vendor, and fails against
  the people it is aimed at.
- **Root for every subscriber from the start.** Most do not want it, and an open login is a
  risk to them.
