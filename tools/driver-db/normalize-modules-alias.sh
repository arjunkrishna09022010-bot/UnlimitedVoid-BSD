#!/bin/sh
# normalize-modules-alias.sh — convert a Linux modules.alias file into a
# sorted TSV of device-specific PCI/USB ID -> driver rows.
#
# Part of the UnlimitedVoid driver-ID pipeline (docs/DRIVER-STRATEGY.md,
# Channel B). The output feeds Stage 12 (void-hw), which joins it against
# FreeBSD-side `pciconf -l` / `usbconfig` output to build the hardware
# database.
#
# Licensing stance (docs/DRIVER-STRATEGY.md section 2B): modules.alias is
# generated from GPL-licensed Linux source. Generated tables must stay on the
# operator's machine and must NOT be committed to this BSD-licensed
# repository. Commit only this script and the synthetic fixture used by
# --selftest.
#
# Usage:
#   normalize-modules-alias.sh /path/to/modules.alias [out.tsv]
#   normalize-modules-alias.sh --selftest
#
# Input format (depmod(8) on Linux): lines of the form
#   alias pci:v00008086d0000A0F3sv*sd*bc*sc*i* iwlwifi
#   alias usb:v046DpC52Bd*dc*dsc*dp*ic*isc*ip*in* usbhid
#   alias platform:... name   (many non-PCI/USB modalias families exist)
# Output TSV (sorted, unique, with a leading comment header):
#   #bus	vendor	device	driver
#   pci	8086	A0F3	iwlwifi
#   usb	046D	C52B	usbhid
#
# Only *device-specific* rows are emitted: both the vendor field (v/ p) and
# the device field (d/ p) must be concrete hex values. Rows with wildcard
# vendor (v*) or wildcard device (d*/p*) describe whole families and cannot
# be joined against a machine's device list, so they are skipped.
# Non-PCI/USB alias families (platform:, of:, hid:, ...) are skipped; they
# are recorded in docs/STAGE-03.md as future work for void-hw.

set -eu

# --- prerequisite checks -----------------------------------------------------
for tool in awk sort uniq; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "ERROR: required tool not found: $tool" >&2
        exit 1
    fi
done

die() {
    echo "ERROR: $*" >&2
    exit 1
}

# --- the converter (filter body, reusable by both entry points) ---------------
# Reads modules.alias content on stdin, writes TSV on stdout.
normalize_stdin() {
    awk '
        BEGIN { printf "#bus\tvendor\tdevice\tdriver\n" }
        # Expected input line shape: "alias <modalias-pattern> <module>".
        $1 == "alias" && NF == 3 {
            pattern = $2
            module  = $3

            # PCI: v<vendor> d<device>, 8 hex chars each in modalias encoding
            # (4-digit ID zero-padded to 8 with a "0000" prefix). Concrete hex
            # only; wildcard forms (v*, d*) cannot match this regex.
            # "pci:v00008086d0000A0F3...": vendor = chars 10-13 ("8086"),
            # device = chars 19-22 ("A0F3").
            if (pattern ~ /^pci:v[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F]d[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F]/) {
                vendor = substr(pattern, 10, 4)
                device = substr(pattern, 19, 4)
                printf "pci\t%s\t%s\t%s\n", vendor, device, module
                next
            }
            # USB: v<vendor> p<device>. Unlike PCI, USB modalias IDs are 4
            # hex chars each (e.g. "usb:v046DpC52Bd0100dc..."): vendor =
            # chars 6-9 ("046D"), device = chars 11-14 ("C52B").
            if (pattern ~ /^usb:v[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F]p[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F]/) {
                vendor = substr(pattern, 6, 4)
                device = substr(pattern, 11, 4)
                printf "usb\t%s\t%s\t%s\n", vendor, device, module
                next
            }
            # Everything else (wildcards, platform:, of:, hid:, ...) skipped.
        }
    ' | LC_ALL=C sort | LC_ALL=C uniq
}

# --- selftest ----------------------------------------------------------------
# A tiny SYNTHETIC fixture (no GPL-derived data): covers pci device-specific,
# pci wildcard-vendor (skip), pci wildcard-device (skip), usb device-specific,
# usb wildcard (skip), and two non-PCI/USB families (skip). One duplicate row
# to prove uniq.
selftest() {
    fixture='alias pci:v00008086d0000A0F3sv*sd*bc*sc*i* iwlwifi
alias pci:v000010ECd00008168sv*sd*bc02sc00i00 r8169
alias pci:v*d*sv*sd*bc03sc*i* drm
alias pci:v00008086d*sv*sd*bc*sc*i* igb
alias usb:v046DpC52Bd*dc*dsc*dp*ic*isc*ip*in* usbhid
alias usb:v*p*d*dc*dsc*dp*ic*isc*ip*in* usb-storage
alias platform:x86emu x86emu
alias hid:b0003g*v00001234p0000ABCD hid-generic
alias pci:v00008086d0000A0F3sv*sd*bc*sc*i* iwlwifi'
    expected=$(printf '#bus\tvendor\tdevice\tdriver\npci\t10EC\t8168\tr8169\npci\t8086\tA0F3\tiwlwifi\nusb\t046D\tC52B\tusbhid')

    got=$(printf '%s\n' "$fixture" | normalize_stdin)

    if [ "$got" = "$expected" ]; then
        echo "UV-DRIVER-DB-SELFTEST-OK"
        return 0
    fi
    echo "ERROR: selftest FAILED" >&2
    echo "--- expected ---" >&2
    printf '%s\n' "$expected" >&2
    echo "--- got ---" >&2
    printf '%s\n' "$got" >&2
    return 1
}

# --- entry points -------------------------------------------------------------
case "${1:-}" in
    --selftest|-t)
        selftest
        exit $?
        ;;
    "")
        die "usage: $0 <modules.alias> [out.tsv]  |  $0 --selftest"
        ;;
esac

src="$1"
[ -r "$src" ] || die "input file not readable: $src"
[ -s "$src" ] || die "input file is empty: $src"

if [ $# -ge 2 ]; then
    normalize_stdin < "$src" > "$2"
    rows=$(( $(wc -l < "$2") - 1 ))   # minus the header line
    echo "wrote $2: $rows device-specific PCI/USB rows" >&2
else
    normalize_stdin < "$src"
fi
