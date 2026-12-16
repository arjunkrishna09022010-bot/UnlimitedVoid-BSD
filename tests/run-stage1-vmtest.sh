#!/bin/sh
# Stage 1 VM test driver (host side).
# Boots the injected Stage 1 ISO in QEMU/OVMF, waits for the unattended
# install to finish, then hands over to tests/stage1-vmtest.exp for the
# boot-environment rollback round trip. Run on the FreeBSD build host.
# Usage: UV_ISO=/path/to/uv-stage1.iso ./run-stage1-vmtest.sh

set -eu

for t in qemu-system-x86_64 expect truncate df mktemp; do
    command -v "$t" >/dev/null 2>&1 || {
        echo "FATAL: tool missing: $t (qemu and expect are ports/packages)" >&2
        exit 1
    }
done

: "${UV_ISO:?FATAL: set UV_ISO to the injected ISO path}"
[ -f "$UV_ISO" ] || { echo "FATAL: ISO not found: $UV_ISO" >&2; exit 1; }

: "${UV_DISK:=$PWD/uv-stage1-disk.raw}"
: "${UV_DISK_SIZE:=8G}"
: "${UV_RAM_MB:=2048}"
: "${UV_QEMU_ACCEL:=}"            # e.g. kvm on a host with /dev/vmm; empty = TCG
: "${OVMF_FIRMWARE:=/usr/local/share/ovmf/OVMF.fd}"
# UNVERIFIED: OVMF firmware install path varies by package version
# (emulators/ovmf). Check the package message and override OVMF_FIRMWARE
# if needed.
[ -f "$OVMF_FIRMWARE" ] || {
    echo "FATAL: OVMF firmware not found at $OVMF_FIRMWARE" >&2
    echo "       install the ovmf package and set OVMF_FIRMWARE" >&2
    exit 1
}

# Fresh disk unless the caller explicitly wants to reuse one.
if [ -f "$UV_DISK" ] && [ "${UV_KEEP_DISK:-NO}" != "YES" ]; then
    echo "Removing stale disk $UV_DISK (set UV_KEEP_DISK=YES to reuse)"
    rm -f "$UV_DISK"
fi
if [ ! -f "$UV_DISK" ]; then
    truncate -s "$UV_DISK_SIZE" "$UV_DISK"
fi

# Free-space sanity for the disk image (review finding L18: DISK_KB used to
# be computed and never checked — the promised check did not exist). The
# image is sparse, but the installed system plus ISO cache still need real
# space; require the full image size as the worst case.
DISK_KB=$(df -k "$PWD" | awk 'NR==2 {print $4}')
DISK_SIZE_KB=$(case "$UV_DISK_SIZE" in \
    *[Gg]) echo $(( ${UV_DISK_SIZE%[Gg]} * 1024 * 1024 )) ;; \
    *[Mm]) echo $(( ${UV_DISK_SIZE%[Mm]} * 1024 )) ;; \
    *[Kk]) echo $(( ${UV_DISK_SIZE%[Kk]} )) ;; \
    *) echo "$UV_DISK_SIZE" ;; \
esac)
if [ "$DISK_KB" -lt "$DISK_SIZE_KB" ]; then
    echo "FATAL: only ${DISK_KB}KB free in $PWD but the disk image needs " \
         "${DISK_SIZE_KB}KB ($UV_DISK_SIZE). Free space or shrink UV_DISK_SIZE." >&2
    exit 1
fi
echo "Using: ISO=$UV_ISO DISK=$UV_DISK ($UV_DISK_SIZE) RAM=${UV_RAM_MB}MB"
echo "Accelerator: ${UV_QEMU_ACCEL:-TCG (slow; set UV_QEMU_ACCEL=kvm if available)}"

export UV_ISO UV_DISK OVMF_FIRMWARE UV_RAM_MB UV_QEMU_ACCEL
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
exec expect "$SCRIPT_DIR/stage1-vmtest.exp"
