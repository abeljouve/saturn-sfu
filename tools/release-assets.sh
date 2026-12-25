#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
#
# The files of a release, from an output directory of ../build-all.sh that
# holds every part, the two sets of sources included.
#
# usage: release-assets.sh <version> <build output> <assets directory>
#
# Output, in the assets directory:
#   the images, those of the whole flash compressed
#   saturn-sfu-<version>.cdx.json             software bill of materials, CycloneDX
#   saturn-sfu-<version>-sources.tar          this repository, and the sources of
#                                             the toolchain, of U-Boot and of Linux
#   saturn-sfu-<version>-sources-openwrt.tar  the sources of the OpenWrt images
#   SHA256SUMS                                digests of all the others
#
# Needs git, jq and GNU tar. SOURCE_DATE_EPOCH fixes the dates stored in the
# files; the default is the date of the last commit.
set -eu

here=$(CDPATH='' cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
usage="usage: release-assets.sh <version> <build output> <assets directory>"
version=${1:?$usage} in=${2:?$usage} out=${3:?$usage}
: "${SOURCE_DATE_EPOCH:=$(git -C "$root" log -1 --format=%ct)}"
export SOURCE_DATE_EPOCH
name=saturn-sfu-$version
rm -rf "$out"
mkdir -p "$out"

for f in "$in"/flash-*.bin; do
	gzip -9 -n -c "$f" > "$out/$(basename "$f").gz"
done
cp "$in/ssb-bl2-uboot.bin" "$in/bl2.bin" "$in/bl2-sram.bin" "$in/u-boot.bin" \
	"$in/linux.fit" "$out/"
for f in initramfs-fit.itb kernel-fit.itb squashfs-factory.ubi \
	squashfs-sysupgrade.bin; do
	cp "$in"/openwrt/openwrt-*-"$f" "$out/"
done
cp "$in"/openwrt/openwrt-*.manifest "$out/"

"$here/release-sbom.sh" "$version" "$in" "$out" > "$out/$name.cdx.json"

# pack <archive> <directory>: a tar archive that depends on the files only.
pack() {
	tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 \
		--numeric-owner --mode=u=rwX,go=rX \
		--transform="s,^\.,$(basename "$1" .tar)," -C "$2" -cf "$1" .
}
git -C "$root" archive --format=tar.gz --prefix="$name/" \
	-o "$(CDPATH='' cd "$in" && pwd)/sources/$name.tar.gz" HEAD
pack "$out/$name-sources.tar" "$in/sources"
pack "$out/$name-sources-openwrt.tar" "$in/openwrt-sources"

(cd "$out" && sha256sum -- * > SHA256SUMS.new && mv SHA256SUMS.new SHA256SUMS)
ls -l "$out"
