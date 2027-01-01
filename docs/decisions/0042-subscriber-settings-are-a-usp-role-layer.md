# 0042: Subscriber settings are a USP role layer

Status: Accepted
Date: 2026-12-29

## Context

Decision [0007](0007-provider-and-subscriber-settings-are-separate-layers.md) settled that provider
and subscriber settings live in separate layers, but left open how a change selects its layer, who
speaks for the subscriber, how rows behave across layers, and how existing saved flash configs
migrate.

USP has no native layer concept, and decision [0018](0018-usp-is-the-only-way-to-manage-a-gateway.md)
rules out adding a separate management protocol alongside USP.

## Decision

- **Layer selection follows controller role.** Each role carries `X_ISPX-CO_Layer` (`Auto`,
  `Provider`, or `Subscriber`). `Auto` resolves to `Subscriber` for `app::` controllers and
  `Provider` for external controllers. When a controller holds mixed enabled roles, `Subscriber`
  wins. A controller acting under a provider role writes to the provider layer; a controller acting
  under a subscriber role writes to the subscriber layer.
  `ControllerTrust.Role` ([0035](0035-what-a-controller-may-do-is-in-its-roles.md)) enforces which
  objects and parameters each role may read or change.
- **Local subscriber UI runs as an app, not inside `core`.** Any local web interface for the
  subscriber runs as an OCI app speaking USP over the Broker socket
  ([0039](0039-an-app-is-a-row-and-its-container-is-ours.md)), keeping USP as the single management
  interface.
- **Row ownership and reset rules:**
  - A subscriber may add their own rows (such as port mappings or a guest Wi-Fi name) in tables
    their role allows.
  - A subscriber may edit role-allowed fields on provider-created rows (such as Wi-Fi name and
    password). These overrides persist across reboots, image upgrades, and UI app
    uninstall/reinstall. Image upgrades update the underlying default for future resets without
    overwriting live subscriber edits, while an explicit provider `Set` takes effect immediately.
  - A subscriber may not delete a provider-created row. Where their role allows, they may turn it
    off with `Enable = false`.
  - `Device.X_ISPX-CO_ResetSubscriberSettings()` clears subscriber overrides and subscriber-added
    rows while keeping provider provisioning intact; `Device.FactoryReset()` wipes saved config
    back to `first.json` defaults and reboots.
- **Migration:** existing saved configurations migrate intact into the provider layer on first boot
  after upgrade.

## Consequences

- No second HTTP management stack or auth system is added to the core control plane.
- The subscriber page that displays marked apps ([0039](0039-an-app-is-a-row-and-its-container-is-ours.md),
  [0011](0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md)) uses the same
  Broker socket and role mechanism as any other app.
- Provider WAN, controller, and trust rows remain protected from accidental subscriber deletion.
- Existing deployed routers upgrade seamlessly without losing configuration.

## Alternatives

- **Built-in local HTTP API in the control plane.** Duplicates authentication, validation, and
  access control outside USP and adds attack surface and binary size to the core image.
- **Custom vendor layer parameter on every Set request.** Breaks compatibility with standard USP
  controllers that only send standard TR-181 requests.
