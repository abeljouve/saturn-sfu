#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
#
# The part of build-image.sh that runs in the container: this repository on
# /saturn, read-only, and the volume of the tree on /build.
set -eu

conf=/saturn/openwrt/recipe
tree=/build/openwrt
rev=$(cat "$conf/openwrt.rev")

[ -d "$tree/.git" ] ||
	git clone https://git.openwrt.org/openwrt/openwrt.git "$tree"
cd "$tree"
# Back to the sources of OpenWrt, keeping what is built and downloaded, so
# that a file or a patch removed from the repository leaves the tree too.
git cat-file -e "$rev^{commit}" 2>/dev/null || git fetch origin
git checkout -q --force "$rev"
git clean -q -fd package target toolchain include tools
sh /saturn/openwrt/install.sh .

cp "$conf/feeds.conf" feeds.conf
if [ -n "${OFFLINE:-}" ]; then
	./scripts/feeds update -i packages luci
else
	./scripts/feeds update packages luci
fi
./scripts/feeds install luci fping collectd rrdtool1 luci-app-statistics
cp "$conf/config.seed" .config
make defconfig
rm -rf bin/targets
# The kernel tree is prepared once: start it again so that a changed series,
# configuration or device tree is taken.
[ ! -d build_dir ] || make target/linux/clean
make -j"${JOBS:-$(nproc)}" || make -j1 V=s
