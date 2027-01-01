# Contributing

Two things are most useful now: experience, where a [decision](docs/decisions/README.md) will not
survive real gateways and why, and results from controllers we have not tried.

## What is being worked on

- **[The milestones](https://github.com/ispx-limited/dot1os/milestones) say what comes in each version.** `later` is wanted and not scheduled.
- **[The board](https://github.com/orgs/ispx-limited/projects/3) says what is next, and in what order**: Inbox is not agreed yet, Ready can be taken, and then In progress, Blocked
  and Done.
- **An issue is enough to begin with.** Somebody who has never seen the code, or an AI tool, reads it and knows where the work starts, what is
  settled, what has to be decided, and how to show that it is done. The forms ask for that. If you have to look something up to take an
  issue, write what you found on it.
- **Work starts from an issue**, and the pull request closes it. Say on the issue when you start, when you are blocked and on what, and when you
  stop.

## Before you write

- Something is wrong or missing in a decision: open a pull request against it, or an
  issue if you only have the problem.
- A choice that is hard to reverse needs a decision record before its code. Copy the shape
  of an existing one and add it to the index.
- Anything larger than a fix: open an issue first, with the form that fits.

## Check your change

Pull requests run `ci` (parallel `lint`, `test`, `arm`, and `advisories` jobs on code changes; docs-only pull requests fast-path through `check.py` and `docs`) and `pr-title` (Conventional Commits title check) automatically on GitHub Actions. `docs` (`mkdocs build --strict`) runs automatically when documentation files change. `main` requires `ci` and `pr-title` to pass before merge. Run `make image-test`, `make labs`, `make fuzz`, and `make coverage` locally by hand.

```
make lint test
```

If it says that a page is out of date, `make docs` writes the generated ones. The rest are yours to
update, in the same pull request as the code. A new feature changes the README as well, or a commit says why not, in a line that
starts with `Readme-unchanged:`.

If you changed something that reads from the network, run `make fuzz` too. Something new that does gets a file in
`fuzz/targets`. With a new or newer dependency, run `make advisories`. Both need Docker.

If you changed something between a provider and a home, `make labs` tries all five labs in parallel in containerlab ([how](docs/containers.md)).

If your change goes into an image, run `make image-test` too. It needs Docker, and `make image-parts` once. In a git worktree in
`.worktrees`, `make image-parts` tags shared content-hashed `dot1os-cache-kernel` and `dot1os-cache-tools` images in seconds when kernels and tools have not changed. Kernel source archives are cached under `~/.cache/dot1os-linux/archives`, tools are layered by architecture so chips of the same `ARCH` share Dropbear, BusyBox, OpenSSL, and hostapd, and `image/kernel/Dockerfile` and `Dockerfile` mount BuildKit `ccache` and Cargo caches. `make image-gone` removes only the worktree's own tags and leaves the shared cache images intact. A newly built cache image takes away the older ones of its chip or architecture, but for the two newest and any that a tree still uses, so a kernel that is changed many times does not fill the disk. Two worktrees can run `make image-test` at the same time: each router of a test takes a free port.

You need Rust from [rustup](https://rustup.rs/), which fetches the version this project uses, and the headers of OpenSSL (`libssl-dev` and `pkg-config` on
Debian and Ubuntu). The program for a router needs `make image-parts` once. The
tests of `make test` start the whole control plane and need no broker, no container and no root.

## Using AI

Most of this project will be written with AI tools, and contributions made with them are
welcome. The rules are the same as for any other code:

- A person opens the pull request, has read it, and answers for it.
- Evidence decides. A fix comes with a test that fails without it. A claim about speed,
  size or memory comes with the measurement.
- Say what was not tested.

[AGENTS.md](AGENTS.md) is the guide for the tools themselves.

## Pull requests

Titles follow Conventional Commits, `type(area): summary`, for example
`docs(decisions): choose the reference router`. Pull requests are squash merged, so the
title becomes the commit.

Leave out serial numbers, addresses, credentials, and the names of providers and their
customers.

By contributing you agree that your contribution is licensed under the
[Apache License 2.0](LICENSE).
