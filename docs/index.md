---
hide:
  - toc
---

<section class="ispx-home" markdown>

<div class="ispx-intro" markdown>

<p class="ispx-eyebrow">Gateway OS documentation</p>

<h1 id="dot1os"><img src="assets/dot1os-dark.svg" alt="dot1os"></h1>

<p class="ispx-kicker">The first AI-native operating system for broadband gateways.</p>

<p class="dot1os-summary">AI agents can diagnose Wi-Fi problems over USP without running a language model on the router. The gateway enforces what each agent can read or change.</p>

<div class="ispx-actions" markdown="span">
[See how it recovers](#recovery)
[AI operations](ai.md)
</div>

</div>
</section>

<div class="dot1os-metrics" markdown="span">
[**4.6 <span>MB</span>** OS image with Linux and Wi-Fi](goals.md#measured)
[**12 <span>MB</span>** Memory including the kernel](goals.md#measured)
[**8 <span>MB</span>** A complete router in a container](containers.md)
</div>

<div class="ispx-overview" markdown>

<section class="ispx-directory" markdown>

## Explore dot1os

<div class="ispx-guides" markdown="span">
[**Gateway architecture** How Linux, the Rust control plane and USP fit together.](architecture.md){ data-icon="activity" }
[**Developer SDK** Define a TR-181 object in Rust and get validation, storage and reference docs.](managers.md#in-rust){ data-icon="code" }
[**Tested routers** Compare Ethernet, VLAN and Wi-Fi support by model.](routers.md){ data-icon="tower" }
[**Roadmap to 1.0** Follow the milestones from lab testing to home trials.](plan.md){ data-icon="route" }
</div>

</section>

<section class="ispx-example" id="recovery" markdown>

## Recovery without a site visit

A new firewall rule can cut off the very connection your team needs to undo it.

After applying a change, dot1os checks that it can still reach your controller. If the controller stops responding, the gateway restores its last working settings and reports what it undid.

Your team can correct the rule remotely, without asking the subscriber to reset the router.

[How rollback works](architecture.md#configuration-and-commits)

</section>

</div>

## Running a fleet

<div class="ispx-card-grid" markdown>

<div class="ispx-card dot1os-wifi" markdown>
### Wi-Fi support that knows why
A TV won't connect. Was the password wrong or was the network full? dot1os gives AI support tools the [reason the device couldn't join](architecture.md#wi-fi).
</div>

<div class="ispx-card dot1os-fleet" markdown>
### One profile across router models
Keep the same [provider profile](profile.md) when you switch hardware. Your network and controller settings stay the same, even when the ports and radios change.
</div>

<div class="ispx-card dot1os-apps" markdown>
### Turn gateways into app platforms
Run a subscriber portal in its own [isolated container](plan.md#020-home-ready-oci-apps-and-ai-first-operations). Update the app without replacing the firmware on every router.
</div>

</div>

**Early 0.x release.** Use dot1os in a lab. Per-gateway certificates and a 30-day trial across multiple homes are still on the [roadmap](plan.md).
