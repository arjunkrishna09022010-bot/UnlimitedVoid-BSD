# UnlimitedVoid BSD

> **Status: design baseline (December 2026). Everything on this page is a plan, not a product. Nothing described here is built or verified yet.**

UnlimitedVoid BSD (working name) is a planned **FreeBSD 14.x amd64 workstation distribution** for developers and power users who value rollback, reproducibility and security. It is designed as a layer of tooling over stock FreeBSD — customized only where proven necessary.

**Positioning:** *"The workstation OS where nothing you do is permanent, every app and agent is sandboxed, and updates cannot brick your machine."*

---

## The features, explained

### Foundation

#### 1. ZFS on root with boot environments
The root filesystem lives on ZFS, the copy-on-write filesystem integrated into the FreeBSD base system. Every meaningful change to the system can be captured as a **boot environment** — a near-instant, space-efficient clone of the entire OS state. You boot into any environment with `bectl`, so last week's system state is one command and one reboot away. This is the primitive everything else builds on: rollback, safe updates, and agent undo all exploit it.

#### 2. Declarative configuration: `voidctl` + `system.toml`
The machine's entire intent — installed packages, sysctls, loader tunables, pf rules, ZFS dataset properties, sandbox domains, GPU profile, desktop preset — lives in one file: `/etc/unlimitedvoid/system.toml`. `voidctl diff` shows what would change, `voidctl apply` snapshots first and applies with per-step failure handling, and `voidctl rollback` returns the machine to its previous declared state. "Atomic" is defined honestly: steps are ordered and checked, and every step carries its own undo, but the guarantee is best-effort rollback, not a single transactional commit.

#### 3. `void-snap`: time travel for your data
Scheduled ZFS snapshots with a configurable retention policy, zero-copy clones of workspaces (so a risky experiment gets its own universe for free), and resumable `zfs send` / `zfs receive` replication to an external disk or network target. Restoring a deleted file — or a whole home directory — is a snapshot browse away.

#### 4. Safe updates
Updates boot into a **temporary activation** of the new boot environment (`bectl activate -t`). On first boot, a health-check rc script verifies the system actually came up — network, display, key services — and if it did not, the machine automatically falls back to the previous environment on the next reboot. The target guarantee: a broken update recovers with no manual steps.

#### 5. Security hardening
Native ZFS encryption for data datasets, `auditd` for a system-wide audit trail, a signed pkg repository so packages are verifiable, reproducible-build settings as far as FreeBSD 14.x supports them, and securelevel / MAC policy guidance with a small set of tested profiles. Explicitly **not** covered: Secure Boot and TPM-based disk unlock — documented as out of scope rather than implied.

### Isolation

#### 6. Domains: sandboxes with real walls
A **domain** is a named sandbox declared in `system.toml`: its own network stack (VNET jail with a per-domain pf anchor), its own filesystem view, its own device policy, and hard resource limits via `rctl`. Intended uses: dev-jails (fast disposable per-project environments), a profile for untrusted applications, and a profile for untrusted AI agents. The acceptance test is blunt: a process inside a domain must fail to read the home directory, fail to reach other domains, and be throttled by rctl when it exceeds its budget. Capsicum is used only where it fits — small helpers and brokers — because it removes the global namespaces that browsers and agents need.

#### 7. Agent safety: every AI action is undoable
Before an AI agent runs, its dataset is snapshotted. After it runs, `zfs diff` produces the complete list of what it touched, and one command rolls everything back. A **permission broker** — a small Capsicum-sandboxed helper — hands agents scoped capabilities and writes an append-only grant log: there is both an audit trail and a hard boundary, since an agent cannot read outside its granted paths. Where other systems give assistants broad run of your apps, this OS's stance is that agent actions are sandboxed, logged, and reversible by design.

#### 8. Per-domain networking
Each domain can get its own WireGuard interface (the in-kernel `if_wg` driver, to be verified on 14.x) and its own pf anchor generated from `system.toml`. The tested property: traffic from one domain cannot reach another, and a domain's egress is exactly what its pf rules allow.

#### 9. Delegated domain storage
Domains can own their ZFS datasets through `zfs jail` delegation: a domain can snapshot and roll back its own data — and demonstrably nothing else.

#### 10. Linux-binary domains
A Linuxulator jail profile for running Linux binaries (linux_base-rl9 or the then-current equivalent — package name to be verified), with an honest table of tested and failing applications. Where the Linuxulator fails, a bhyve Linux guest is the documented fallback, not a surprise.

### Hardware

#### 11. `void-hw`: probe-and-match hardware adaptation
A Rust tool probes the machine (`pciconf`, `usbconfig`, `devinfo`, sysctl, SMBIOS), emits JSON, and matches the result against a versioned, tested hardware database. The planner proposes a `system.toml` patch — driver, module, firmware, tunables, quirks — applied through `voidctl` with a temporary boot environment, and if a module causes a failed boot it is blacklisted automatically for the next boot. Unknown devices are reported and never auto-loaded. A user override always wins. The OS adapts tested software to your hardware; it does not pretend to write drivers.

#### 12. Driver policy: curated, pinned, honest
No promise of "all Linux drivers." A curated set of LinuxKPI-based drivers, pinned to one Linux version, shipped as loadable GPL modules kept out of the base kernel. A device is only claimed as supported after it passes real-hardware regression tests: load, unload, suspend/resume, hotplug.

#### 13. Graphics and audio
drm-kmod and Mesa for GPU acceleration, Vulkan, a Wayland-first GNOME stack, and low-latency audio — targeted at named machines from the hardware intake, not claimed universally. Fractional scaling, VRR and suspend/resume stay marked unverified until tested on the actual panels.

#### 14. NVIDIA, four ways
The only proprietary component, always a user-installed package, never baked into the image: (a) desktop graphics on the host, (b) Vulkan llama.cpp on the host, (c) bhyve PCIe passthrough to a Linux CUDA guest — the supported path for CUDA workloads, since NVIDIA and AMD do not support CUDA/ROCm on a FreeBSD host, and (d) Linuxulator CUDA as an experimental profile. Hybrid laptops are detected and honestly marked degraded.

### Desktop

#### 15. A macOS-style GNOME desktop
GNOME on Wayland with macOS-style layout presets: bottom dock (Dash to Dock), blurred top bar (Blur my Shell), left-aligned window controls, dark mode, trackpad gestures. Extensions are installed and enabled first, then set as system-wide dconf defaults in `/usr/local/etc/dconf/db/local.d/`, so settings survive reboots and apply to new users. A layout switcher moves between macOS-style, Windows-style and vanilla GNOME and persists across reboots. Dev tooling included: GPU-accelerated terminal, ripgrep, fd, bat, eza, btop, sccache, DTrace profiling scripts.

#### 16. Platform services
Three small, separately testable services: **Spotlight-style local search** (the indexer runs inside a sandboxed domain, not over your home directory with root powers), a **Time Machine-style backup UI** over void-snap, and **unified notifications**.

#### 17. One replaceable theme layer
Dark high-contrast default, original wallpapers and icons (nothing copied from any franchise), and domain create/collapse animations that honor reduced-motion settings. The theme layer is strictly UI: it never touches the kernel or daemons.

### Compute and operations

#### 18. `void-ai`: local AI with receipts
A daemon serving shared model weights via llama.cpp on CPU or Vulkan (no host CUDA — see the comparison below), a ZFS dataset for models with large recordsize and ARC tuning benchmarked against defaults, a sandboxed semantic indexer that can search across snapshots, a thermal and power governor hook, and a standing rule: report tokens per second, or it does not count as working.

#### 19. Compute and gaming
Vendor compute runs in a bhyve Linux guest with PCIe passthrough (IOMMU required and checked). Gaming: Wine, DXVK and VKD3D where they work, a VM fallback where they do not, and an honest anti-cheat limits document. `voidctl game-mode` raises governor clocks and pauses background indexers — with measured before/after numbers, not vibes.

#### 20. VM and container management
bhyve VM lifecycle with per-VM zvol snapshots — VMs get the same undo as everything else — plus ocijail/Podman support explicitly marked experimental until it proves stable.

#### 21. Observability
DTrace-based per-domain CPU, I/O and network metrics behind a read-only dashboard. Answer "which domain ate my battery" without changing system state.

#### 22. Clone-to-test updates
Before an update touches the real system, the active boot environment is cloned into a throwaway domain, the update is applied there, health checks run, and only then is the result promoted — or discarded.

#### 23. Signed configuration
`voidctl apply` verifies signatures; an unsigned or tampered `system.toml` is rejected and the rejection logged. Who applied what, and when, is recorded — with optional config sync through git using signed commits.

---

## How it compares: UnlimitedVoid vs macOS 27 vs Linux

**Important honesty rule: the other two columns are shipping products. Everything in the UnlimitedVoid column is planned and unverified (evidence level L1) until it is built and tested on real machines.**

macOS 27 **"Golden Gate"** was announced at WWDC in June 2026 and released on September 14, 2026. Its headline features: Siri AI (a conversational, personal-context-aware Siri integrated into Spotlight, with a dedicated Siri app), Visual Intelligence (act on what is on screen), natural-language automation ("Describe a Shortcut", "Describe an Extension"), refined Liquid Glass design with a customization slider, intelligent photo editing, and expanded parental controls. Desktop Linux in late 2026: Wayland-default GNOME/KDE, Steam's Proton for gaming, CUDA/ROCm for vendor compute, and a spectrum from traditional distros to declarative (NixOS) and atomic/immutable (Silverblue, Aeon) models.

| Dimension | UnlimitedVoid BSD (planned) | macOS 27 Golden Gate | Desktop Linux |
| --- | --- | --- | --- |
| System rollback | Boot environments + scheduled snapshots + declarative rollback, integrated as a core primitive for OS *and* data | APFS snapshots and Time Machine exist, but they are backup/restore oriented; there is no selective OS-state rollback workflow | Varies: atomic distros and btrfs+Snapper (openSUSE) offer real rollback; mainstream distros do not ship it by default |
| Update safety | Temporary activation, boot health check, automatic fallback, clone-to-test before applying | Sealed System Volume makes updates reliable and tamper-evident; failures are rare, but recovery leans on reinstall/recovery modes | Atomic distros: strong. Traditional distros: rollback is DIY |
| Declarative configuration | One TOML file describes the whole machine; `voidctl diff/apply/rollback` | None — settings are scattered across System Settings, defaults and MDM | NixOS and Guix are genuinely declarative; they remain niche |
| App & workload sandboxing | **Domains**: VNET jails with their own network stack, pf anchors, filesystem views, rctl limits — per-workload network walls | App Sandbox, TCC permission prompts, notarization — strong per-permission controls, but no per-app network namespace | Flatpak/bubblewrap sandboxes; quality varies, no unified per-workload networking story |
| AI agent safety | Sandbox + pre-run snapshot + `zfs diff` of every change + one-command undo + permission broker with an append-only grant log — an OS-level property | Siri AI acts across apps with personal context; powerful, but no OS-level per-agent undo or change audit | No OS-level agent story; wrapper scripts and DIY containment |
| Local LLM inference | llama.cpp on CPU or Vulkan, ARC-tuned model dataset, mandatory tokens/sec reporting | Apple Intelligence and MLX on Apple silicon — the strongest integrated on-device AI story | Excellent tooling, but the fastest paths need an NVIDIA/AMD GPU |
| CUDA / vendor compute | bhyve Linux guest with passthrough only — an honest limitation of FreeBSD | Not available; no CUDA on macOS | **Clear leader**: native CUDA and ROCm |
| Gaming | Wine + DXVK + VKD3D where they work, VM fallback, anti-cheat limits documented | Game Porting Toolkit; library remains small; many anti-cheat titles blocked | **Clear leader**: Proton, SteamOS, growing anti-cheat support |
| Hardware breadth | Curated, tested allowlist; unknown devices reported and never auto-loaded; no claims without real-hardware tests | Apple hardware only — total control, total integration | **Widest driver coverage** of the three |
| Filesystem | **ZFS in the base system**: snapshots, replication, encryption integrated from day one | APFS — mature, fast, snapshot-capable; no open replication story | ext4/XFS/btrfs; ZFS only as an out-of-tree module |
| Desktop polish | GNOME tuned macOS-style, with layout presets that persist | The benchmark the others imitate; Liquid Glass refinements in 27 | Polished and improving; conventions remain fragmented |
| Openness & licensing | BSD-licensed base; our tooling BSD/MIT/Apache; GPL drivers kept as separate modules | Closed source | Open source throughout |
| Hardware flexibility | Any amd64 machine that passes the hardware intake | Apple silicon only | Nearly anything |

### The honest verdict

**Where macOS 27 leads, and will keep leading:** silicon-to-OS integration, industrial polish, the on-device AI experience on M-series chips, and the app ecosystem. UnlimitedVoid explicitly does not chase macOS apps, Continuity, AirDrop or iMessage.

**Where Linux leads:** driver coverage, native CUDA/ROCm, Proton gaming, and choice — including genuinely declarative and atomic distros that pioneered the ideas UnlimitedVoid builds on. The goal is not to out-Linux Linux; it is to combine those ideas with FreeBSD's integrated ZFS and jail primitives.

**Where UnlimitedVoid aims to lead — and must prove with measurements:**

1. **Integrated rollback as a first-class primitive**, not a distro option — the OS, your data, VMs, and agent actions all share one undo model.
2. **Per-workload isolation with real network walls** — every untrusted thing gets its own network stack, firewall anchor and resource budget.
3. **Agent safety as an OS property** — snapshot, diff, undo, broker, grant log — at a time when OS vendors are racing to give assistants *more* access, not more accountability.
4. **Security coherence** — one declarative file describing the security posture of the whole machine, with signed config and an audit trail.

Every claim in that list starts at L1 ("planned, unverified") and moves up only with evidence attached.

### macOS 27 sources

- [What's new in the updates for macOS 27 Golden Gate — Apple Support](https://support.apple.com/en-us/127257)
- [macOS 27 Golden Gate roundup — MacRumors](https://www.macrumors.com/roundup/macos-27/)

---

## Non-goals

Stated so they are never promised later: no macOS application compatibility or Apple silicon integration; not all Linux drivers (only a curated, tested LinuxKPI set); no host-side CUDA or ROCm (vendor compute runs in a Linux guest or via Vulkan); no Continuity, AirDrop or iMessage compatibility; no AI that tunes the kernel on its own; no performance claims without a published benchmark.

## Naming and licensing

"UnlimitedVoid" is a working name that echoes a term from a copyrighted anime — a trademark search and a possible rename are required before any public release, with original logos, wallpapers and terminology throughout. Planned licensing: project code under BSD-2/3-Clause, MIT or Apache-2.0; LinuxKPI-derived drivers as separate loadable GPL modules, never in the base kernel; the NVIDIA driver as an optional user-installed package. No LICENSE file is committed until the choice is made, and legal review is required before distribution.

## Evidence levels

Every major claim in the project carries a level — L0 speculation, L1 planned/unverified, L2 supported by documentation, L3 verified in a test VM, L4 validated on real hardware, L5 repeatedly validated under adversarial conditions. A claim moves up one level at a time, only with evidence attached. Everything on this page is currently L0–L1. The verified-claims changelog will be kept as the real product documentation.

## Repository layout

| Path | Contents |
| --- | --- |
| `kernconf/UNLIMITEDVOID` | Stage 1 kernel configuration (GENERIC-based, documented) |
| `release/` | Stage 1 release build configuration (make.conf, src.conf, release config) |
| `release/overlay/` | Test-installer overlay injected into the ISO (rc.local hook + scripted install) |
| `release/overlay/etc/rc.d/void-healthcheck` | Boot-time health gate: promotes a candidate boot environment or falls back unattended (Stage 4) |
| `tests/` | ISO injection script and the QEMU/OVMF Stage 1 acceptance test |
| `void-daemons/` | Cargo workspace: `void-config` (system.toml schema), `voidctl` (declarative diff/apply/rollback), `void-snap` (snapshots, retention, clones, replication), `void-update` (safe-update state machine: candidate BE + health gate) |
| `tools/driver-db/` | Driver-ID pipeline: converts a Linux `modules.alias` file into the TSV that Stage 12 (`void-hw`) will join against FreeBSD probe output |
| [`docs/STAGE-01.md`](docs/STAGE-01.md) | Stage 1 report: verification checklist, unverified assumptions, failure modes, red-team findings, evidence levels |
| [`docs/STAGE-02.md`](docs/STAGE-02.md) | Stage 2 report: voidctl design, executed test results, FreeBSD verification checklist, unverified assumptions |
| [`docs/STAGE-03.md`](docs/STAGE-03.md) | Stage 3 report: void-snap retention engine, safe restore, resumable replication, executed test results, checklist |
| [`docs/STAGE-04.md`](docs/STAGE-04.md) | Stage 4 report: void-update lifecycle, health-gate contract, executed test results, checklist (`bectl activate -t` gates all real use) |
| [`docs/DRIVER-STRATEGY.md`](docs/DRIVER-STRATEGY.md) | Driver policy (Stage 11 pulled forward): what we take from Linux and what we do not — LinuxKPI module policy, Rust policy, licensing |
| `README.md` | This file |

## Driver policy in one paragraph

"Port all of Linux to Rust" is not possible and would be counterproductive: the kernel is 40M+ lines of GPL-2.0-only code speaking Linux-internal APIs, and a translation would still be GPL and still not run on FreeBSD. What UnlimitedVoid does instead is documented in [`docs/DRIVER-STRATEGY.md`](docs/DRIVER-STRATEGY.md): adopt upstream Linux drivers through FreeBSD's LinuxKPI as separate GPL loadable modules with strict version pinning and test gates; reuse Linux's driver *identity data* (not code) through `tools/driver-db/` to power hardware detection; write all of our own userland in Rust now, and treat Rust kernel drivers on FreeBSD as a research spike behind boot environments until FreeBSD's Rust KPIs stabilize. Device support is claimed only after testing on the named machine.

## Build progress

- **Stage 1 (installer + ZFS layout): files committed December 2026 — nothing executed yet, everything L1/L2.** See [`docs/STAGE-01.md`](docs/STAGE-01.md) for the verification checklist to run on a FreeBSD 14.x build host.
- **Stage 2 (declarative configuration, `voidctl` + `system.toml`): files committed December 2026.** The pure-Rust parts (schema, validation, diff engine, apply orchestration, loader merge, journal) are executed and green: 37/37 tests plus CLI smoke tests ran on the Linux host toolchain (Rust 1.100.1, `cargo test` 2026-12-16, re-verified from the pushed commit). Every FreeBSD-facing command (`pkg`, `sysctl`, `zfs`, `bectl`, `pfctl`) is generated but still unverified on FreeBSD and remains L1/L2 — see [`docs/STAGE-02.md`](docs/STAGE-02.md) for the checklist and the unverified-assumptions table.
- **Driver policy (Stage 11 pulled forward, December 2026): strategy and tooling committed.** Full conversion of torvalds/linux is rejected with reasons and sources; LinuxKPI adoption policy, the driver-ID pipeline (`tools/driver-db/`, self-test green) and the Rust userland/kernel policy are fixed. The per-machine driver matrix still needs the hardware intake form (blueprint section 10) — not yet filled in.
- **Stage 3 (`void-snap`): files committed December 2026.** Retention engine, safe restore (clone-then-mount, never rollback) and resumable replication implemented; 28 new tests, workspace total 65/65 green, clippy-clean, refusal gates smoke-tested (real binary refuses non-FreeBSD hosts, exit 3). All `zfs`/`ssh` argvs remain L1/L2 until the [`docs/STAGE-03.md`](docs/STAGE-03.md) checklist runs on a FreeBSD host — the resumable-send flags (`send -t`, `receive -s`, `receive_resume_token`) are the least-verified claims in the repo and are labeled as such.
- **Stage 4 (safe updates): files committed December 2026.** `void-update` lifecycle (prepare → candidate BE → patch inside the candidate → arm → `bectl activate -t`) plus the boot-time `void-healthcheck` rc script that promotes the candidate or falls back unattended. 15 new tests (workspace 80/80 green, clippy-clean); state persisted after every phase; patch failures can never arm the health gate; BE names charset-guarded in Rust and sh. **The single critical unverified assumption is `bectl activate -t` one-shot semantics (L0) — [`docs/STAGE-04.md`](docs/STAGE-04.md) checklist item 4 gates all real use.**
- Gates to L3: run the STAGE-01/02/03/04 checklists on FreeBSD 14.x test machines. `UV-STAGE1-TEST-PASS` still gates everything else; Stage 5 (security hardening) starts after the maintainer verifies the earlier stages or explicitly orders it forward (as with the driver policy).
