#!/bin/sh
# Build a small test initramfs for the Taroko target: a static busybox, an
# init that brings up the pseudo file systems and opens a shell on the
# console, and the service that keeps the unit on its PON line
# (saturn-line), with the OAM daemon when PROGRAMS gives it and the settings
# of line/, which wait for those of a unit.
#
# Run it in the toolchain image (see ../../toolchain), whose C compiler
# driver produces MIPS II, soft-float, static musl executables that read the
# thread pointer from the Lexra TLPTR register:
#
#   ../../toolchain/run.sh ./build-initramfs.sh
#
# Environment variables:
#   CC        C compiler driver (default: mipsel-taroko-linux-musl-clang)
#   KHDR      exported kernel UAPI headers, if the sysroot of the compiler has
#             none:  make ARCH=mips INSTALL_HDR_PATH=<dir> headers_install
#   STRIP     strip tool (default: llvm-strip)
#   PROGRAMS  directory of oamd and ponctl (see ../README.md), copied to
#             /usr/sbin; without it the service has nothing to run
#   OVERLAY   directory copied over the archive: programs and configuration
#             of an image of one's own
#   OUT       output directory (default: ./out); the busybox sources are
#             downloaded and built there
#
# Output: $OUT/initramfs.cpio.gz and $OUT/busybox.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
: "${CC:=mipsel-taroko-linux-musl-clang}"
: "${OUT:=$here/out}"
: "${STRIP:=llvm-strip}"
mkdir -p "$OUT"

BB=busybox-1.37.0
BB_SHA256=3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4
[ -d "$OUT/$BB" ] || {
	curl -fsSL -o "$OUT/$BB.tar.bz2" "https://sources.openwrt.org/$BB.tar.bz2" ||
		curl -fsSL -o "$OUT/$BB.tar.bz2" "https://busybox.net/downloads/$BB.tar.bz2"
	echo "$BB_SHA256  $OUT/$BB.tar.bz2" | sha256sum -c -
	tar xjf "$OUT/$BB.tar.bz2" -C "$OUT"
}

CFLAGS_EXTRA=
[ -n "${KHDR:-}" ] && CFLAGS_EXTRA="-isystem $KHDR/include"

cd "$OUT/$BB"
make defconfig >/dev/null
set_cfg() {
	sed -i "s/.*CONFIG_$1[ =].*/$2/" .config
}
set_cfg STATIC 'CONFIG_STATIC=y'
set_cfg TC '# CONFIG_TC is not set'
set_cfg SHA1_HWACCEL '# CONFIG_SHA1_HWACCEL is not set'
set_cfg SHA256_HWACCEL '# CONFIG_SHA256_HWACCEL is not set'
yes '' | make oldconfig >/dev/null 2>&1 || true

# busybox declares the pointer to the globals of an applet const and
# assigns it all the same; clang then reads it before the assignment in some
# applets (diff, arping, traceroute, top, httpd among them), which die on a
# null pointer. BB_GLOBAL_CONST empty is the way out libbb.h provides.
make -j"$(nproc)" CC="$CC" HOSTCC=cc STRIP="$STRIP" \
	CONFIG_EXTRA_CFLAGS="$CFLAGS_EXTRA -DBB_GLOBAL_CONST= -Wno-unused-command-line-argument" \
	busybox busybox.links >/dev/null

ir=$(mktemp -d)
mkdir -p "$ir/bin" "$ir/sbin" "$ir/usr/bin" "$ir/usr/sbin" \
	"$ir/dev" "$ir/proc" "$ir/sys" "$ir/tmp" "$ir/etc"
cp busybox "$ir/bin/busybox"
while read -r link; do
	ln -sf /bin/busybox "$ir$link"
done < busybox.links
cp "$here/init" "$ir/init"
chmod +x "$ir/init"
# The line service and its settings, which the init copies to the flash.
cp "$here/saturn-line" "$ir/sbin/saturn-line"
chmod +x "$ir/sbin/saturn-line"
mkdir -p "$ir/etc/saturn/line" "$ir/run" "$ir/var/log"
cp "$here/line/line.conf" "$ir/etc/saturn/line/"
cp "$here/line/router" "$ir/etc/saturn/line/"
chmod +x "$ir/etc/saturn/line/router"
# The example of the daemon, on the port of the unit and without an address.
sed -e 's/^interface = .*/interface = "pon"/' \
	-e 's/^mac = .*/mac = ""/' \
	-e 's/^kind = .*/kind = "kernel"/' \
	-e 's|^laser_hold = .*|laser_hold = "/etc/saturn/line/laser-hold"|' \
	"$here/../../oamd/oamd.example.toml" > "$ir/etc/saturn/line/oamd.toml"
if [ -n "${PROGRAMS:-}" ]; then
	cp "$PROGRAMS/oamd" "$PROGRAMS/ponctl" "$ir/usr/sbin/"
	"$STRIP" "$ir/usr/sbin/oamd" "$ir/usr/sbin/ponctl"
fi
[ -z "${OVERLAY:-}" ] || cp -R "$OVERLAY/." "$ir/"

# Device nodes are created by devtmpfs; the archive is built without root.
# SOURCE_DATE_EPOCH in the environment fixes the dates: the same sources then
# give the same archive.
[ -z "${SOURCE_DATE_EPOCH:-}" ] ||
	find "$ir" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
( cd "$ir" && find . | LC_ALL=C sort |
	cpio -o -H newc -R 0:0 --reproducible 2>/dev/null | gzip -9 -n ) \
	> "$OUT/initramfs.cpio.gz"
cp "$ir/bin/busybox" "$OUT/busybox"
rm -rf "$ir"
echo "wrote $OUT/initramfs.cpio.gz"
