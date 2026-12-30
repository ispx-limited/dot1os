# Keeping a gateway shut

For providers and makers. dot1os does not lock you out of your own gateways
([0010](decisions/0010-root-is-not-locked-behind-a-vendor.md)). It starts shut, and it is built on the view that some flaw will be found one day
([0012](decisions/0012-security-is-built-in-by-rule.md)). So each thing that opens a gateway is off, has a name, and is yours to turn on. This page lists all of them.

## What holds without you

- Nothing listens until the configuration asks for it.
- Each manager is a process with a user of its own, and sees only the paths that its file names. What reads from the network is never root.
- An upgrade that a controller brings has to be signed by a key that the gateway knows, and that cannot be turned off ([how](upgrades.md)).
- A controller without a role may do nothing ([0035](decisions/0035-what-a-controller-may-do-is-in-its-roles.md)).
- A change that cuts the gateway off from its controller is undone.
- Every password on a gateway is for that gateway alone, once your controller has given it one ([0037](decisions/0037-each-gateway-gets-a-password-of-its-own.md)).

## What you can open

| What | Its name | What it opens | To keep it shut |
|---|---|---|---|
| SSH | `DOT1OS_SSH=yes`, in an image with `authorized_keys` | A login as root, with a key. Today it answers on every port, also towards the internet ([#92](https://github.com/ispx-limited/dot1os/issues/92)) | Put no `authorized_keys` in an image for homes |
| A shell on the serial port | `DOT1OS_CONSOLE=yes` | Root for whoever opens the case | Leave it out of an image for homes |
| The link to the controller without TLS | An address of the broker that begins with `mqtt://`, or with nothing | Whoever is on the way reads and changes what is said, passwords included | Begin it with `mqtts://` |
| Public authorities | No `DOT1OS_USP_AUTHORITY` | Any of 14 public authorities can vouch for the name of your broker | Give a file with your own authority, and only that counts |
| A password in the image | A password in `isp.toml` | Every gateway with that image has it, and whoever takes one apart can read it | Use it for a first contact only, and have your controller give each gateway its own |
| A controller that may do everything | `DOT1OS_USP_CONTROLLER`, or a role with every right | The whole gateway | Give a partner a role that leaves out `Device.LocalAgent.Controller.`, `Device.LocalAgent.ControllerTrust.` and `Device.MQTT.`. With one of them it can give itself the rest |
| A controller that may add a key for images | A role that may write `Device.DeviceInfo.X_ISPX-CO_ImageKey.` | It can bring any system to the gateway ([0038](decisions/0038-whoever-makes-an-image-signs-it.md)) | Give that right to one controller, and to no partner |
| A manager of yours with more than it needs | `root`, `rights` or `commits` in [its file](managers.md#the-file) | What the file says, for as long as that program has no flaw | A user of its own, and only the rights and paths that it uses |
| An app sharing the gateway's network | `ShareParentNetwork` in `ExecEnv.{i}.X_ISPX-CO_Allowed` | Lets an app join the gateway's network namespace and see all packets; runs non-root with zero capabilities ([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)) | Leave it out of `X_ISPX-CO_Allowed` |
| An app mounting gateway files | `HostObject` in `ExecEnv.{i}.X_ISPX-CO_Allowed` | Lets an app bind-mount files or directories from the gateway ([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)) | Leave it out of `X_ISPX-CO_Allowed` |
| An app without container isolation | `Privileged` in `ExecEnv.{i}.X_ISPX-CO_Allowed` | Removes user namespace, capability drops, read-only root and seccomp for that app ([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)) | Leave it out of `X_ISPX-CO_Allowed` |
| An app reading or changing the data model | `RequiredRoles` or `OptionalRoles` referencing a `ControllerTrust.Role` | Lets an app read or modify permitted TR-181 paths over its own USP Broker socket; roles with `X_ISPX-CO_InspectsHome` mark the app for subscribers ([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)) | Assign no roles (empty permissions deny everything) and omit `X_ISPX-CO_InspectsHome` roles |
| An app serving its own TR-181 objects | `RegisterTrustPaths` on `ExecutionUnit.{i}.` | Lets an app register USP Service subtrees over `broker_controller_path`; registrations outside `RegisterTrustPaths` fail with `7006`, collisions with built-in managers or other apps fail with `7030`, schemas are scoped to the registered prefix, and objects are removed on stop or disconnect (up to 8 paths, 512 defs, 32 in-flight proxies per app) | Leave `RegisterTrustPaths` empty |
| App flash wear and persistent data | `ApplicationData.{i}.` on `ExecEnv.{i}.`, `X_ISPX-CO_FlashLifeYears`, `X_ISPX-CO_DailyFlashBudgetKiB` | Gives an app a capped memory-backed `tmpfs` mount saved atomically as one archive within the daily per-app flash write budget; both saves and app commits count against the budget, and exceeding it sets `X_ISPX-CO_FlashBudgetExceeded` and blocks further app commits until the next day ([0039](decisions/0039-an-app-is-a-row-and-its-container-is-ours.md)) | Give apps no `ApplicationData` rows or lower `X_ISPX-CO_DailyFlashBudgetKiB` |
| Private or home IPs in upstream DNS | `Device.DNS.RebindProtection.` (`Enable`, `IPExceptions`, `DomainExceptions`) | Lets upstream DNS responses return private or home addresses (DNS rebinding) | Keep `Enable` true and list only needed exceptions |
| Incoming IPv4 ports to a home device | `Device.NAT.PortMapping.{i}.` | Forwards WAN TCP/UDP port or range to a LAN IPv4 host (with hairpin NAT) | Leave the table empty or set `Enable` false |
| Incoming IPv6 ports to a home device | `Device.Firewall.Pinhole.{i}.` | Opens inbound IPv6 traffic to a home host by `DestMACAddress` or `DestIP` | Leave the table empty or set `Enable` false |

A provider's [profile](profile.md) is where most of these are set, so it is the file to read before an image goes to homes.

## Flash storage boundary

On routers without hardware secure storage (such as a TPM or fused per-unit keys), configuration
stored on raw flash is checksummed but not encrypted
([0041](decisions/0041-secrets-on-flash-are-per-unit.md)). Storing an encryption key on the same
flash would give no real protection against a physical dump. Protect against fleet-wide exposure by
rotating every gateway to unique per-unit passwords
([0037](decisions/0037-each-gateway-gets-a-password-of-its-own.md)).

## Reporting a flaw

See [SECURITY.md](https://github.com/ispx-limited/dot1os/blob/main/SECURITY.md) for private
vulnerability reporting and response targets.

## What is missing

There is no command yet that lists what an image has open.
