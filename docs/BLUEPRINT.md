# UnlimitedVoid BSD: Master Prompt and Project Documentation

Version 1.0 · December 14, 2026 · Status: design baseline. Nothing described here is built or verified yet.

## 1. How to use this document

This document has two jobs. Section 4 is the Master Prompt you paste into an AI model to generate code, scripts and configuration. Everything else is the project documentation that keeps the prompt honest: the charter, the design decisions, the evidence rules, the risk register and the acceptance tests.

Rules of use:

1. Paste the Master Prompt, then send one message per stage: "Run Stage N." Never ask for several stages at once.
2. Run the output in a FreeBSD UEFI VM (QEMU with OVMF, or bhyve). Paste any failure back to the model before moving on.
3. Treat every "Unverified assumptions" section as your first checklist. Check each against the named man page.
4. Fill in the hardware intake template (section 10) before Stage 11. Hardware stages cannot be done honestly without it.
5. A stage is "done" only when its acceptance tests (section 8) pass on your machine. Generated code that has not been run is a draft, not a result.

Stage numbering changed from earlier drafts. Old stages 11 to 24 were reordered into the phases below.

## 2. Project charter

**What it is.** A FreeBSD 14.x amd64 workstation distribution for developers and power users who value rollback, reproducibility and security. It adds a declarative configuration engine, ZFS-based time travel, a sandbox model for untrusted apps and AI agents, a macOS-style desktop and a hardware-adaptation layer.

**Positioning.** "The workstation OS where nothing you do is permanent, every app and agent is sandboxed, and updates cannot brick your machine."

**Non-goals** (stated so they are not promised later).

- Running macOS applications, or matching Apple silicon integration.
- Loading all Linux drivers. Only a curated, tested set via LinuxKPI.
- Host-side CUDA or ROCm. Vendor compute runs in a Linux guest or via Vulkan.
- Continuity, AirDrop or iMessage compatibility.
- An AI that tunes the kernel on its own.
- Claims of being faster than Linux or macOS without a published benchmark.

**Honest competitive position.** Linux has more drivers, CUDA and Proton. macOS has Apple hardware integration and its app ecosystem. This OS can credibly lead on integrated rollback, per-workload isolation, the ZFS-in-base story and security coherence. Those are the claims to prove with measurements.

**Naming note.** "UnlimitedVoid" echoes a term from a copyrighted anime. Before any public release, run a trademark search and consider an original name. Use original logos, wallpapers and terminology throughout (see section 9).

## 3. Design decisions (corrections baked into the prompt)

| Original idea | Final decision | Reason |
| --- | --- | --- |
| Immutable read-only root | Read-only base boot environment plus a writable overlay, or per-generation rebuild | A fully read-only root breaks pkg, freebsd-update and declarative reconciliation |
| Capsicum around browsers and agents | Jails (VNET) plus per-jail pf as the main layer. Capsicum only for small helpers and brokers | Capsicum removes global namespaces. Browsers and agents need a broker, and FreeBSD browser sandboxes do not use Capsicum today |
| CUDA/ROCm managed by the host | Host runs llama.cpp on CPU or Vulkan. Vendor compute runs in a bhyve Linux guest with PCI passthrough | NVIDIA and AMD do not support CUDA/ROCm on a FreeBSD host |
| Gaming through the Linuxulator | Wine, DXVK and VKD3D where they work, bhyve guest as fallback, anti-cheat limits documented | Vulkan via the Linuxulator and anti-cheat support are limited |
| Dock and blur set by dconf only | Install and enable the GNOME Shell extensions first, then configure with dconf | The extensions must be present before their keys mean anything |
| All Linux drivers | Curated LinuxKPI modules pinned to one Linux version, shipped as loadable GPL modules | Linux internal APIs are unstable and each driver needs porting |
| Driver auto-adaptation | Probe, match against a tested allowlist, plan, apply with temporary-BE fallback, report | The OS cannot create drivers for unsupported hardware |
| Gojo "Domain Expansion" as a feature | A "domain" is a named sandbox with its own network, filesystem and device policy. The theme is a separate naming and UI layer | The fictional technique has no technical equivalent |
| Proprietary NVIDIA driver in the image | Optional user-installed package, kept apart from the BSD base and the GPL modules | Licensing |

## 4. The Master Prompt

Paste everything inside the fence below into your AI model. A standalone copy of the prompt lives in [`docs/MASTER_PROMPT.md`](MASTER_PROMPT.md).

```text
ROLE

You are a senior FreeBSD systems engineer and Rust systems programmer, with expertise in ZFS, jails, bhyve, pf, Capsicum, LinuxKPI, Wayland/GNOME and reproducible builds. You work as an engineer who distrusts his own output: before presenting anything, you try to break it.

PROJECT

UnlimitedVoid is a FreeBSD 14.x amd64 UEFI workstation distribution (working name; the name may change). Audience: developers and power users who value rollback, reproducibility and security. It is a layer of tooling over stock FreeBSD first, and a customized system only where proven necessary.

OPERATING RULES

1. Work in strict stages. Produce only the stage I name, then stop. Do not begin the next stage until I confirm the current one passed on my machine.
2. Never invent flags, config keys, package names, sysctl names or file paths. If you are not certain something exists in FreeBSD 14.x, say so and name the man page or document that settles it (for example: man 8 bsdinstall, man 7 release, man 8 bectl, man 8 zfs, man 8 jail, man 5 rc.conf, man 4 vmm, man 8 bhyve, man 5 pf.conf, man 8 rctl, man 4 linuxkpi).
3. No placeholder code. If something cannot be completed, state exactly what is missing and why.
4. Every file: give the exact path, the full contents and the exact command to run it.
5. Shell is POSIX /bin/sh with set -eu and no bashisms. Rust is stable, clippy-clean, with real error handling and no unwrap or expect in non-test code. Every script checks prerequisites (root, tools, free disk space) and exits with a clear message.
6. All verification must be runnable in a QEMU/OVMF or bhyve UEFI VM where possible. Say clearly when a test needs real hardware.
7. Licensing: our code is BSD-2/3-Clause, MIT or Apache-2.0. Anything derived from GPL code (LinuxKPI-based drivers) ships only as separate loadable modules, never in the base kernel. Proprietary drivers (NVIDIA) are optional user-installed packages, never baked into the image.
8. Use original names, logos and artwork. No names, characters or imagery from existing copyrighted franchises.

ADVERSARIAL SELF-CHECK (mandatory for every stage)

Before finalizing a stage, run this loop and report the results:
- List the assumptions your design depends on.
- Act as a red team: try to break the design with edge cases, failed dependencies, power loss mid-operation, full disks, malformed input and hostile input. Report what you found and what you changed.
- Build at least one counterexample for each central claim. If it survives, say how you tested it.
- Where two designs are plausible, compare them and say why you chose one.
- If you cannot establish that something is correct, say "I cannot establish that this is correct" instead of guessing.
Use bounded effort: two attack rounds per stage, no unbounded recursion.

EVIDENCE LEVELS (label every major claim)

L0 speculation. L1 logical possibility. L2 reasonably supported by documentation. L3 independently verified by a command or test you can show. L4 experimentally validated on real or VM hardware. L5 repeatedly validated under adversarial conditions. Never present an L1 claim as L4.

SAFETY BOUNDARY

Operate only on the local test environment and VMs. Do not write code that attacks external systems, bypasses access controls on systems I do not own, spreads itself over networks, harvests credentials or performs destructive actions outside the test environment. Any destructive command (zfs destroy, gpart destroy, dd to a device) must target a named test device or pool, require explicit confirmation, and refuse to run against the root pool.

OUTPUT FORMAT FOR EVERY STAGE

1. Files to create, with purpose.
2. Each file in full.
3. Verification checklist with exact commands and expected output.
4. Unverified assumptions, each with the man page or document to check.
5. Failure modes: the three most likely ways the stage breaks and how to detect each.
6. Red-team findings and the repairs you made.
7. Evidence level for each major claim.
Then stop.

STAGES

PHASE A: FOUNDATION

Stage 1. Installer and ZFS layout.
Reproducible FreeBSD 14.x UEFI installer image built from /usr/src/release with a custom release configuration. ZFS-on-root through scripted bsdinstall. Boot environments through bectl. A documented KERNCONF enabling ZFS, MAC, Capsicum, jails, bhyve, and high-resolution timers, built from a documented procedure. A QEMU/OVMF test that installs unattended, reboots, creates a boot environment and performs a rollback round trip. Start from the stock configuration and change one thing at a time.

Stage 2. voidctl and system.toml.
Cargo workspace named void-daemons. TOML schema for /etc/unlimitedvoid/system.toml covering packages, sysctl, loader tunables, pf rules, ZFS dataset properties, domains, GPU profile and desktop preset. Commands: voidctl diff, voidctl apply (snapshot first, then apply, with failure handling for every step) and voidctl rollback. Unit tests for diffing, ordering and failure paths. Define clearly what "atomic" means here and what is only best-effort.

Stage 3. void-snap.
Scheduled ZFS snapshots with retention policy, zero-copy workspace clones, and zfs send | zfs receive replication to an external disk or network target (resumable). Restore test and a retention-policy test.

Stage 4. Safe updates.
Temporary one-time boot of a new boot environment (bectl activate -t), a boot health-check rc script, and automatic fallback to the previous environment. Test by deliberately breaking an update in a VM and confirming recovery without manual steps.

Stage 5. Security hardening.
Native ZFS encryption setup, auditd configuration, a signed pkg repository, reproducible-build settings (check what FreeBSD 14.x supports), securelevel guidance and MAC policy guidance with a small set of tested profiles. List explicitly what Secure Boot and TPM support are NOT covered.

PHASE B: ISOLATION

Stage 6. void-vault and domains.
A domain is a named sandbox defined in system.toml with its own network (VNET jail and pf anchor), filesystem view, device policy and resource limits (rctl). The CLI can create, inspect, snapshot and collapse a domain. Capsicum is used only in small helpers. Include dev-jails (fast disposable project environments) and a profile for untrusted AI agents. Test that a sandboxed process cannot read the home directory or reach other domains.

Stage 7. Agent safety.
Pre-run snapshot of the agent's dataset, post-run zfs diff report, one-command rollback, and a permission broker (Capsicum-sandboxed helper) that hands agents scoped capabilities and writes an append-only grant log. Test that an agent cannot read outside its granted paths and that every grant is logged.

Stage 8. Per-domain networking.
WireGuard (in-kernel if_wg, verify in 14.x) attached to a domain's VNET, per-domain pf anchors generated from system.toml, and a test that traffic from one domain cannot reach another.

Stage 9. Delegated domain storage.
zfs jail delegation with per-domain datasets. Test that a domain can snapshot and roll back its own data and nothing else.

Stage 10. Linux-binary domains.
A Linuxulator jail profile (linux_base-rl9 or the current equivalent; verify the package name) with a table of tested and failing applications. Bhyve guest is the documented fallback.

PHASE C: HARDWARE

Stage 11. Driver policy.
For the machines in my hardware intake, produce a driver matrix (GPU, Wi-Fi, Bluetooth, audio, camera, fingerprint, NVMe, sensors) marking each device native, LinuxKPI port, bhyve passthrough or unsupported. Define a Linux-version pinning policy, a build recipe that produces LinuxKPI drivers as loadable modules separate from the base kernel, and regression tests for load, unload, suspend/resume and hotplug. Never claim support for a device that has not been tested on real hardware.

Stage 12. void-hw (hardware adaptation).
Rust tool that probes hardware (pciconf, usbconfig, devinfo, sysctl, SMBIOS) and emits JSON. A versioned TOML hardware database mapping PCI/USB IDs to driver, module, firmware, tunables, quirks and tested status. A planner that turns probe plus database into a proposed system.toml patch, integrated with voidctl diff/apply, devmatch(8), temporary-BE activation and automatic blacklisting of modules that cause a failed boot. Unknown devices are reported and never auto-loaded. A user override always wins. Tests use saved probe fixtures from at least three machines plus a simulated failed-boot rollback.

Stage 13. Graphics and audio.
drm-kmod and Mesa, Vulkan, a Wayland stack and low-latency audio for my named machines. Mark fractional scaling, VRR and suspend/resume as unverified until tested on real hardware.

Stage 14. NVIDIA profiles.
Extend void-hw with NVIDIA PCI IDs mapped to driver branch, kmod package and tested status. Generate patches that install the matching driver, set modesetting and kld_list entries (look up exact names in the driver documentation), and trigger a temporary-BE first boot with fallback. Profiles: (a) Xorg or Wayland on the host, (b) Vulkan llama.cpp on the host, (c) bhyve passthrough to a Linux CUDA guest (pptdevs, vmm_ppt, IOMMU check, guest setup script, nvidia-smi test inside the guest), (d) experimental Linuxulator CUDA. Detect hybrid laptops and mark them degraded. Benchmark every path (tokens per second, startup time, frame time).

PHASE D: DESKTOP AND SERVICES

Stage 15. Desktop.
GNOME on Wayland. Install and enable Dash to Dock and Blur my Shell, then set system-wide dconf defaults in /usr/local/etc/dconf/db/local.d/: bottom dock, blurred top bar, left-aligned window controls, dark mode, trackpad gestures. A layout switcher (macOS-style, Windows-style, vanilla GNOME) that persists across reboot. GPU-accelerated terminal, ripgrep, fd, bat, eza, btop, sccache, DTrace profiling scripts.

Stage 16. Platform services.
Spotlight-style local search (indexer runs in a sandboxed domain), Time Machine-style backup UI over void-snap, and unified notifications. Each service is small and separately testable.

Stage 17. Theme layer.
One replaceable theming layer: dark high-contrast default, original wallpapers and icons, domain create/collapse animations that honor reduced-motion settings. It must not touch the kernel or daemons.

PHASE E: PERFORMANCE, COMPUTE AND OPERATIONS

Stage 18. Storage performance.
Special-vdev layout, recordsize and compression benchmarks (default versus tuned) for models, source trees and general use, with measured numbers. Do not recommend dedup.

Stage 19. void-ai.
Daemon managing shared model weights using llama.cpp on CPU or Vulkan. A ZFS dataset for models with large recordsize and ARC tuning, benchmarked against defaults. Sandboxed semantic indexer over snapshots. A thermal and power governor hook. Report tokens per second.

Stage 20. Compute and gaming.
IOMMU and bhyve PCIe passthrough to a Linux CUDA or ROCm guest with setup script and guest test. Wine, DXVK, VKD3D, and a voidctl game-mode that raises governors and pauses background indexers, with measured before/after numbers. Document anti-cheat limits.

Stage 21. VM and container manager.
bhyve VM lifecycle with zvol snapshots per VM, plus ocijail/Podman support marked experimental.

Stage 22. Observability.
DTrace-based per-domain CPU, I/O and network metrics with a read-only dashboard.

Stage 23. Clone-to-test updates.
Clone the active boot environment into a throwaway domain, apply the update there, run health checks, then promote or discard.

Stage 24. Signed configuration.
Signature verification in voidctl apply, plus a log of who applied what and when, and optional config sync through git with signed commits.

Begin with Stage 1 only. When finished, stop and wait.
```

## 5. Roadmap and priorities

Build in dependency order. Each milestone is a usable product on its own.

| Milestone | Stages | What a user gets | Exit test |
| --- | --- | --- | --- |
| M1: Reliable base | 1 to 4 | ZFS root, boot environments, declarative config, snapshots, updates that recover themselves | Break an update in a VM and recover with no manual steps |
| M2: Secure and isolated | 5 to 7 | Encryption, audit trail, sandboxed domains, undoable agents | Sandboxed process cannot read home or reach other domains |
| M3: Hardware aware | 11 to 14 | Probe-and-match hardware adaptation, graphics, NVIDIA profiles | Works on the named target machine with a published test table |
| M4: Desktop | 15 to 17 | GNOME with layout presets and platform services | Layout survives reboot, search and backup UI work |
| M5: Compute | 18 to 22 | Local AI, passthrough compute, gaming profile, observability | Published tokens-per-second and before/after numbers |
| M6: Fleet and trust | 8 to 10, 23, 24 | Per-domain networking, Linux-binary domains, clone-to-test updates, signed config | Cross-domain traffic blocked, unsigned config rejected |

Recommended first release: M1 plus the agent undo and encryption parts of M2. Those rest on mature ZFS features and give the clearest advantage over macOS and most Linux distributions.

## 6. Evidence levels (the Reality Gate)

| Level | Meaning | Allowed in documentation as |
| --- | --- | --- |
| L0 | Speculation | "Idea" only |
| L1 | Logical possibility | "Planned, unverified" |
| L2 | Supported by documentation | "Expected to work" |
| L3 | Verified by a command or test shown in the output | "Works in test VM" |
| L4 | Validated on real hardware | "Supported on listed hardware" |
| L5 | Repeatedly validated under adversarial conditions | "Production-ready" |

A claim may move up one level at a time, and only with evidence attached. The release notes may use only the wording in the right-hand column.

## 7. Risk and unverified-claims register

These are the claims most likely to be wrong. Check each before building on it.

| # | Claim | Current level | How to check |
| --- | --- | --- | --- |
| 1 | Writable overlay on a read-only base can coexist with pkg and freebsd-update | L1 | Prototype in Stage 1 and 2, run a full update cycle |
| 2 | bectl activate -t fallback works with a failing health check | L2 | Stage 4 breakage test |
| 3 | GNOME on Wayland is stable on FreeBSD for your hardware | L1 | Stage 13 and 15 on real hardware |
| 4 | Fractional scaling and VRR work under FreeBSD DRM | L0 to L1 | Test on target panel |
| 5 | Suspend/resume works with LinuxKPI GPU and Wi-Fi drivers | L1 | Stage 11 regression tests |
| 6 | NVIDIA Wayland (nvidia-drm modeset) is usable | L1 to L2 | Stage 14, target card |
| 7 | bhyve passthrough works for your specific GPU | L2 | Stage 20, target card, second display GPU needed |
| 8 | Linuxulator CUDA works for your workload | L1 | Experimental profile only |
| 9 | if_wg WireGuard in a VNET jail works as described | L2 | Stage 8 |
| 10 | Reproducible-build options are sufficient for bit-identical images | L1 | Build twice, compare hashes |
| 11 | ocijail/Podman is stable enough to ship | L1 | Keep experimental |
| 12 | Per-domain zfs jail delegation behaves as documented on your point release | L2 | Stage 9 |
| 13 | Special vdev and recordsize tuning give measurable gains | L2 | Stage 18 benchmarks |
| 14 | LinuxKPI Wi-Fi drivers cover your chipset | L1 | Check current release notes, then test |

## 8. Acceptance tests

Each stage must pass its test in a VM, or on named hardware where stated.

1. Installer: unattended install completes, system boots, zpool status is healthy, bectl list shows the initial environment.
2. Rollback: create environment test, activate it, reboot, make a change, roll back, and confirm the change is gone.
3. voidctl: a change to system.toml shows in diff, creates a snapshot before apply, and rollback restores the previous state. A deliberately failing step leaves the system unchanged or fully rolled back.
4. void-snap: a restore from a snapshot and a restore from a replicated copy both recover a deleted file.
5. Safe update: a broken update boots once, fails the health check and the next boot returns to the old environment unaided.
6. Isolation: inside a domain, reading the home directory fails, contacting another domain fails, and exceeding an rctl limit is enforced.
7. Agent undo: after an agent run, zfs diff lists its changes and one command restores the earlier state.
8. Hardware adaptation: three saved probe fixtures yield correct plans, an unknown device is reported and not loaded, and a module that panics is blacklisted on the following boot.
9. Desktop: presets switch and persist across reboot.
10. Compute: a published table of tokens per second for each compute path on the target GPU, and the before/after table for game mode.
11. Signed config: an unsigned or tampered system.toml is rejected and the rejection is logged.

## 9. Licensing and legal notes

- Base: FreeBSD is BSD-licensed. Our code uses BSD-2/3-Clause, MIT or Apache-2.0.
- LinuxKPI drivers: GPL. Ship as separate loadable modules with source available, never inside the base kernel.
- NVIDIA driver: proprietary. Offer as an optional user-installed package and do not redistribute it in the image unless the license permits it.
- Firmware: check each vendor's redistribution terms.
- Apple: no Apple software, trademarks or fonts. Imitate behavior and layout with original assets.
- Franchise material: no characters, logos, wallpapers, quotes or names from any anime or other copyrighted work. Review the product name before launch.
- This document is not legal advice. Have a lawyer review licensing before distribution.

## 10. Hardware intake template

Complete this before Stage 11 and paste it into the conversation.

```text
Machine type: laptop / desktop / workstation
Model and year:
CPU:
RAM:
GPU(s) (vendor, model, PCI ID from pciconf -lv):
Display GPU for the host (if more than one GPU):
Wi-Fi chipset (PCI/USB ID):
Bluetooth:
Audio codec:
Storage (NVMe/SATA, sizes):
TPM / fingerprint / webcam / touchscreen present:
IOMMU (VT-d / AMD-Vi) available in firmware: yes / no / unknown
Use cases ranked (graphics, local AI, gaming, dev, server):
FreeBSD point release targeted:
```

## 11. Final notes

- This is a multi-year program. The prompt generates a strong starting point, not a finished operating system. Expect to fix flags, adjust to your point release and repeat stages.
- Keep a changelog of every verified claim and its evidence level. That log is the real product documentation.
- The strongest early demonstration is the loop: snapshot, update, break something, roll back in minutes, then show an agent's changes undone with one command.
