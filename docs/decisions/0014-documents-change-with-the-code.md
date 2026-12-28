# 0014: Documents change with the code

Status: Accepted
Date: 2026-12-28

## Context

Documents go out of date because nothing fails when they do. The code changes, the tests pass, and the
page that describes it is wrong from then on. An AI tool that reads the page believes it, and builds on
the mistake.

## Decision

- **What can be generated is.** The settings and the data model in [the reference](../reference.md), the
  list of crates and the index of decisions are made from the code. `make docs` writes them, and
  `make lint test` fails when they differ.
- **A change to the code changes the documents too.** `make lint` fails when a branch touches the code and
  no document. If there is truly nothing to say, a commit says why, in a line that starts with
  `Docs-unchanged:`.
- **A feature changes the README too.** It is the page that most people read, and the first to be forgotten. `make lint` fails when a
  branch has a `feat` commit and the README is as it was. If the feature says nothing to a newcomer, a commit says why, in a line that
  starts with `Readme-unchanged:`.
- **One place for each fact.** Other pages link to it.
- **A number has a date and says how it was measured.** The README repeats a few from the goals page, and `make lint`
  fails when they differ.
- **The plan is always true.** The pull request that finishes a step says so there.
- **Finished work is merged.** A pull request does not wait for the next one. One that will not be merged
  is closed, with the reason.

## Consequences

- Every pull request takes a little longer.
- The check sees that a document changed, not that it is right. When a feature starts to work, whoever built it reads
  the README and every page but the decisions, for what it made untrue.

## Alternatives

- **Ask people to remember.** Everyone means to.
- **A documentation sprint before each release.** The pages are wrong in between, which is when they are
  used most.
