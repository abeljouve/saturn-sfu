#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Assemble the whole-flash images to program onto a cloned chip, from the
# parts built elsewhere in this repository. Every image starts with the same
# bootloader area (BL2 and U-Boot, laid out by `sfu-flash boot-area`); the
# payload that follows it decides what the unit runs.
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
#   ssb.bin           the bootloader area alone (program and reach the U-Boot prompt)
#   flash-uboot.bin   a whole-flash image with the bootloader area only
#   flash-linux.bin   the bootloader area and a bare Linux kernel
#   flash-openwrt.bin the bootloader area and OpenWrt (recovery, and kernel when built)
set -e
here=$(CDPATH= cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")

BL2=${BL2:-$root/bl2/out/bl2.bin}
UBOOT=${UBOOT:-$root/u-boot/out/u-boot.bin}
OPENWRT=${OPENWRT:-$root/openwrt/out}
LINUX=${LINUX:-}
OUT=${OUT:-$PWD/flash-images}

sfu_flash=${SFU_FLASH:-$here/sfu-flash/target/release/sfu-flash}
[ -x "$sfu_flash" ] || sfu_flash="cargo run --quiet --release --manifest-path $here/sfu-flash/Cargo.toml --"

KERNEL_OFF=0x3400000
RECOVERY_OFF=0x4c00000

for f in "$BL2" "$UBOOT"; do
    [ -r "$f" ] || { echo "missing $f; build it first (see the README next to it)" >&2; exit 1; }
done
mkdir -p "$OUT"

echo "bootloader area"
$sfu_flash boot-area --bl2 "$BL2" --uboot "$UBOOT" --out "$OUT/ssb.bin"

echo "U-Boot only"
$sfu_flash flash-image --out "$OUT/flash-uboot.bin" "$OUT/ssb.bin@0"

if [ -n "$LINUX" ] && [ -r "$LINUX" ]; then
    echo "bare Linux"
    $sfu_flash flash-image --out "$OUT/flash-linux.bin" \
        "$OUT/ssb.bin@0" "$LINUX@$KERNEL_OFF"
fi

recovery=$(ls "$OPENWRT"/*-initramfs-fit.itb 2>/dev/null | head -1 || true)
kernel=$(ls "$OPENWRT"/*-kernel-fit.itb 2>/dev/null | head -1 || true)
if [ -n "$recovery" ]; then
    echo "OpenWrt"
    set -- "$OUT/ssb.bin@0" "$recovery@$RECOVERY_OFF"
    [ -n "$kernel" ] && set -- "$@" "$kernel@$KERNEL_OFF"
    $sfu_flash flash-image --out "$OUT/flash-openwrt.bin" "$@"
fi

echo "---"
ls -l "$OUT"/*.bin | awk '{print $5, $NF}'
