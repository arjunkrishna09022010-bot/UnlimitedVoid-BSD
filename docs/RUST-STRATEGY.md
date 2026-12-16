# Using Linux driver technology in UnlimitedVoid — the honest version

**Status:** project policy (December 16, 2026). Answers the request:
*"use the driver and other source code from torvalds/linux, convert it to Rust
if possible and apply it to this OS."*

## Verdict, in one table

| Idea | Verdict | Why |
| --- | --- | --- |
| Convert torvalds/linux drivers to Rust and merge into the UnlimitedVoid base | **Not possible** | License (blocker A) + kernel runtime (blocker B) + scale (blocker C) |
| Run *translated* Linux drivers as out-of-base GPL kmods | Pointless extra step | A translated driver still needs the Linux KPI shim to run on FreeBSD — and FreeBSD already has that shim + the original drivers (drm-kmod, iwlwifi) |
| Run original Linux drivers inside their own kernel on this OS | **Yes — supported path** | bhyve PCIe passthrough Linux guests (blueprint Stage 14, the CUDA story) |
| Use Linux drivers through FreeBSD's LinuxKPI shims as GPL packages | **Yes — supported path** | gpu.profile in system.toml selects exactly this (Stage 2 wires the config surface) |
| Write *original* Rust drivers for the FreeBSD kernel | **Not yet — tracked** | FreeBSD's Rust KPIs are experimental (see blocker B); revisit when stable |
| Use Rust for UnlimitedVoid's own tooling | **Yes — happening now** | Stage 2's `uv-config` + `voidctl` are original Rust, unit-tested |

## Blocker A — license (this one alone is fatal)

The Linux kernel is licensed **GPL-2.0-only** (torvalds/linux `COPYING`:
"GNU General Public License version 2 only", plus the `Linux-syscall-note`
exception for userland programs calling the kernel via syscalls). A port or
translation of a copyrighted work into another language — human or
programming — is a **derivative work**: it inherits GPL-2.0 and cannot be
redistributed under a BSD license as part of our base system.

Our own blueprint already fixed this policy: GPL-derived code (LinuxKPI-based
drivers, NVIDIA) ships only as **separate loadable modules/packages, never in
the base kernel**. So even if we translated Linux drivers line-by-line into
Rust, the output could only ever live where the original Linux-derived code
already lives today: as out-of-base GPL kmods. The translation adds nothing
except risk — which is why we don't do it.

## Blocker B — no stable Rust runtime in the FreeBSD kernel (yet)

Rust drivers work on Linux because **mainline Linux gained in-tree Rust
support** (merged in Linux 6.1, December 2022; documented at
docs.kernel.org/rust). A kernel Rust driver needs kernel-side infrastructure:
an allocator, core-language support, KPI bindings, and a build-system
integration. Without that, no Rust driver — original *or* translated — can
load into a kernel.

FreeBSD's equivalent effort exists and is real, but the project's own Q4 2025
status report ("Kernel Rust Support", Ayrton Muñoz) describes it as
experimental: the rust KPI repository (freebsd-kpi-rs) is "**currently under
development and not very stable**", x86-64 and aarch64 only, with a virtio
sound driver as the working demo and an expectation that the KPIs "should be
stable enough for interested developers to try" in early 2026. It is not in
the base system and not a supported driver framework as of this writing.

**Revisit trigger (tracked as an open question in docs/STAGE-02.md):** when
FreeBSD's Rust KPIs land in base or reach declared stability, writing
*original*, BSD-licensed Rust drivers against that ABI becomes a real,
blueprint-compliant option — behind the usual boot-environment safety net.

## Blocker C — scale and evidence discipline

The Linux kernel source tree is on the order of tens of millions of lines,
the overwhelming majority of it drivers and architecture code. A bulk
mechanical C→Rust translation is not a thing that produces verifiable output:
every unsafe boundary, every lock ordering, every device quirk would need
human review *and hardware-in-the-loop testing* to mean anything. Our
evidence ladder forbids exactly that: a mass-produced translation would be a
warehouse of L0 claims. Real driver work is per-device work.

## What this project does instead (policy)

1. **LinuxKPI path (packages, never base):** consume Linux-origin drivers the
   way FreeBSD already does — as GPL loadable modules delivered by packages
   (`drm-kmod`, wifi drivers). Stage 2's `system.toml` exposes a `gpu.profile`
   selector that maps to these packages; `voidctl` applies them like any
   other package. This is the blueprint's GPU policy, now wired into the
   config surface.
2. **Linux guest path (GPL stays where it belongs):** for CUDA/vendor compute,
   a bhyve Linux guest with PCIe passthrough uses Linux drivers *unmodified,
   inside their own GPL kernel* — license-clean by construction, and it also
   happens to be the only path where CUDA actually works on FreeBSD.
3. **Clean-room knowledge ports:** where FreeBSD lacks a driver and public
   hardware documentation is sufficient, we may write original BSD-licensed
   drivers from specifications — per device, only with the target hardware
   in our test matrix. We do not copy or transliterate GPL source into BSD
   files.
4. **Rust where Rust actually runs today:** the entire UnlimitedVoid
   userspace control plane is original Rust — starting with Stage 2's
   `uv-config` (system.toml schema) and `voidctl` (diff/apply/rollback),
   both unit-tested. This is the honest meaning of "apply Rust to this OS":
   not translated kernel code, but first-class Rust tooling with real tests.
5. **Rust-in-kernel trigger:** see blocker B. When FreeBSD's Rust KPIs
   stabilize, original Rust drivers become a roadmap item (new stage), gated
   by the same boot-environment safety net as everything else.

## What we will never do

- Copy or adapt Linux kernel source (including auto-translations) into this
  repository's base system.
- Claim "Linux drivers converted to Rust" without L4 (real hardware) evidence
  per device.
- Present a bulk translation as a support matrix entry.

## Sources

- torvalds/linux `COPYING`: GPL-2.0-only + `Linux-syscall-note`
  (https://github.com/torvalds/linux/blob/master/COPYING)
- Linux kernel Rust documentation (Rust support merged in Linux 6.1):
  https://docs.kernel.org/rust/
- FreeBSD Q4 2025 status report, "Kernel Rust Support" (experimental rust
  KPIs, virtio-sound Rust driver, x86-64/aarch64):
  https://www.freebsd.org/status/report-2025-10-2025-12/kernel_rust
- This project's blueprint, "Licensing and legal notes": GPL never in base
  kernel; NVIDIA optional as user-installed package.
