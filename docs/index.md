---
hide:
  - toc
---

<section class="ispx-home" markdown>

<div class="ispx-intro" markdown>

<p class="ispx-eyebrow">Gateway OS documentation</p>

<h1 id="dot1os"><img src="assets/dot1os-dark.svg" alt="dot1os"></h1>

<p class="ispx-kicker">The first AI-native operating system for broadband gateways.</p>

<p class="dot1os-summary">dot1os gives your AI stack structured network events and live diagnostic results. Your AI agents can use that evidence to trace a fault, explain what happened and recommend a fix.</p>

<div class="ispx-actions" markdown="span">
[See an example](#troubleshooting)
[AI operations](ai.md)
</div>

</div>
</section>

<!-- measurements start -->
<div class="dot1os-metrics" markdown="span">
[**4.6 <span>MB</span>** OS image in the emulator](goals.md#measured)
[**16 <span>MB</span>** Emulated RAM use including Linux](goals.md#measured)
[**10 <span>MB</span>** A complete router in a container](containers.md)
</div>
<!-- measurements end -->

<div class="ispx-overview" markdown>

<section class="ispx-directory" markdown>

## Explore dot1os

<div class="ispx-guides" markdown="span">
[**A modern CPE operating system** What it takes to keep homes connected, diagnose faults and add new services.](architecture.md){ data-icon="activity" }
[**Build your own features** Start with the tools behind our Wi-Fi controls and diagnostics.](managers.md){ data-icon="code" }
[**Secure by design** Post-quantum firmware signing, quantum-safe controller encryption, and read-only verified OS images.](hardening.md){ data-icon="hardening" }
[**Roadmap to 1.0** Follow the milestones from lab testing to home trials.](plan.md){ data-icon="route" }
</div>

</section>

<section class="ispx-example" id="troubleshooting" markdown>

## From symptom to root cause

**“My internet keeps dropping.”**

Is it Wi-Fi interference, a failing broadband connection or a DNS issue?

dot1os gives AI-powered support tools the live diagnostics and buffered event history they need to replay what happened, narrow down the cause and recommend a fix.

Support teams can spend less time gathering information and more time resolving faults.

[Explore AI-native troubleshooting](ai.md#2-troubleshooting-over-usp)

</section>

</div>

## Running a fleet

<div class="ispx-card-grid" markdown>

<div class="ispx-card" markdown>
### Replay faults before subscribers call
Catch dropouts the moment they happen, even after the fact. Like NETCONF event replay, dot1os buffers typed WAN, DNS, Wi-Fi, and rollback events in memory so your NOC and AI tools can [replay what happened](ai.md#2-troubleshooting-over-usp) over USP, spot failing lines proactively, and start every support call with the root cause already in hand.
</div>

<div class="ispx-card" markdown>
### Wi-Fi support that knows why
A TV won't connect. Was the password wrong or was the network full? dot1os gives AI support tools the [reason the device couldn't join](architecture.md#wi-fi).
</div>

<div class="ispx-card" markdown>
### One profile across router models
Keep the same [provider profile](profile.md) when you switch hardware. Your network and controller settings stay the same, even when the ports and radios change.
</div>

<div class="ispx-card" markdown>
### Turn gateways into app platforms
Run a subscriber portal in its own [isolated container](architecture.md#apps). Update the portal and keep its data without replacing the gateway firmware.
</div>

</div>

**Early 0.x release.** Use dot1os in a lab. Per-gateway certificates and a 30-day trial across multiple homes are still on the [roadmap](plan.md).
