#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
#
# One part of ../build-all.sh, in the kernel build image: this repository on
# /saturn, read-only, the output directory on /out, read-only, and the volume
# on /build. The result goes to /build/result/<part>.
set -eu

part=${1:?usage: build-part.sh <part>}
result=/build/result/$part
rm -rf "$result"
mkdir -p "$result" /build/dl

# The banners name neither the machine nor the user of the build.
export KBUILD_BUILD_USER=saturn KBUILD_BUILD_HOST=saturn-sfu
KBUILD_BUILD_TIMESTAMP=$(date -u -d "@$SOURCE_DATE_EPOCH")
export KBUILD_BUILD_TIMESTAMP

# fetch <file> <sha256> <url>...: the first address that has the file.
fetch() {
	file=/build/dl/$1 sum=$2
	shift 2
	for url; do
		if echo "$sum  $file" | sha256sum -c --status 2>/dev/null; then
			return
		fi
		curl -fsSL --connect-timeout 20 -o "$file" "$url" || true
	done
	echo "$sum  $file" | sha256sum -c -
}

# unpacked <tree> <archive>: a fresh tree each time, so that what is removed
# from this repository leaves it too.
unpacked() {
	rm -rf "$1"
	mkdir -p "$1"
	tar -C "$1" --strip-components=1 -xf "$2"
}

case $part in
bl2)
	rm -rf /build/bl2
	mkdir /build/bl2
	tar -C /saturn/bl2 --exclude=./target --exclude=./out -cf - . |
		tar -C /build/bl2 -xf -
	CARGO=cargo /build/bl2/build.sh
	cp /build/bl2/out/bl2.bin /build/bl2/out/bl2-sram.bin "$result/"
	;;
u-boot)
	fetch u-boot-2026.10.tar.bz2 3f856da3cbbc93af51ff95fde18588a348b4a26723b01d9841e999d988481015 \
		https://sources.openwrt.org/u-boot-2026.10.tar.bz2 \
		https://ftp.denx.de/pub/u-boot/u-boot-2026.10.tar.bz2
	unpacked /build/u-boot /build/dl/u-boot-2026.10.tar.bz2
	for p in /saturn/u-boot/patches/*.patch; do
		patch -d /build/u-boot -p1 -s --no-backup-if-mismatch < "$p"
	done
	rm -rf /build/u-boot-out
	mkdir /build/u-boot-out
	/saturn/u-boot/build.sh /build/u-boot /build/u-boot-out
	cp /build/u-boot-out/u-boot.bin "$result/"
	;;
linux)
	version=/saturn/openwrt/target/linux/generic/kernel-7.4
	sum=$(sed -n 's/^LINUX_KERNEL_HASH-7.4 = //p' "$version")
	fetch linux-7.4.tar.xz "$sum" \
		https://cdn.kernel.org/pub/linux/kernel/v7.x/linux-7.4.tar.xz
	unpacked /build/linux /build/dl/linux-7.4.tar.xz
	/saturn/linux/apply.sh /build/linux
	make -C /build/linux -s ARCH=mips INSTALL_HDR_PATH=/build/headers \
		headers_install
	# The OAM daemon and its control tool, as linux/README.md builds them.
	rm -rf /build/oamd
	mkdir /build/oamd
	tar -C /saturn/oamd --exclude=./target -cf - . | tar -C /build/oamd -xf -
	target=mipsel-taroko-linux-musl
	(cd /build/oamd && CARGO_TARGET_DIR=/build/oamd-target \
		cargo build --release --locked -p oamd --bins --example ponctl \
		--target /opt/taroko/rust/targets/$target.json \
		-Zbuild-std=std,panic_abort -Zjson-target-spec)
	rm -rf /build/programs
	mkdir /build/programs
	cp /build/oamd-target/$target/release/oamd \
		/build/oamd-target/$target/release/examples/ponctl /build/programs/
	KHDR=/build/headers OUT=/build/initramfs PROGRAMS=/build/programs \
		/saturn/linux/initramfs/build-initramfs.sh
	rm -rf /build/linux-out
	# The board files of the OpenWrt target: its flash layout, which U-Boot
	# reads, and the serdes settings of the fast ports.
	DTS_DIR=/saturn/openwrt/target/linux/saturn/dts \
		FIT_CONFIG=f-mdonu05a-pon-line \
		/saturn/linux/build-images.sh /build/linux /build/linux-out \
		/build/initramfs/initramfs.cpio.gz
	cp /build/linux-out/image.fit "$result/linux.fit"
	;;
flash)
	CARGO_TARGET_DIR=/build/tools cargo build --release --locked \
		--manifest-path /saturn/tools/Cargo.toml
	SFU_FLASH=/build/tools/release/sfu-flash BL2=/out/bl2.bin \
		UBOOT=/out/u-boot.bin LINUX=/out/linux.fit OPENWRT=/out/openwrt \
		OUT="$result" /saturn/tools/flash-images.sh
	;;
sources)
	# What the parts above took from the network, for the release of the
	# images: the archives, the crates, and the library of Rust, which
	# rustup installs as sources.
	mkdir -p "$result/sources/crates"
	cp /build/dl/* /build/initramfs/busybox-*.tar.bz2 "$result/sources/"
	cargo fetch --locked --manifest-path /saturn/oamd/Cargo.toml
	cp "$CARGO_HOME"/registry/cache/*/*.crate "$result/sources/crates/"
	rust=$(rustc --version | cut -d' ' -f2)
	tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 \
		--numeric-owner -C "$(rustc --print sysroot)/lib/rustlib/src/rust" \
		-cJf "$result/sources/rust-library-$rust.tar.xz" library
	;;
*)
	echo "unknown part: $part" >&2
	exit 2
	;;
esac
