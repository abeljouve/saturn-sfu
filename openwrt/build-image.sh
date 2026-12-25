#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
#
# Build the OpenWrt images of the F-MDONU05A from this repository.
#
# usage: build-image.sh <output directory>
#
# Needs Docker, about 25 GB in the volume and a network access for the
# sources of OpenWrt. The tree lives in the Docker volume $VOLUME, so a
# second run builds only what changed. The versions of the sources are
# fixed: openwrt.rev for OpenWrt, feeds.conf for its feeds, config.seed for
# the selection of packages, all in recipe/.
#
#   VOLUME=name    Docker volume of the tree (saturn-openwrt)
#   IMAGE=name     Docker image of the build host (saturn-openwrt-build)
#   JOBS=n         parallel jobs (all the processors)
#   OFFLINE=1      no network: the sources are in the volume already
set -eu

here=$(cd "$(dirname "$0")" && pwd)
out=${1:?usage: build-image.sh <output directory>}
volume=${VOLUME:-saturn-openwrt}
image=${IMAGE:-saturn-openwrt-build}
mkdir -p "$out"
out=$(cd "$out" && pwd)

docker image inspect "$image" > /dev/null 2>&1 ||
	docker build -t "$image" "$here"
if ! docker volume inspect "$volume" > /dev/null 2>&1; then
	docker volume create "$volume" > /dev/null
	docker run --rm --user root -v "$volume":/build "$image" \
		chown builder: /build
fi
# The sources are read-only for the container; the images come out through a
# pipe, whatever the user of the container is on this host.
docker run --rm ${OFFLINE:+--network none} -e JOBS="${JOBS:-}" \
	-e OFFLINE="${OFFLINE:-}" -v "$volume":/build \
	-v "$(dirname "$here")":/saturn:ro "$image" \
	sh /saturn/openwrt/recipe/container.sh
docker run --rm --network none -v "$volume":/build:ro "$image" \
	tar -C /build/openwrt/bin/targets/saturn/generic -cf - . |
	tar -C "$out" -xf -
ls -l "$out"
