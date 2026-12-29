# 0036: A provider has one profile for every model

Status: Accepted
Date: 2026-12-29

## Context

A provider that ships dot1os wants its own defaults in every image: who manages the gateways, how they get online, and any other setting. There was a folder of settings for one
gateway or one lab, and what it said about rows was written in the numbers of one model.

## Decision

- **A profile is one file, `isp.toml`**, and is laid between the model and the settings of one gateway. Each takes the place of what the one below says about the same field.
- **It says rows and values, in the names of TR-181**, as many as a provider wants. There is no section for a controller or a broker, because they are rows like the rest.
- **Names stand for numbers.** What a model calls a row, or what is printed beside a socket, is the same on every model that has it. If one has not, no image is made.
- **A value can be in a variable or a file of whoever makes the image**, so that a password need not be in a repository. A password that is written in the profile is taken, with a warning.
- **A password in the image is known to everybody who has one.** Providers do this on purpose, such as with one login for new gateways. So it is allowed, and the page says so. In the
  gateway only root can read the file.
- **What is wrong with it is said when the image is made**, with the line in the file that says it.

The owner chose on 29 December 2026 that there is one profile, that it uses names, and where passwords come from.

## Consequences

- Models that want to work with every profile call their networks `internet` and `home`, and the socket for the provider `WAN`.
- An image is still for one gateway until the serial number is read from the router ([0020](0020-one-image-for-every-unit-and-each-proves-who-it-is.md)).

## Alternatives

- **A folder of settings for each model.** The same thing said several times.
- **Numbers.** They differ from model to model.
- **Scripts that run at the first start.** What they do is seen only when they have done it.
