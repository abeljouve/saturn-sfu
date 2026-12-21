#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
#
# Wrap a raw kernel and the device trees of the board in one FIT image, laid
# out as build-fit.sh of the kernel series lays out its images: the kernel
# gzip-compressed, every image with a CRC32 and a SHA-256, one configuration
# per device tree, named after it. The boot loader of the board starts one
# with "bootm 0x81000000#<configuration>".
#
# usage: saturn-fit.sh <raw kernel> <ELF kernel> <output> <load address>
#                      <version> <default configuration> <name>:<dtb>...
#
# The boot loader of the board reads the image at 0x81000000 and
# uncompresses the kernel at the load address: the raw kernel, built-in
# initramfs included, has to end below the image. The output is padded to a
# flash page (2048 bytes).
set -eu

kernel=$1 elf=$2 out=$3 load=$4 version=$5 default=$6
shift 6
cross=${CROSS:?CROSS names the cross toolchain prefix}

image_addr=0x81000000
room=$((image_addr - load))
size=$(wc -c < "$kernel")
if [ "$size" -gt "$room" ]; then
	echo "kernel of $size bytes does not fit below $image_addr" \
		"($room bytes from $load)" >&2
	exit 1
fi

entry=$(${cross}readelf -h "$elf" | awk '/Entry point/ { print $4 }')
work=$out.fit
rm -rf "$work"
mkdir -p "$work"
gzip -9 -n -c "$kernel" > "$work/kernel.gz"

found=
for spec in "$@"; do
	[ "${spec%%:*}" = "$default" ] && found=1
done
[ -n "$found" ] || { echo "no device tree $default" >&2; exit 1; }

{
	cat <<ITS
/dts-v1/;

/ {
	description = "OpenWrt for the Cortina Access Saturn SFU";
	#address-cells = <1>;

	images {
		kernel {
			description = "OpenWrt Linux-$version";
			data = /incbin/("kernel.gz");
			type = "kernel";
			arch = "mips";
			os = "linux";
			compression = "gzip";
			load = <$load>;
			entry = <$entry>;
			hash-1 { algo = "crc32"; };
			hash-2 { algo = "sha256"; };
		};
ITS
	for spec in "$@"; do
		name=${spec%%:*}
		cp "${spec#*:}" "$work/$name.dtb"
		cat <<ITS

		fdt-$name {
			description = "$name";
			data = /incbin/("$name.dtb");
			type = "flat_dt";
			arch = "mips";
			compression = "none";
			hash-1 { algo = "crc32"; };
			hash-2 { algo = "sha256"; };
		};
ITS
	done
	cat <<ITS
	};

	configurations {
		default = "$default";
ITS
	for spec in "$@"; do
		name=${spec%%:*}
		cat <<ITS

		$name {
			description = "$name";
			kernel = "kernel";
			fdt = "fdt-$name";
		};
ITS
	done
	cat <<ITS
	};
};
ITS
} > "$work/image.its"

(cd "$work" && mkimage -f image.its image.fit > /dev/null)

size=$(wc -c < "$work/image.fit")
pad=$(( (2048 - size % 2048) % 2048 ))
cp "$work/image.fit" "$out"
if [ "$pad" -ne 0 ]; then
	head -c "$pad" /dev/zero | tr '\0' '\377' >> "$out"
fi
rm -rf "$work"
