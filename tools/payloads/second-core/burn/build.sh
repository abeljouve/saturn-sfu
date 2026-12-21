#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Builds out/burn.elf with GNU binutils for little-endian MIPS.
set -e
cd "$(dirname "$0")"
P=${CROSS_COMPILE:-mipsel-linux-gnu-}
mkdir -p out
${P}as -EL -march=r3000 -mabi=32 -o out/burn.o burn.S
${P}ld -EL -m elf32ltsmip -nostdlib -T burn.ld -o out/burn.elf out/burn.o
