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

If a network change cuts off remote access, dot1os restores the last working settings on the router. We [tested this on a Linksys WHW03 V2](goals.md#measured).

<dl class="dot1os-trial">
  <dt>0 s</dt><dd>Our controller disabled the network it used to reach the router.</dd>
  <dt>3 s</dt><dd>The controller lost contact.</dd>
  <dt>92 s</dt><dd>We could manage the router again. Nobody touched it.</dd>
</dl>

[How rollback works](architecture.md#configuration-and-commits)

</section>

</div>

## Running a fleet

<div class="ispx-card-grid" markdown>

<div class="ispx-card" markdown>
### Why a device can't join Wi-Fi
When a subscriber's TV fails to connect, support can [see the reason](architecture.md#wi-fi). The gateway distinguishes a wrong password from a full access point.
</div>

<div class="ispx-card" markdown>
### One profile across router models
Keep the same [provider profile](profile.md) when you switch hardware. Your network and controller settings stay the same, even when the ports and radios change.
</div>

<div class="ispx-card" markdown>
### Update apps separately
Run your subscriber portal in a [container on the gateway](plan.md#020-home-ready-oci-apps-and-ai-first-operations). You can release a new version without waiting for the next firmware update.
</div>

</div>

**Early 0.x release.** Use dot1os in a lab. Per-gateway certificates and a 30-day trial across multiple homes are still on the [roadmap](plan.md).
