# 0006: TR-181 is the data model

Status: Accepted
Date: 2026-12-28

## Context

Providers manage gateways through the Broadband Forum's TR-181 model, over USP and TR-069.
A gateway with a model of its own needs a translation, and translations drift. TR-181 is
also large, and not pleasant to read or type.

## Decision

TR-181 is the model inside, not a view added on top. Types and paths are generated from
the Broadband Forum's published files. The configuration a person writes is a shorter form
with one defined mapping to it.

The model is supported part by part. The gateway reports exactly the parts it has.

## Consequences

- USP and TR-069 need no translation layer.
- The short form and its mapping are ours to design, document and keep stable.
- What TR-181 lacks goes in vendor extensions, named as the standard requires.

## Alternatives

- **Our own model, translated at the edge.** Cleaner inside, and every feature needs a
  second description that must be kept the same.
- **YANG.** Good tools, but not how providers manage home gateways.
