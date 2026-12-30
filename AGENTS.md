# Guide for AI tools

dot1os is an operating system for broadband gateways. It is at an early stage. It runs a home router, is
managed over USP, and puts a home with several networks online by cable and over Wi-Fi. [The milestones](https://github.com/ispx-limited/dot1os/milestones) say what is missing. Do not
describe a feature as working unless a test shows it.

## Read first

1. [The board](https://github.com/orgs/ispx-limited/projects/3): what is next. Take the top issue that is Ready in the earliest open milestone, unless told
   otherwise. Read the issue and its comments, move it to In progress, and let the pull request close it. Write on it when you are
   blocked or stop, and what you found out that it did not say. [docs/plan.md](docs/plan.md) has what was done, and what may be written to a router.
2. [docs/goals.md](docs/goals.md): the targets.
3. [docs/architecture.md](docs/architecture.md): the parts and how they meet.
4. [docs/decisions/README.md](docs/decisions/README.md): what is settled and what is not.
5. [docs/onboarding.md](docs/onboarding.md): how to bring up a new chipset, vendor, or router (OpenWrt reference checks, `diag` image, `/bin/diag-capture`, and control-plane non-starvation checks).

## Rules

- Follow accepted decisions. If the task goes against one, stop and say so.
- **There is never one of anything** ([0023](docs/decisions/0023-every-part-of-a-network-is-a-row.md)). Ports, networks,
  VLANs, ranges, radios, providers and controllers are rows in tables. Look the thing up in TR-181 before you write code
  for it, and test it with two or more.
- Do not settle an open question on the way past. Propose a decision record.
- Do not start a later milestone before the one before it is done, unless told so.
- Never write to a real router, or restart one, unless a person has agreed to that step. The rules in
  the plan say what may be written.
- Speed is measured at a router's speed
  ([0016](docs/decisions/0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)).
  Say so when a number is from a developer's machine.
- State only what you measured or can link to. Mark targets and guesses as what they are.
- Put nothing in that nothing needs. Each outside part has its reason beside it in `Cargo.toml`, with
  its cost in the pull request ([0013](docs/decisions/0013-an-image-holds-only-what-its-router-needs.md)).
- Name no chipset vendor outside a `chipset-*` crate.
- **Do not lock the provider or the maker out** ([0010](docs/decisions/0010-root-is-not-locked-behind-a-vendor.md),
  [0012](docs/decisions/0012-security-is-built-in-by-rule.md)). What is risky is off, has a name, and is theirs to turn on. Never refuse
  it for good. An error says which name is missing. Add each such name to [the page that lists them](docs/hardening.md).
- Change the documents in the same pull request as the code, and run `make docs`
  ([0014](docs/decisions/0014-documents-change-with-the-code.md)). When a feature starts to work, read `README.md`,
  this page and everything in `docs/` but the decisions, from top to bottom, for what it made untrue. Changing the
  lines you remember is not enough. `make lint` fails when a `feat` leaves the README as it was, unless a commit says why in
  a line that starts with `Readme-unchanged:`.
- Merge a finished pull request before starting the next.
- Work in a git worktree of your own, `.worktrees/<name>`, made from `origin/main` after `git fetch origin`, one for each branch, and take it away after the merge.
  Others work in this repository at the same time. The images of a worktree and the ports of its tests are its own
  ([CONTRIBUTING.md](CONTRIBUTING.md)). When touching images, run `make image-parts` once in the worktree and `make image-gone` before removing it.
- **Kernel changes happen in `dot1os-linux`, merged to every chip branch** ([0044](docs/decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)).
  `ispx-limited/dot1os-linux` keeps a shared `linux-6.12` base branch plus one `chip/<chip>-6.12` branch per chip family.
  Put shared fixes on `linux-6.12` first, propagate them with `scripts/merge-linux-to-chips.sh` (`git merge linux-6.12`, never rebase or force-push on shared branches), push without `--force`, and update `KERNEL_COMMIT` in `image/chips/<chip>/chip.conf`.
  `make lint` runs `scripts/check-kernel.sh` to catch any chip branch or pin that fell behind `linux-6.12`; set `KERNEL_HOLD_REASON="..."` in a chip's `chip.conf` only while that chip waits on hardware proof.
  For fast single-chip kernel iteration, run `make image-parts CHIPS=<chip>`.
- Run `make lint test` before you finish, and `make image-test` when anything that goes in an image changed. While automated PR checks are paused, paste the exact local check results and anything not tested in the PR body. A fix
  comes with a test that fails without it.
- **Everything is made with the SDK** ([0026](docs/decisions/0026-everything-is-built-with-the-sdk.md)). Describe an object
  once with `object!`, and never write the same work twice. If the SDK lacks something, add it there, so that the next
  manager has it. Look at the size of the program after each feature: `make arm`.
- A manager never waits for another, and never blocks its loop on the network.

## Words

- The **user** is the internet provider. The **subscriber** is their customer.
- The **controller** manages gateways, over USP and nothing else.
- The **control plane** is our program. The kernel is not part of it.

Write plainly, in short sentences. No em dashes, arrows or emoji.

**The README is for anyone.** It says what dot1os is and does, for somebody who has never heard of it. No router
models, chips, test setups, dates or steps of the plan. Those go in [routers](docs/routers.md), [goals](docs/goals.md)
and [the plan](docs/plan.md), and the README links to them.

**Show what dot1os does.** Lead with what works, a number and a way to try it. Do not talk about what is wrong
with other projects. Name one to give credit, to link to its work, or beside a benchmark that anyone can run
again. Say what is missing once, where it matters, and never claim what is not built.
