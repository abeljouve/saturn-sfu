#!/bin/sh
# Build a tiny test initramfs for the Taroko target: a static busybox (mipsel,
# MIPS II, soft-float) plus an init that drops to a shell on the console.
#
# This is only meant to prove that the kernel reaches user space. The busybox
# code and the C library are MIPS II clean; note that the integer/soft-float
# helpers pulled from a stock mips32r2 libgcc are not (they use clz/mul/wsbh).
# A libgcc built for MIPS II removes them; until then the helpers here override
# the integer ones.
#
# Inputs (environment variables):
#   SYSROOT   musl sysroot built for MIPS II soft-float (headers + libc.a + crt*)
#   KHDR      exported kernel UAPI headers:
#               make ARCH=mips INSTALL_HDR_PATH=<dir> headers_install
#   CROSS     cross-compiler prefix (default: mipsel-linux-gnu-)
#   OUT       output directory (default: ./out)
#
# Requires busybox 1.37.0 sources; downloaded if not present next to this
# script. A host C compiler is needed for busybox's build tools.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
: "${CROSS:=mipsel-linux-gnu-}"
: "${OUT:=$here/out}"
: "${SYSROOT:?set SYSROOT to the MIPS II musl sysroot}"
: "${KHDR:?set KHDR to the exported kernel UAPI headers}"
mkdir -p "$OUT"

CC="${CROSS}gcc --sysroot=$SYSROOT -isystem $SYSROOT/include -isystem $KHDR/include \
 -march=mips2 -mabi=32 -EL -msoft-float -mno-branch-likely -mdivide-breaks"

BB=busybox-1.37.0
[ -d "$here/$BB" ] || {
	wget -qO "$here/$BB.tar.bz2" "https://busybox.net/downloads/$BB.tar.bz2"
	tar xjf "$here/$BB.tar.bz2" -C "$here"
}
cd "$here/$BB"
make defconfig >/dev/null
sed -i 's/.*CONFIG_STATIC[ =].*/CONFIG_STATIC=y/' .config
sed -i 's/.*CONFIG_TC[ =].*/# CONFIG_TC is not set/' .config
sed -i 's/.*CONFIG_SHA1_HWACCEL.*/# CONFIG_SHA1_HWACCEL is not set/' .config
sed -i 's/.*CONFIG_SHA256_HWACCEL.*/# CONFIG_SHA256_HWACCEL is not set/' .config
yes '' | make oldconfig >/dev/null 2>&1 || true

$CC -O2 -c "$here/helpers.c" -o /tmp/helpers.o
make -j"$(nproc)" CC="$CC" HOSTCC=gcc \
	CONFIG_EXTRA_LDFLAGS="--sysroot=$SYSROOT -static -Wl,--allow-multiple-definition /tmp/helpers.o"
"${CROSS}strip" busybox

ir=$(mktemp -d)
mkdir -p "$ir/bin" "$ir/dev" "$ir/proc" "$ir/sys"
cp busybox "$ir/bin/busybox"
for a in sh mount umount cat ls echo uname dmesg mkdir ps free; do
	ln -sf busybox "$ir/bin/$a"
done
cp "$here/init" "$ir/init"
chmod +x "$ir/init"
mknod -m 600 "$ir/dev/console" c 5 1
mknod -m 666 "$ir/dev/null" c 1 3
mknod -m 666 "$ir/dev/ttyS0" c 4 64

( cd "$ir" && find . | cpio -o -H newc --owner=0:0 2>/dev/null | gzip -9 ) > "$OUT/initramfs.cpio.gz"
cp busybox "$OUT/busybox"
echo "wrote $OUT/initramfs.cpio.gz"
