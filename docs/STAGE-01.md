# Stage 1 report: Installer and ZFS layout

**Status: files written, nothing executed. Overall evidence level: L1 (planned, unverified). The first VM run is the gate — do not build anything further on this stage until the checklist below passes on a FreeBSD 14.x host.**

## 1. Files and purpose

| File | Purpose |
| --- | --- |
| `kernconf/UNLIMITEDVOID` | Kernel config built on GENERIC; documents which features the OS depends on and the module-only policy for vmm, if_wg, vimage, linuxkpi, nvidia |
| `release/uv-release.conf` | release.sh config alternative; the primary documented path is `make disc1` with KERNCONF/MAKE_CONF/SRC_CONF (see header comment) |
| `release/src.conf.unlimitedvoid` | Minimal src.conf knobs (WITHOUT_PROFILE, WITHOUT_DEBUG_FILES, WITHOUT_TESTS) |
| `release/make.conf.unlimitedvoid` | Deliberately empty make.conf — stock build, change one thing at a time |
| `release/overlay/etc/rc.local` | TEST ONLY auto-install hook injected into the ISO |
| `release/overlay/root/uv-install.script` | Scripted ZFS-on-root install driven by `bsdinstall script` |
| `tests/inject-into-iso.sh` | Injects the overlay into a stock disc1 ISO and rebuilds an EFI-bootable cd9660 image with makefs(8) |
| `tests/run-stage1-vmtest.sh` | Host-side driver: prerequisite checks, fresh disk, QEMU/OVMF invocation |
| `tests/stage1-vmtest.exp` | Four-phase acceptance test: install, BE create/activate, marker-in-BE + rollback, verification |

## 2. What the stage builds

Stock disc1 ISO -> overlay injected (auto-install hook + scripted install) -> QEMU/OVMF boots the ISO -> `bsdinstall zfsboot` lays out one stripe pool `zroot` -> base and kernel extracted -> serial console configured -> VM reboots from disk -> `bectl create stage1-test` -> activate + reboot -> marker written inside the test BE -> activate default + reboot -> marker must be gone. That is acceptance tests 1 and 2 from the project charter.

## 3. Verification checklist

Run on a FreeBSD 14.x amd64 build host:

1. Prerequisites: `pkg install -y qemu expect ovmf` (UNVERIFIED: exact package names — `pkg search qemu`, `pkg search ovmf`), then locate the OVMF firmware file and export `OVMF_FIRMWARE` to its full path.
2. Kernel config: `cp kernconf/UNLIMITEDVOID /usr/src/sys/amd64/conf/UNLIMITEDVOID`, compare it against `/usr/src/sys/amd64/conf/GENERIC` for your point release.
3. Build the ISO: `cd /usr/src/release && make disc1 KERNCONF=UNLIMITEDVOID MAKE_CONF=<repo>/release/make.conf.unlimitedvoid SRC_CONF=<repo>/release/src.conf.unlimitedvoid`. Expected: `disc1.iso` under `/usr/src/release` (long build; release(7)).
4. Inject: `tests/inject-into-iso.sh /usr/src/release/disc1.iso release/overlay uv-stage1.iso`. Expected output ends with `UV-STAGE1-ISO-DONE`.
5. Test: `UV_ISO=uv-stage1.iso tests/run-stage1-vmtest.sh`. Expected: serial log accumulates in `uv-stage1-serial.log`, final line `UV-STAGE1-TEST-PASS`, exit code 0.
6. On failure: paste the tail of `uv-stage1-serial.log` back into the stage conversation before changing anything.

## 4. Unverified assumptions (check before first run)

1. `ZFSBOOT_DISKS`, `ZFSBOOT_POOL_NAME`, `ZFSBOOT_VDEV_TYPE` names and script-mode behavior — `/usr/src/usr.sbin/bsdinstall/scripts/zfsboot`, bsdinstall(8).
2. `bsdinstall script` semantics and `BSDINSTALL_CHROOT`/`BSDINSTALL_DISTDIR` variables — bsdinstall(8), SCRIPTING section.
3. Distributions live at `/usr/freebsd-dist` on disc1 media — bsdinstall(8); verify on the mounted ISO.
4. `pw usermod -h 0` reads the plain password from fd 0 — pw(8).
5. The ttys line format for enabling getty on ttyu0 with `on secure` — ttys(5).
6. `console="comconsole,efi"` values in loader.conf — loader.conf(5), loader(8).
7. makefs msdos `fat_type` option and cd9660 `bootimage="i386;<file>"` / `no-emul-boot` syntax — makefs(8), and compare with `grep -R makefs /usr/src/release`.
8. OVMF firmware path after installing the ovmf package — the package's pkg-message.
9. `make disc1 KERNCONF=... MAKE_CONF=... SRC_CONF=...` variable passing — release(7).
10. `bectl create/activate/list` behavior used by the test — bectl(8).
11. The vimage loadable module exists and covers VNET jails on your point release — jail(8), release notes.

## 5. Failure modes

1. **zfsboot ignores the script variables** and drops into its interactive dialog: the harness times out at Phase 1 with no `UV-STAGE1-INSTALL-DONE`. Detect: serial log shows dialog output frozen mid-install. Repair path: replace zfsboot with an explicit gpart(8)/zpool(8) script (kept as a follow-up, not written yet).
2. **Serial console not wired** (wrong console= values or OVMF path): the harness sees nothing in any phase and every phase times out. Detect: empty or kernel-silent `uv-stage1-serial.log`. Repair: verify loader.conf(5) console values; try the `efi,comconsole` order; confirm the firmware file is the full OVMF, not a code-severity split.
3. **Rollback asymmetry** — the marker survives Phase 4: the BE dataset layout is not what zfsboot created (e.g. marker landed on a shared dataset). Detect: `UV-STAGE1-ROLLBACK-FAIL`. Repair: inspect `zfs list -t all` and `bectl list` output in the log; confirm the marker path is inside the per-BE ROOT dataset.

## 6. Red-team findings (two bounded rounds)

Round 1:
- The original rollback sketch put the marker under `/var` — but zfsboot's default layout gives `/var` its own dataset that is NOT cloned per boot environment, so a rollback could never prove anything. Fixed: marker lives in `/root`, inside the per-BE ROOT dataset.
- Interactive steps inside a scripted install (root password prompt) break unattended runs. Fixed: `pw usermod -h 0` reads the password from stdin.
- Reusing a dirty disk image from a failed run would test the last failure, not the installer. Fixed: the driver deletes stale disks unless `UV_KEEP_DISK=YES`.

Round 2:
- Rebooting from inside the installer environment would re-boot the CD (OVMF boot order) and re-run the install loop. Fixed: phases are separate VM processes; the installer VM is stopped after the completion marker, and later phases boot from disk only.
- Matching the shell prompt naively (`# `) can match MOTD or loader output. Fixed: login sets an explicit `UV> ` prompt before any test commands.
- A secure serial tty lets root log in without a password — intentional for the test, but it would be a real vulnerability in a production image. Marked in the file header as TEST ONLY; the production installer must not ship it (Stage 1 exit criteria).

## 7. Evidence levels

| Claim | Level |
| --- | --- |
| GENERIC on 14.x already includes ZFS, Capsicum, MAC framework | L2 (documentation — verify against the src tree) |
| Scripted bsdinstall can lay out ZFS-on-root unattended via ZFSBOOT_* variables | L1 |
| The injected ISO boots UEFI via a makefs-built FAT boot image | L1 |
| bectl create/activate/rollback round trip works on the default layout | L2 (bectl(8)) |
| The whole Stage 1 flow passes unattended in QEMU/OVMF | L1 — this is what the checklist must promote to L3 |

Per the Reality Gate: a claim may move up one level at a time, only with evidence attached.
