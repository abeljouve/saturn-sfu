#!/bin/sh
# Build the two images run by the second core and check their instruction set.
#
#   ./build.sh [target-dir]
#
# Needs a nightly Rust toolchain with rust-src and llvm-objcopy. With the path
# of isacheck in $ISACHECK, both images are checked against the kernel profile.
# Output: out/stub.bin and out/probe.bin.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
target=${1:-"$here/target"}
objcopy=$(command -v llvm-objcopy || echo /opt/homebrew/opt/llvm/bin/llvm-objcopy)
(cd "$here" && CARGO_TARGET_DIR="$target" cargo +nightly build --release \
    -Z build-std=core -Zjson-target-spec --target mipsel-taroko-none.json)
elf="$target/mipsel-taroko-none/release"
mkdir -p "$here/out"
for b in stub probe; do
    "$objcopy" -O binary "$elf/$b" "$here/out/$b.bin"
done
if [ -n "${ISACHECK:-}" ]; then
    "$ISACHECK" check --profile kernel "$elf/stub" "$elf/probe"
fi
shasum -a 256 "$here/out/stub.bin" "$here/out/probe.bin"
