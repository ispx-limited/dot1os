# Guide for AI tools

broadbandos is an operating system for broadband gateways. It is at the design stage:
there is no code yet, so do not describe any feature as working.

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
- Run `make lint` before you finish.

## Words

- The **user** is the internet provider. The **subscriber** is their customer.
- The **controller** manages gateways, over USP or TR-069.
- The **control plane** is our program. The kernel is not part of it.

Write plainly, in short sentences. No em dashes, arrows or emoji.
