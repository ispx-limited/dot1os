# 0026: Everything is built with the SDK that others get

Status: Accepted
Date: 2026-12-28

## Context

Each of our managers had its own copy of the same work: to read the bus, to keep what was heard, to work out what is new and
what is gone, and to turn values into text. A field was named in several places. A new table was more of the same code. It is
slow to add to, it is where faults were found, and it makes the system larger with everything that is added.

A maker who wants to add a feature would have had to write all of that again.

## Decision

**An object of the data model is described once, and the rest follows.** The crate `sdk` has it, and our managers use nothing
that others do not get.

- **To add a value is one line.** Its name, what it can be, and what it is at first. The checks, the text on the bus, what a
  controller sees and the reference come from that line.
- **A manager says how things are.** The SDK works out what is new and what is gone, and gives numbers to rows.
- **What every table has is made for every table.** The number of rows is counted by the core.
- **It is in the program once.** An object is a small table of its fields, and one piece of code works on all of them. What
  would be copied for each object or manager goes behind that.
- **No manager speaks to the bus by hand.** `make lint` fails if one does.
- **The protocol stays for any language.** The SDK is the easy way for Rust, and not the only way.

## Consequences

- The program is smaller than before with the same in it, 1.35 MB and not 1.38. A new table of five fields, with the code that
  reads and says them, was measured to cost 1.9 KB.
- The SDK is an interface that others depend on. It changes with care once there is a 1.0.
- A manager that needs something that the SDK does not have adds it to the SDK, so that the next one has it.

## Alternatives

- **Describe objects in a file, and make code from it.** Another tool in the build, and a second language to learn. The
  description in Rust is checked by the compiler.
- **Keep the plumbing in each manager.** What we had.
