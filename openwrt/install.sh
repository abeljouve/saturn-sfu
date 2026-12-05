#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
#
# Add the Saturn SFU target to an OpenWrt source tree.
#
# usage: install.sh <openwrt-tree>
#
# Copies target/linux/saturn and the toolchain patches into the tree, then
# applies the patches of patches/ (changes to OpenWrt files) with git apply.
# Running it twice is harmless: already applied patches are skipped.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
tree=${1:?usage: install.sh <openwrt-tree>}
[ -f "$tree/include/target.mk" ] || { echo "not an OpenWrt tree: $tree" >&2; exit 1; }

mkdir -p "$tree/target/linux/saturn"
cp -R "$here/target/linux/saturn/." "$tree/target/linux/saturn/"
cp "$here"/toolchain/gcc/patches-15.x/*.patch "$tree/toolchain/gcc/patches-15.x/"
cp "$here"/toolchain/musl/patches/*.patch "$tree/toolchain/musl/patches/"

for p in "$here"/patches/*.patch; do
	if git -C "$tree" apply --check "$p" 2>/dev/null; then
		git -C "$tree" apply "$p"
		echo "applied $(basename "$p")"
	elif git -C "$tree" apply --check --reverse "$p" 2>/dev/null; then
		echo "already applied $(basename "$p")"
	else
		echo "cannot apply $(basename "$p")" >&2
		exit 1
	fi
done
