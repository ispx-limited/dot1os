# 0024: Whoever writes a manager describes it the same way

Status: Accepted
Date: 2026-12-28

## Context

A maker wants to add to a gateway: a feature of its own, fields of its own on a radio, or its own Wi-Fi in the place of
ours. A provider wants to run an app from somebody else, and to install it from far away. TR-181 has a table for such apps,
`Device.SoftwareModules.`, which began as TR-157.

Today the list of our managers, and of what each may own, is in our source. Nobody can add to it without changing dot1os.

There are gateways where the firmware has a kind of container for each company whose app may run there. What an app can do
follows from the kind it is put in. Some kinds can change the whole network and read every setting. A company that is not
on the list borrows the place of one that is. An app cannot say what it needs, and the provider cannot see what it gets.

## Decision

**Every manager, ours included, is described by a file: what it is, what it owns, what it reads and what it needs.** The
core reads the files when it starts. Ours have no way in that others do not have.

- **It names its paths.** The core lets it publish, read and be asked about those and nothing else. Two may not own the same.
- **A file with the name of one of ours takes its place.** That is how a maker brings its own Wi-Fi.
- **Fields of a maker go in the standard tables.** A manager can add fields that begin with `X_` and the maker's number to a
  table that another one owns. Rows stay the business of the owner of the table.
- **The owner is asked before a change is accepted.** Types and lengths are checked by the core. What only the owner can
  know, such as whether a radio has a channel, the owner answers. If it does not answer in time, the change is refused, and
  nothing else waits for it.
- **What is wrong with a file stops that manager, and never the gateway.**
- **The bus is a protocol and not a library.** Messages are JSON with a length before them, over a socket that is there when
  the program starts. Any language will do.

**An app that is installed later is held to the same.** It runs in a container and says what it needs, in the
`RequiredRoles` and `OptionalRoles` that TR-181 has for it. A role is a list of paths and rights with a name. The provider
sees them and agrees when it installs the app. There is one kind of container, and it can do nothing until a role says so.

| | Part of the image | Installed later |
|---|---|---|
| Who puts it there | The maker, when the image is made | The provider, from the controller |
| Runs | As a process with a user of its own | In a container |
| May own | Any path that is free, or the place of one of ours | Its own fields and objects |
| Rights over the network | What its file says | What a role allows, and never the firewall or the configuration as a whole |

## Consequences

- A maker keeps its managers beside its [description of the model](0022-a-model-is-a-description-that-its-maker-owns.md),
  and changes nothing in this repository.
- The messages on the bus are an interface that others depend on. They need a version, and old ones have to keep working.
- A manager that is slow to answer makes changes to its own paths slow, up to the limit, and those of nobody else.
- An app sees less than on some gateways, and its author has to ask for more. That is the point.
- Containers, roles and `Device.SoftwareModules.` are milestone 5. The files, the fields and the question to the owner come
  now, because `network` and `wifi` need them.

## Alternatives

- **Each manager keeps its own settings, and the bus only carries calls.** Easier to join. Then no change can go through
  several of them as one, or be undone as one ([0003](0003-the-configuration-is-declarative-and-changes-are-commits.md)).
- **A library that makers link with.** One language, and their faults in our process.
- **A kind of container for each app.** What the context describes.
