#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Builds out/bl2.bin (board), out/bl2-emu.bin (DDR assumed present, for
# emulators) and out/bl2-sram.bin (linked at 0x98000000, for a serial loader). Needs a nightly Rust toolchain with rust-src, and llvm-objcopy
# or rust-objcopy.
set -e
cd "$(dirname "$0")"
objcopy=$(command -v llvm-objcopy || command -v rust-objcopy)
mkdir -p out
build() {
    cargo +nightly build --release -Z build-std=core -Zjson-target-spec \
        --target mipsel-taroko-none.json --target-dir "target/$1" $2
    "$objcopy" -O binary "target/$1/mipsel-taroko-none/release/bl2" "out/$1.bin"
}
build bl2
build bl2-emu "--features assume-ddr"
build bl2-sram "--features sram-load"
for f in out/bl2.bin out/bl2-emu.bin out/bl2-sram.bin; do
    size=$(wc -c < "$f")
    # The boot ROM loads at most 0x20000 bytes at 0x98055000.
    [ "$size" -le 131072 ] || { echo "$f: $size bytes, too large" >&2; exit 1; }
    echo "$f: $size bytes"
done
