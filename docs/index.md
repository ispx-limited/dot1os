---
hide:
  - toc
---

<section class="ispx-home" markdown>
<div class="ispx-home__copy" markdown>

<h1 class="ispx-sr-only">dot1os</h1>

<p class="ispx-kicker">The first AI-native operating system for broadband gateways, written in Rust from the kernel up.</p>

<div class="ispx-actions" markdown>
[AI-first guide](ai.md){ .ispx-btn .ispx-btn--primary }
[Roadmap to 1.0.0](plan.md){ .ispx-btn .ispx-btn--ghost }
</div>

<div class="ispx-signal__chips">
  <span class="ispx-chip">4.6 MB OS</span>
  <span class="ispx-chip">Under 10 s boot</span>
  <span class="ispx-chip">Native TR-181 and USP</span>
  <span class="ispx-chip">AI-native ops and dev</span>
</div>

</div>
</section>

## Built for reliable broadband gateways

<div class="ispx-card-grid" markdown>

<div class="ispx-card" markdown>
### Built for AIOps
External agents inspect typed TR-181 state over USP instead of scraping shell logs. Scoped controller roles, proposed preflight checks, and 8 MB containerlab digital twins keep every change safe. See [AI-first guide](ai.md).
</div>

<div class="ispx-card" markdown>
### Self-healing FTTx core
One file of 4.6 MB running in 12 MB of memory. Atomic TR-181 commits, 90-second self-undo when controller reachability breaks, and signed A/B upgrades with three-boot rollback. See [architecture](architecture.md) and [goals](goals.md).
</div>

<div class="ispx-card" markdown>
### Open broadband standards
Linux with OpenWrt hardware patches, native TR-181 over USP alongside prplOS and RDK-B controllers, and standard cpecontainers OCI apps. Starts with separate-ONT FTTx CPE, ready for integrated PON later. See [hardware plan](hardware.md).
</div>

</div>
