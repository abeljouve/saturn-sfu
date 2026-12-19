#!/bin/sh
# Wrap the kernel and the device trees of an output directory of
# build-images.sh in one FIT image.
#
#   build-fit.sh <output dir> [default configuration]
#
# The kernel is gzip-compressed and every image carries a CRC32 and a SHA-256
# that the boot loader checks before it starts anything. There is one
# configuration per device tree, named after it; the default one is
# f-mdonu05a unless another is named. The boot loader passes the device tree
# of the configuration to the kernel, which then ignores its built-in one.
#
# Output, in the output directory:
#   image.its   source of the image
#   image.fit   the image, padded to a flash page (2048 bytes)
#
# SOURCE_DATE_EPOCH in the environment fixes the date stored in the image.
set -eu

out=${1:?output directory}
default=${2:-f-mdonu05a}
cross=${CROSS_COMPILE:-mipsel-linux-gnu-}
LOADADDR=0x80010000

cd "$out"
[ -f "$default.dtb" ] || { echo "no $default.dtb in $out" >&2; exit 1; }
entry=$(${cross}readelf -h vmlinux | awk '/Entry point/ { print $4 }')
gzip -9 -n -c vmlinux.bin > vmlinux.bin.gz

{
	cat <<ITS
/dts-v1/;

/ {
	description = "Linux for the Cortina Access Saturn SFU";
	#address-cells = <1>;

	images {
		kernel {
			description = "Linux";
			data = /incbin/("vmlinux.bin.gz");
			type = "kernel";
			arch = "mips";
			os = "linux";
			compression = "gzip";
			load = <$LOADADDR>;
			entry = <$entry>;
			hash-1 { algo = "crc32"; };
			hash-2 { algo = "sha256"; };
		};
ITS
	for dtb in f-mdonu05a*.dtb; do
		name=${dtb%.dtb}
		cat <<ITS

		fdt-$name {
			description = "$name";
			data = /incbin/("$dtb");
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
	for dtb in f-mdonu05a*.dtb; do
		name=${dtb%.dtb}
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
} > image.its

mkimage -f image.its image.fit > /dev/null
rm vmlinux.bin.gz

# A flash page write takes whole pages
size=$(wc -c < image.fit)
pad=$(( (2048 - size % 2048) % 2048 ))
if [ "$pad" -ne 0 ]; then
	head -c "$pad" /dev/zero | tr '\0' '\377' >> image.fit
fi
ls -l image.fit
