#!/bin/sh
# Build the boot images from a patched kernel tree.
#
# Run it in the kernel build image (see Dockerfile), from anywhere:
#
#   docker run --rm -v <kernel tree>:/linux -v <output dir>:/out \
#       -v <this directory>:/saturn saturn-sfu/kernel-build \
#       /saturn/build-images.sh /linux /out [initramfs.cpio.gz]
#
# The kernel tree must be Linux 7.4 with patches/*.patch applied. When an
# initramfs archive is given it is built into the kernel. BUILTIN_DTB names
# the device tree built into the kernel (default f-mdonu05a; for instance
# -e BUILTIN_DTB=f-mdonu05a-uni-10g): it is the one used when the kernel is
# entered with "go".
# CONFIG_FRAGMENT names a configuration fragment merged over the defconfig.
# DTS_DIR names a directory of board files f-mdonu05a*.dts that take the place
# of those of the series in the output, such as those of the OpenWrt target,
# with its flash layout and its serdes settings; FIT_CONFIG then names the
# default configuration of the FIT image.
#
# Output, in the output directory:
#   vmlinux             ELF kernel, for an emulator or a debugger
#   vmlinux.bin         raw kernel, loaded and entered at 0x80010000
#   uImage              the same in a legacy U-Boot image, not signed
#   image.fit           the kernel, compressed, and the device trees in one
#                       FIT image with checksums (see build-fit.sh); its
#                       default configuration is FIT_CONFIG, else
#                       BUILTIN_DTB
#   f-mdonu05a.dtb      device tree of the board, management path
#   f-mdonu05a-uni.dtb  the same with the 10G user port and its SFP cage
#   f-mdonu05a-uni-10g.dtb  the user port forced to 10GBASE-R
#   f-mdonu05a-pon.dtb  the user port and the PON port, listening
#   isacheck.txt        instruction set report of the kernel
#   isacheck-vdso.txt   instruction set report of the vDSO
set -eu

tree=${1:?kernel tree}
out=${2:?output directory}
initramfs=${3:-}

export ARCH=mips CROSS_COMPILE=${CROSS_COMPILE:-mipsel-linux-gnu-}
LOADADDR=0x80010000

cd "$tree"
make cortina_saturn_defconfig
if [ -n "$initramfs" ]; then
	./scripts/config --set-str INITRAMFS_SOURCE "$initramfs"
fi
if [ -n "${BUILTIN_DTB:-}" ]; then
	./scripts/config --set-str CORTINA_SATURN_BUILTIN_DTB_NAME "$BUILTIN_DTB"
fi
if [ -n "${CONFIG_FRAGMENT:-}" ]; then
	./scripts/kconfig/merge_config.sh -m .config "$CONFIG_FRAGMENT"
fi
make olddefconfig
make -j"$(nproc)" vmlinux dtbs

mkdir -p "$out"
cp vmlinux "$out/vmlinux"
if [ -n "${DTS_DIR:-}" ]; then
	for dts in "$DTS_DIR"/f-mdonu05a*.dts; do
		${CROSS_COMPILE}cpp -nostdinc -undef -D__DTS__ \
			-x assembler-with-cpp -I "$DTS_DIR" \
			-I arch/mips/boot/dts -I scripts/dtc/include-prefixes \
			"$dts" |
			scripts/dtc/dtc -q -I dts -O dtb \
				-o "$out/$(basename "$dts" .dts).dtb" -
	done
else
	cp arch/mips/boot/dts/cortina/f-mdonu05a*.dtb "$out/"
fi
${CROSS_COMPILE}objcopy -O binary -R .note -R .comment -S vmlinux \
	"$out/vmlinux.bin"

entry=$(${CROSS_COMPILE}readelf -h vmlinux | awk '/Entry point/ { print $4 }')
mkimage -A mips -O linux -T kernel -C none -a $LOADADDR -e "$entry" \
	-n "Linux $(make -s kernelrelease)" -d "$out/vmlinux.bin" "$out/uImage"

"$(dirname "$0")/build-fit.sh" "$out" \
	"${FIT_CONFIG:-${BUILTIN_DTB:-f-mdonu05a}}"

# The kernel must stay within the instructions the core is known to run, and
# without "sync". The report lists what is left: "wait", which the vendor
# kernel also contains, and coprocessor 0 accesses in code that is never
# reached on this core.
isacheck check --profile kernel --deny sync "$out/vmlinux" \
	> "$out/isacheck.txt" 2>&1 || true
head -n 1 "$out/isacheck.txt"

# The vDSO is built with its own flags and runs in user space: it is checked
# apart, against the user profile. Its cycle counter read ("rdhwr $2") is
# accepted: it belongs to a clock mode the kernel never selects on this core.
isacheck check --profile user --allow 'rdhwr $2' arch/mips/vdso/vdso.so.dbg \
	> "$out/isacheck-vdso.txt" 2>&1 || true
head -n 1 "$out/isacheck-vdso.txt"
ls -l "$out"
