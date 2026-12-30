# Commercial support

dot1os (Apache-2.0) and `dot1os-linux` (GPL-2.0) are open source and work with
any Broadband Forum USP controller. ISPs and hardware makers can build, flash,
and operate dot1os without a commercial agreement.

For Tier-2 and Tier-3 ISPs and ODMs that do not want to maintain a firmware
pipeline in house, ispx offers standalone commercial services around dot1os:

- **Managed LTS builds and security SLAs.** Signed, hardware-soaked release
  images tailored to each ISP's profile and supported router models, predictable
  CVE turnaround, long-term support branches, and EU Cyber Resilience Act (CRA)
  and UK PSTI compliance artifacts including SBOMs generated from
  `image.contents`.
- **Hardware enablement and certification.** Board bring-up (`router.toml` and
  `board.dts`), automated soak testing, and certification reports. ODMs can
  certify boards to ship pre-flashed SKUs to regional ISPs without maintaining
  bespoke firmware forks. ISPs can commission bring-up for hardware they already
  source.
- **Certified and custom OCI apps.** Security-reviewed add-on apps (such as
  parental controls, threat isolation, local QoE telemetry, or home VPN) and
  custom ISP apps (such as branded local subscriber portals or onboarding tools)
  that run in sandboxed containers over the USP Broker without changing core
  firmware.
- **Priority interop and bug-fix retainers.** Fast reproduction of real BNG,
  PPPoE, IPv6, or Wi-Fi faults in containerlab, clean fixes, and signed builds
  on defined response targets. General fixes go back into open-source dot1os.
- **Brownfield fleet migration.** Tested one-shot remote migration images for
  supported deployed hardware with migration-capable bootloaders, moving
  existing devices to signed dot1os with A/B rollback.

Basic gateway capabilities are never held back as paid add-ons. Commercial
support is optional and controller-agnostic.

Contact [hello@ispx.co](mailto:hello@ispx.co) or visit
[ispx.co](https://ispx.co) to discuss LTS builds, hardware certification, or app
development.
