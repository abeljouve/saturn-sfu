#!/bin/sh
# Build U-Boot from a patched tree.
#
# Run it in the kernel build image (see ../linux/Dockerfile), from anywhere:
#
#   docker run --rm -v <U-Boot tree>:/u-boot -v <output dir>:/out \
#       -v <this directory>:/saturn saturn-sfu/kernel-build \
#       /saturn/build.sh /u-boot /out
#
# The tree must be the upstream release named in README.md with
# patches/*.patch applied. SOURCE_DATE_EPOCH in the environment fixes the
# build date printed in the banner.
#
# Output, in the output directory:
#   u-boot          ELF image, for an emulator or a debugger
#   u-boot.bin      raw image with its device tree, loaded and entered at
#                   0x84000000
#   isacheck.txt    instruction set report
set -eu

tree=${1:?U-Boot tree}
out=${2:?output directory}
build=$out/build
cross=${CROSS_COMPILE:-mipsel-linux-gnu-}

make -C "$tree" -s O="$build" CROSS_COMPILE="$cross" cortina_saturn-sfu_defconfig
make -C "$tree" -s O="$build" CROSS_COMPILE="$cross" -j"$(nproc)"

cp "$build/u-boot" "$build/u-boot.bin" "$out/"
isacheck check --profile kernel "$out/u-boot" | tee "$out/isacheck.txt"
ls -l "$out/u-boot.bin"
