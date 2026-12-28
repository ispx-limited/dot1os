# Guide for AI tools

dot1os is an operating system for broadband gateways. It is at an early stage: a control
plane that a USP controller can manage, and nothing that moves traffic. Do not describe a
feature as working unless a test shows it.

## Read first

1. [docs/plan.md](docs/plan.md): where we are and the next step. Work on that step unless told
   otherwise, and update the page in the pull request that finishes it.
2. [docs/goals.md](docs/goals.md): the targets.
3. [docs/architecture.md](docs/architecture.md): the parts and how they meet.
4. [docs/decisions/README.md](docs/decisions/README.md): what is settled and what is not.

## Rules

- Follow accepted decisions. If the task goes against one, stop and say so.
- Do not settle an open question on the way past. Propose a decision record.
- Do not start a later milestone before the one before it is done.
- Never write to a real router, or restart one, unless a person has agreed to that step. The rules in
  the plan say what may be written.
- Speed is measured at a router's speed ([0016](docs/decisions/0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)).
  Say so when a number is from a developer's machine.
- State only what you measured or can link to. Mark targets and guesses as what they are.
- Put nothing in that nothing needs. Each outside part has its reason beside it in `Cargo.toml`, with
  its cost in the pull request ([0013](docs/decisions/0013-an-image-holds-only-what-its-router-needs.md)).
- Name no chipset vendor outside a `chipset-*` crate.
- Change the documents in the same pull request as the code, run `make docs`, and read the pages you
  touched ([0014](docs/decisions/0014-documents-change-with-the-code.md)).
- Merge a finished pull request before starting the next.
- Run `make lint test` before you finish. A fix comes with a test that fails without it.
- A manager never waits for another, and never blocks its loop on the network.

## Words

- The **user** is the internet provider. The **subscriber** is their customer.
- The **controller** manages gateways, over USP and nothing else.
- The **control plane** is our program. The kernel is not part of it.

Write plainly, in short sentences. No em dashes, arrows or emoji.

**Show what dot1os does.** Lead with what works, a number and a way to try it. Do not talk about what is wrong
with other projects. Name one to give credit, to link to its work, or beside a benchmark that anyone can run
again. Say what is missing once, where it matters, and never claim what is not built.
