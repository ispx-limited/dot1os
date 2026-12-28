# 0001: Decisions are recorded in the open

Status: Accepted
Date: 2026-12-28

## Context

broadbandos asks people to trust it with the box between a home and the internet. They
need to see why it is the way it is. So does anyone, or any AI tool, about to change it:
without the reason, a choice looks like an accident and gets undone.

## Decision

Every choice that is hard to reverse gets a record here before the code that depends on
it. A record is a page or less: context, decision, consequences, alternatives.

A record is opened as a pull request and is Proposed until its open questions are
settled, then Accepted. An accepted record is not rewritten. A new one replaces it and
the old one is marked `Superseded by NNNN`.

## Consequences

- A pull request that goes against an accepted record needs a new record first.
- Disagreement has a place to go: a pull request against the record.
- Small, reversible choices do not get one. They belong in the code.

## Alternatives

- **Issues and chat.** Easy to write, hard to find a year later.
- **One design document.** It shows what is true now and loses why.
