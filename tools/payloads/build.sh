#!/bin/sh
# Builds the payloads, checks every image, and runs the tests.
#
#   ./build.sh          build, check, test (simulator and host tests)
#   ./build.sh --qemu   also run sfu-probe under qemu-mipsel (Docker image
#                       with qemu-user named in $QEMU_IMAGE, default qemu-user)
#
# Needs a nightly Rust toolchain with the rust-src component (build-std),
# rust-lld and llvm-objcopy. CARGO=cargo takes the default toolchain instead,
# for one that accepts unstable options (RUSTC_BOOTSTRAP=1).
set -eu
cargo=${CARGO:-cargo +nightly}
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"
out="$here/out"
mkdir -p "$out" "$here/histograms"

cargo_target() {
    # shellcheck disable=SC2086
    (cd onboard && $cargo build --release --features "$1" -Z build-std=core \
        -Zjson-target-spec --target mipsel-taroko-none.json)
}

cargo_target bare
cargo_target user
elf="$here/onboard/target/mipsel-taroko-none/release"
objcopy=$(command -v llvm-objcopy || command -v rust-objcopy)
for b in hello cpuinfo isaprobe dump wdt memwin smpprobe; do
    "$objcopy" -O binary "$elf/$b" "$out/$b.bin"
done
cp "$elf/sfu-probe" "$out/sfu-probe"
# ELF flags as on the binaries of the vendor system: o32, noreorder, MIPS I
# architecture level (the code is MIPS I plus movn/movz, which those
# binaries also contain), so that no kernel check on the level can refuse it.
printf '\001\020\000\000' | dd of="$out/sfu-probe" bs=1 seek=36 conv=notrunc 2>/dev/null

cargo build --release -p sfu-payload-host
host="$here/target/release/sfu-payload"
"$host" isa --out "$here/histograms" \
    "$elf/hello" "$elf/cpuinfo" "$elf/isaprobe" "$elf/dump" "$elf/wdt" "$elf/memwin" "$elf/smpprobe" "$elf/sfu-probe" >/dev/null

cargo test --release -p sfu-payload-common -p sfu-payload-host
SFU_HIST_DIR="$here/histograms" cargo test --release -p taroko-sim

if [ "${1:-}" = "--qemu" ]; then
    img=${QEMU_IMAGE:-qemu-user}
    docker run --rm -v "$out:/w:ro" "$img" sh -c \
        'qemu-mipsel -cpu 4Kc /w/sfu-probe isa --no-mips16' | tee "$out/sfu-probe-isa-qemu-4kc.txt"
fi

echo
"$host" info "$out"/*.bin "$out/sfu-probe"
