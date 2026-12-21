#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Builds out/saturn-second-core.elf with GNU binutils for little-endian MIPS,
# the file name the Linux driver of the second core loads by default.
set -e
cd "$(dirname "$0")"
P=${CROSS_COMPILE:-mipsel-linux-gnu-}
mkdir -p out
${P}as -EL -march=r3000 -mabi=32 -o out/heartbeat.o heartbeat.S
${P}ld -EL -m elf32ltsmip -nostdlib -T heartbeat.ld -o out/saturn-second-core.elf out/heartbeat.o
