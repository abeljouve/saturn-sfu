#!/bin/sh
# Install the compiler drivers: clang under the target name (which loads
# mipsel-taroko-linux-musl.cfg) and the reference GCC wrapper.
set -eu
: "${TAROKO:=/opt/taroko}"
B=$TAROKO/bin
for t in clang clang++; do
  ln -sf clang "$B/mipsel-taroko-linux-musl-$t"
done
install -m 0644 "$TAROKO/cc/mipsel-taroko-linux-musl.cfg" "$B/mipsel-taroko-linux-musl.cfg"
install -m 0755 "$TAROKO/cc/mipsel-taroko-linux-musl-gcc" "$B/mipsel-taroko-linux-musl-gcc"
mkdir -p "$TAROKO/lib"
sed "s|@SYSROOT@|$TAROKO/sysroot-gcc|g" "$TAROKO/cc/taroko-gcc.specs.in" \
  > "$TAROKO/lib/taroko-gcc.specs"
for t in ar ranlib nm objdump objcopy strip readelf size addr2line; do
  ln -sf "llvm-$t" "$B/mipsel-taroko-linux-musl-$t"
done
