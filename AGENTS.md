# Guide for AI tools

dot1os is an operating system for broadband gateways. It is at an early stage: a control
plane that a USP controller can manage, and nothing that moves traffic. Do not describe a
feature as working unless a test shows it.

## Read first

1. [docs/goals.md](docs/goals.md): the targets, and the order of work.
2. [docs/architecture.md](docs/architecture.md): the parts and how they meet.
3. [docs/decisions/README.md](docs/decisions/README.md): what is settled and what is not.

## Rules

- Follow accepted decisions. If the task goes against one, stop and say so.
- Do not settle an open question on the way past. Propose a decision record.
- Do not start a later stage of work before the earlier one meets its targets.
- State only what you measured or can link to. Mark targets and guesses as what they are.
- Add no dependency without its cost in size and build time.
- Run `make lint test` before you finish. A fix comes with a test that fails without it.
- A manager never waits for another, and never blocks its loop on the network.

## Words

- The **user** is the internet provider. The **subscriber** is their customer.
- The **controller** manages gateways, over USP or TR-069.
- The **control plane** is our program. The kernel is not part of it.

Write plainly, in short sentences. No em dashes, arrows or emoji.
