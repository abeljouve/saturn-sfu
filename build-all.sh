#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
#
# Build every image of this repository from nothing, in Docker.
#
# usage: build-all.sh <output directory> [part...]
#
# Parts, all of them by default, in this order:
#   toolchain  the Docker images of the build
#   bl2        the second boot stage
#   u-boot     the boot loader
#   linux      the kernel with a small initramfs, as a FIT image
#   openwrt    the OpenWrt images
#   flash      the whole-flash images, from the parts above
#
# Two more, on request, after the parts they are about: the sources a release
# of the images comes with.
#   sources          those of the toolchain, of U-Boot and of Linux
#   openwrt-sources  those of OpenWrt
#
# Needs Docker and a network access for the sources, which are checked
# against the digests written here and in the scripts called. The trees live
# in the Docker volume $VOLUME and that of openwrt/build-image.sh, about
# 40 GB together: the file system of the host does not matter.
#
#   VOLUME=name   Docker volume of the U-Boot and kernel trees (saturn-build)
#
# SOURCE_DATE_EPOCH fixes the dates stored in the images; the default is the
# date of the last commit.
set -eu

here=$(CDPATH='' cd "$(dirname "$0")" && pwd)
usage="usage: build-all.sh <output directory> [part...]"
out=${1:?$usage}
shift
[ $# -gt 0 ] || set -- toolchain bl2 u-boot linux openwrt flash
volume=${VOLUME:-saturn-build}
image=saturn-sfu/kernel-build
: "${SOURCE_DATE_EPOCH:=$(git -C "$here" log -1 --format=%ct 2>/dev/null || echo 1767225600)}"
mkdir -p "$out"
out=$(CDPATH='' cd "$out" && pwd)

# Run a part of tools/build-part.sh in the build image: this repository read-only on
# /saturn, the volume on /build. The results come out through a pipe, so that
# they belong to the caller.
in_container() {
	docker run --rm -v "$volume":/build -v "$here":/saturn:ro \
		-v "$out":/out:ro -e SOURCE_DATE_EPOCH="$SOURCE_DATE_EPOCH" \
		"$image" sh /saturn/tools/build-part.sh "$1"
	docker run --rm --network none -v "$volume":/build:ro "$image" \
		tar -C "/build/result/$1" -cf - . | tar -C "$out" -xf -
}

for part; do
	echo "== $part"
	case $part in
	toolchain)
		"$here/toolchain/build.sh"
		docker build -t "$image" "$here/linux"
		;;
	bl2 | u-boot | linux | flash) in_container "$part" ;;
	openwrt)
		rm -rf "$out/openwrt"
		"$here/openwrt/build-image.sh" "$out/openwrt"
		;;
	sources)
		rm -rf "$out/sources"
		in_container sources
		docker build --target sources --output "$out/sources" \
			"$here/toolchain"
		;;
	openwrt-sources)
		rm -rf "$out/openwrt-sources"
		"$here/openwrt/build-image.sh" --sources "$out/openwrt-sources"
		;;
	*)
		echo "$usage" >&2
		exit 2
		;;
	esac
done
