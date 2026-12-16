#!/bin/sh
# Inject the Stage 1 test overlay into a stock FreeBSD disc1 ISO and
# rebuild an EFI-bootable cd9660 image.
# Runs as root on the FreeBSD build host, using mdconfig(8), mount(8),
# makefs(8). Needs roughly 3x the ISO size free in /tmp.
# Usage: inject-into-iso.sh <disc1.iso> <overlay-dir> <out.iso>

set -eu

[ "$(id -u)" = "0" ] || { echo "FATAL: must run as root" >&2; exit 1; }
[ $# -eq 3 ] || { echo "usage: $0 <disc1.iso> <overlay-dir> <out.iso>" >&2; exit 1; }

ISO=$1
OVERLAY=$2
OUT=$3

[ -f "$ISO" ]     || { echo "FATAL: $ISO not found" >&2; exit 1; }
[ -d "$OVERLAY" ] || { echo "FATAL: $OVERLAY not a directory" >&2; exit 1; }
for t in mdconfig mount umount makefs mktemp chmod sed; do
    command -v "$t" >/dev/null 2>&1 || { echo "FATAL: tool missing: $t" >&2; exit 1; }
done

# Disk space guard: need about 3x ISO size in /tmp (tree + out image).
ISO_KB=$(stat -f %z "$ISO" 2>/dev/null | awk '{print int($1/1024)}')
AVAIL_KB=$(df -k /tmp | awk 'NR==2 {print $4}')
NEED_KB=$(( ISO_KB * 3 + 65536 ))
[ "$AVAIL_KB" -gt "$NEED_KB" ] || {
    echo "FATAL: /tmp needs >= ${NEED_KB}KB free (have ${AVAIL_KB}KB)" >&2
    exit 1
}

WORK=$(mktemp -d /tmp/uv-iso.XXXXXX)
MNT="$WORK/mnt"
TREE="$WORK/iso"
mkdir -p "$MNT" "$TREE"
MD=""
cleanup() {
    [ -n "$MD" ] && umount "$MNT" 2>/dev/null || true
    [ -n "$MD" ] && mdconfig -d -u "$MD" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

# 1. Extract the stock ISO tree.
# (SC2086 fix, review finding L18: $MD is quoted everywhere.)
MD=$(mdconfig -f "$ISO")
mount -t cd9660 /dev/"$MD" "$MNT"
cp -a "$MNT/" "$TREE/"
umount "$MNT"
mdconfig -d -u "$MD"
MD=""

# 2. Inject the overlay (rc.local must be executable).
cp -a "$OVERLAY/." "$TREE/"
if [ -f "$TREE/etc/rc.local" ]; then
    chmod 755 "$TREE/etc/rc.local"
fi
[ -f "$TREE/root/uv-install.script" ] || {
    echo "FATAL: overlay did not provide root/uv-install.script" >&2
    exit 1
}
# Drift guard (review finding H3 follow-up): the installer body embeds a copy
# of the void-healthcheck rc script. Both copies carry the same contract
# version marker; refuse to build an ISO whose embedded copy is stale.
RC_SRC="$OVERLAY/usr-local/etc/rc.d/void-healthcheck"
if [ -f "$RC_SRC" ]; then
    SRC_MARK=$(grep -m1 '^# Contract marker:' "$RC_SRC" || true)
    BODY_MARK=$(grep -m1 '^# Contract marker:' "$TREE/root/uv-install.script" || true)
    [ -n "$SRC_MARK" ] && [ "$SRC_MARK" = "$BODY_MARK" ] || {
        echo "FATAL: embedded void-healthcheck copy in uv-install.script is out of" >&2
        echo "       sync with $RC_SRC (contract marker mismatch)." >&2
        echo "       Re-embed the rc script into the installer body and commit both." >&2
        exit 1
    }
fi

# 3. Build an EFI boot image: FAT32 holding loader.efi as bootx64.efi.
# UNVERIFIED: makefs(8) msdos options and the bootimage cd9660 syntax.
# Cross-check both against makefs(8) and against how /usr/src/release
# builds its cd9660 images (grep -R makefs /usr/src/release).
[ -f "$TREE/boot/loader.efi" ] || {
    echo "FATAL: boot/loader.efi not found in ISO tree" >&2
    exit 1
}
mkdir -p "$WORK/efisrc/efi/boot"
cp "$TREE/boot/loader.efi" "$WORK/efisrc/efi/boot/bootx64.efi"
makefs -t msdos -o fat_type=32 -s 16m "$WORK/efiboot.img" "$WORK/efisrc"

# 4. Rebuild the ISO (UEFI boot only; BIOS boot is out of scope for Stage 1).
# Options verified against release/amd64/mkisoimages.sh (2026-12-16):
#   -o platformid=efi  — writes a UEFI boot catalog entry; WITHOUT it the
#     ISO may not boot under UEFI (review finding M9, verified against the
#     release script which always passes it for bootable amd64 images)
#   -o rockridge       — preserves symlinks (the disc1 tree contains them;
#     mkisoimages.sh passes it for every image)
makefs -t cd9660 \
    -o bootimage="i386;$WORK/efiboot.img" \
    -o no-emul-boot \
    -o platformid=efi \
    -o rockridge \
    -o volume-label=UVSTAGE1 \
    "$OUT" "$TREE"

echo "UV-STAGE1-ISO-DONE: $OUT"
