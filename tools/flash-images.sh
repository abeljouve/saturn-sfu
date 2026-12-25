#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Assemble the whole-flash images to program onto a cloned chip, from the
# parts built elsewhere in this repository. The bootloader area is laid out by
# `sfu-flash boot-area`; the payload that follows it decides what the unit
# runs.
#
# Program any of these onto a CLONE, never onto the original chip. The flash
# offsets are those of the OpenWrt layout, documented in ../openwrt/README.md.
#
# Inputs, through the environment or the defaults below:
#   BL2      BL2 binary            (bl2/out/bl2.bin,    see ../bl2)
#   UBOOT    U-Boot binary         (u-boot/out/u-boot.bin, see ../u-boot)
#   OPENWRT  directory of the OpenWrt images (see ../openwrt)
#   LINUX    a bare Linux FIT image, optional (see ../linux)
#   OUT      output directory      (./flash-images)
#
# Produces, for each payload available:
#   flash-bl2.bin                BL2 alone: DDR bring-up and serial loader
#   flash-bl2-uboot.bin          and U-Boot: its prompt
#   flash-bl2-uboot-linux.bin    and a bare Linux, twice: the copy U-Boot
#                                starts and the one it falls back on
#   flash-bl2-uboot-openwrt.bin  and the OpenWrt recovery system, which U-Boot
#                                starts and which installs the rest
#   ssb-bl2-uboot.bin            the bootloader area alone, 4 MiB
set -eu
here=$(CDPATH='' cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")

BL2=${BL2:-$root/bl2/out/bl2.bin}
UBOOT=${UBOOT:-$root/u-boot/out/u-boot.bin}
OPENWRT=${OPENWRT:-$root/openwrt/out}
LINUX=${LINUX:-}
OUT=${OUT:-$PWD/flash-images}

sfu_flash() {
	if [ -n "${SFU_FLASH:-}" ]; then
		"$SFU_FLASH" "$@"
	else
		cargo run --quiet --release --manifest-path "$here/Cargo.toml" \
			-p sfu-flash -- "$@"
	fi
}

KERNEL_OFF=0x3400000
RECOVERY_OFF=0x4c00000

for f in "$BL2" "$UBOOT"; do
	[ -r "$f" ] || { echo "missing $f; build it first (see the README next to it)" >&2; exit 1; }
done
mkdir -p "$OUT"
area=$(mktemp)
trap 'rm -f "$area"' EXIT

sfu_flash boot-area --bl2 "$BL2" --out "$area"
sfu_flash flash-image --out "$OUT/flash-bl2.bin" "$area@0"

ssb=$OUT/ssb-bl2-uboot.bin
sfu_flash boot-area --bl2 "$BL2" --uboot "$UBOOT" --out "$ssb"
sfu_flash flash-image --out "$OUT/flash-bl2-uboot.bin" "$ssb@0"

if [ -n "$LINUX" ]; then
	sfu_flash flash-image --out "$OUT/flash-bl2-uboot-linux.bin" \
		"$ssb@0" "$LINUX@$KERNEL_OFF" "$LINUX@$RECOVERY_OFF"
fi

# The kernel partition stays blank: U-Boot then starts the recovery system at
# once. A kernel there without the root file system that goes with it, which
# only sysupgrade installs, would cost three watchdog periods first.
for recovery in "$OPENWRT"/*-initramfs-fit.itb; do
	[ -r "$recovery" ] || continue
	sfu_flash flash-image --out "$OUT/flash-bl2-uboot-openwrt.bin" \
		"$ssb@0" "$recovery@$RECOVERY_OFF"
done

ls -l "$OUT"
