# UnlimitedVoid BSD

A FreeBSD 14.x amd64 workstation distribution for developers and power users who value rollback, reproducibility and security. It is a layer of tooling over stock FreeBSD first, and a customized system only where proven necessary.

**Status: design baseline (v1.0, December 14, 2026). Nothing described in this repository is built or verified yet.**

## What it is

- A declarative configuration engine (`voidctl` + `system.toml`)
- ZFS-based time travel: boot environments, scheduled snapshots, resumable replication
- A sandbox model ("domains") for untrusted apps and AI agents, built on VNET jails, per-jail pf and rctl
- A macOS-style GNOME desktop with a replaceable theming layer
- A hardware-adaptation layer (`void-hw`): probe, match against a tested allowlist, apply with boot-environment fallback

Positioning: *"The workstation OS where nothing you do is permanent, every app and agent is sandboxed, and updates cannot brick your machine."*

## Repository layout

| Path | Contents |
| --- | --- |
| [`docs/BLUEPRINT.md`](docs/BLUEPRINT.md) | The complete project documentation: charter, design decisions, roadmap, evidence levels, risk register, acceptance tests, licensing notes, hardware intake template |
| [`docs/MASTER_PROMPT.md`](docs/MASTER_PROMPT.md) | The Master Prompt (section 4 of the blueprint), ready to paste into an AI model |
| `README.md` | This file |

## How the project is run

1. Paste the Master Prompt into an AI model, then send one message per stage: "Run Stage N." Never ask for several stages at once.
2. Run every output in a FreeBSD UEFI VM (QEMU with OVMF, or bhyve) before accepting it. Paste any failure back to the model before moving on.
3. A stage counts as done only when its acceptance tests (blueprint, section 8) pass on the target machine. Generated code that has not been run is a draft, not a result.
4. Every major claim carries an evidence level from L0 (speculation) to L5 (production-ready). A claim may move up one level at a time, and only with evidence attached.

## Non-goals

No macOS application compatibility, no universal Linux driver coverage (only a curated, tested LinuxKPI set), no host-side CUDA or ROCm (vendor compute runs in a Linux guest or via Vulkan), no Continuity/AirDrop/iMessage compatibility, no AI that tunes the kernel on its own, and no performance claims without a published benchmark.

## Naming note

"UnlimitedVoid" is a working name that echoes a term from a copyrighted anime. Before any public release: run a trademark search, consider an original name, and use original logos, wallpapers and terminology throughout.

## Licensing

Project code is intended to be BSD-2/3-Clause, MIT or Apache-2.0. LinuxKPI-derived drivers ship as separate loadable GPL modules, never inside the base kernel. Proprietary drivers (NVIDIA) are optional user-installed packages, never baked into the image. See section 9 of the blueprint; a lawyer review is required before distribution. No LICENSE file is committed until the license choice is made.
