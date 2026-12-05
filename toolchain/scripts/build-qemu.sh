#!/bin/sh
# Build qemu-mipsel (user mode only) with the Taroko CPU model patch.
set -eu
: "${TAROKO:=/opt/taroko}"
JOBS=${JOBS:-$(nproc)}

mkdir -p /build && cd /build
tar xf /src/qemu.tar.xz
cd qemu-*/
for p in /patches/qemu/*.patch; do
  echo "applying $p"
  patch -p1 --forward < "$p"
done
./configure --target-list=mipsel-linux-user --disable-system --disable-tools \
  --disable-docs --disable-plugins --disable-werror --prefix="$TAROKO"
make -j"$JOBS"
install -D -m 0755 build/qemu-mipsel "$TAROKO/bin/qemu-mipsel"
grep -q Taroko-rdhwr "$TAROKO/bin/qemu-mipsel"
cd / && rm -rf /build
