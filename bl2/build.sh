#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Builds out/bl2.bin (board), out/bl2-emu.bin (DDR assumed present, for
# emulators) and out/bl2-sram.bin (linked at 0x98000000, for a serial loader).
# Needs a nightly Rust toolchain with rust-src, and llvm-objcopy or
# rust-objcopy. CARGO=cargo takes the default toolchain instead, as in the
# toolchain image, where a stable one accepts unstable options.
set -e
cd "$(dirname "$0")"
cargo=${CARGO:-cargo +nightly}
# llvm-objcopy ships with the rustup llvm-tools component, in the toolchain's
# own bin directory, which is not on PATH; fall back to it when neither tool is.
objcopy=$(command -v llvm-objcopy || command -v rust-objcopy || true)
if [ -z "$objcopy" ]; then
    objcopy=$(echo "$(rustc +nightly --print sysroot)"/lib/rustlib/*/bin/llvm-objcopy)
fi
[ -x "$objcopy" ] || {
    echo "llvm-objcopy not found; run: rustup component add llvm-tools" >&2
    exit 1
}
mkdir -p out
build() {
    # shellcheck disable=SC2086
    $cargo build --release -Z build-std=core -Zjson-target-spec \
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
