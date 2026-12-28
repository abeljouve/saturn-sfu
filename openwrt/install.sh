#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
#
# Add the Saturn SFU target to an OpenWrt source tree.
#
# usage: install.sh <openwrt-tree>
#
# Copies target/linux/saturn, the generic kernel files for Linux 7.4, the
# toolchain patches, package/oamd, package/luci-app-pon and package/latency
# into the tree, puts the sources of ../oamd in package/oamd/src and those of
# ../linux/files and ../linux/patches in target/linux/saturn, as files-7.4
# and patches-7.4, then applies the patches of patches/
# (changes to OpenWrt files) with git apply. Running it twice is harmless:
# already applied patches are skipped.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
kernel=$here/../linux
tree=${1:?usage: install.sh <openwrt-tree>}
[ -f "$tree/include/target.mk" ] || { echo "not an OpenWrt tree: $tree" >&2; exit 1; }
[ -d "$kernel/files" ] || { echo "no kernel sources in $kernel" >&2; exit 1; }

mkdir -p "$tree/target/linux/saturn"
cp -R "$here/target/linux/saturn/." "$tree/target/linux/saturn/"
cp -R "$here/target/linux/generic/." "$tree/target/linux/generic/"
cp "$here"/toolchain/gcc/patches-15.x/*.patch "$tree/toolchain/gcc/patches-15.x/"
cp "$here"/toolchain/musl/patches/*.patch "$tree/toolchain/musl/patches/"

# The generic kernel configuration of 7.4 is the one OpenWrt keeps for 6.18;
# config-7.4 of the target holds every difference, new 7.4 symbols included.
cp "$tree/target/linux/generic/config-6.18" "$tree/target/linux/generic/config-7.4"

# The oamd package, with the sources of the daemon in its src/ directory,
# without the build directory of the Cargo workspace.
rm -rf "$tree/package/oamd"
cp -R "$here/package/oamd" "$tree/package/oamd"
mkdir -p "$tree/package/oamd/src"
for f in "$here"/../oamd/*; do
	[ "$(basename "$f")" = target ] || cp -R "$f" "$tree/package/oamd/src/"
done

# The LuCI pages of the PON line service.
rm -rf "$tree/package/luci-app-pon"
cp -R "$here/package/luci-app-pon" "$tree/package/luci-app-pon"

# The history of the round-trip times.
rm -rf "$tree/package/latency"
cp -R "$here/package/latency" "$tree/package/latency"

# What the kernel gets, unchanged: OpenWrt copies the files into its tree, then
# applies the patches after the generic ones.
for part in files patches; do
	rm -rf "$tree/target/linux/saturn/$part-7.4"
	cp -R "$kernel/$part" "$tree/target/linux/saturn/$part-7.4"
done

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
