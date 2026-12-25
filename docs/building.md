<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# Building and installing a free firmware

The thread from a stock unit to a free Linux or OpenWrt running on it. Each
step links to the document that covers it in full. Everything is built from
source; no vendor binary is distributed or needed.

The chain of trust of this board checks the kernel, so a free firmware cannot
be signed for it. It runs instead through two defects of the boot ROM
([secure-boot.md](secure-boot.md)), which need a **cloned flash chip prepared
off the board**. The original chip is never written: keep the unit bootable
and keep a dump.

## 1. What is needed

Hardware:

- A TTL 3.3 V USB serial adapter for the console ([hardware.md](hardware.md#connectors-and-test-points) for the pinout).
- A SPI NAND programmer and a way to hold the chip off the board. A CH347 reads at about 7 MB/s; a socket on short, decoupled wires works ([serial-nand.md](serial-nand.md#reading-the-original)).
- A spare `W25N01GVZEIR`. The variants whose `BUF` bit is writable do not boot; the marking is not enough ([serial-nand.md](serial-nand.md)).
- Hot air to remove and refit the chip ([serial-nand.md](serial-nand.md#reading-the-original)).

Software, all from this repository:

- Docker, for the build images.
- A nightly Rust toolchain with `rust-src`, for BL2 only ([bl2/README.md](../bl2/README.md)).

## 2. Read and understand the original chip

1. Remove the chip and read it twice, data area and spare area, until two
   reads agree ([serial-nand.md](serial-nand.md#reading-the-original)).
2. Inspect the dump and unpack it with
   [`sfu-flash`](../tools/README.md): `sfu-flash info <dump>` shows the
   layout and checks the signatures, `sfu-flash extract <dump> <dir>` unpacks
   it. The on-flash structures are in [flash-format.md](flash-format.md).
3. Keep `fbxserial`: it holds the serial number and the MAC addresses of the
   unit, and the free firmware does not recreate it. `sfu-flash info
   --identity` prints them.

## 3. Prepare a clone chip

`sfu-flash nand-clone` turns a dump into an image for a blank chip, taking
its factory bad blocks into account ([serial-nand.md](serial-nand.md#what-a-clone-has-to-reproduce)
and the `nand-clone` options in [tools/README.md](../tools/README.md)). The
clone is what every following step is programmed onto. Program the original
image onto it first, check that the unit boots the vendor firmware from the
clone, then go on.

## 4. Build the parts

| Part | How | Output |
| --- | --- | --- |
| Toolchain | [toolchain/README.md](../toolchain/README.md) builds the Docker image | `saturn-sfu/taroko-toolchain` |
| BL2 | `bl2/build.sh` ([bl2/README.md](../bl2/README.md)) | `bl2/out/bl2.bin` |
| U-Boot | `u-boot/build.sh` ([u-boot/README.md](../u-boot/README.md)) | `u-boot.bin` |
| Linux | `linux/build-images.sh` ([linux/README.md](../linux/README.md)) | `image.fit` and the device trees |
| OpenWrt | `openwrt/build-image.sh` ([openwrt/README.md](../openwrt/README.md)) | the `*-fit.itb` and `*-sysupgrade.bin` images |

The OpenWrt build carries the kernel of the `linux/` series, so for an
OpenWrt firmware only the OpenWrt build and BL2 and U-Boot are needed.

## 5. Assemble the bootloader area and a flash image

The bootloader area (`ssb`) holds the partition table that starts the
unsigned BL2, with BL2 and U-Boot inside:

```sh
sfu-flash boot-area --bl2 bl2/out/bl2.bin --uboot u-boot.bin --out ssb.bin
```

Lay the area and the system image out in a whole-flash image, each at its
flash offset. The offsets are those of the OpenWrt flash layout
([openwrt/README.md](../openwrt/README.md#flash)):

```sh
# OpenWrt: the bootloader area, and the recovery system that installs the rest
sfu-flash flash-image --out flash.bin \
    ssb.bin@0 \
    openwrt-saturn-generic-freebox_f-mdonu05a-initramfs-fit.itb@0x4c00000
```

For a bare Linux instead of OpenWrt, place the FIT image of the kernel series
at the `kernel` offset `0x3400000` and start it from the U-Boot prompt. Any
combination is possible: the bootloader area alone, with the kernel of
`linux/`, or with OpenWrt.

[`tools/flash-images.sh`](../tools/flash-images.sh) does all of this at once
from the parts built above, and writes every configuration (the bootloader
area alone, with a bare Linux, with OpenWrt) side by side.

Program the image onto the clone, refit it, and connect the console.

## 6. First boot

- From the U-Boot prompt (`saturn# `, the countdown stops on the word
  `saturn`), a kernel can be loaded over the serial line and started, without
  writing the flash ([u-boot/README.md](../u-boot/README.md#updating-the-kernel-over-the-serial-line)).
- For OpenWrt, the recovery system started from RAM installs the rest to the
  flash ([openwrt/README.md](../openwrt/README.md#first-installation-to-the-flash)).
- U-Boot starts a recovery system after three unconfirmed starts or when
  `SW800` is held at power-on, so a bad image never leaves the unit dead.

## 7. The analog settings and the line

Two kinds of board settings are needed for the fast ports and for the PON
line. Neither is a secret of the unit: they are the same on every board.

- **Serdes settings** of the user port and of the PON port are in the device
  trees of the OpenWrt target and are built into the image
  ([openwrt/README.md](../openwrt/README.md#serdes-settings)). Without them the
  10G port and the PON port have no signal.
- **The PON line** (registration, the WAN, the router) is driven by the OAM
  daemon and its service, configured through `/etc/config/pon` and the web
  interface ([openwrt/README.md](../openwrt/README.md#pon-line)). The identity
  the OLT expects (station address) and the addressing of the line are the
  only values proper to a subscriber; they are not in this repository.

> [!CAUTION]
> A PON is shared. The image of this repository does not transmit by default.
> Before a unit transmits on a live fibre, read [the PON line](../openwrt/README.md#pon-line) and check with an optical power meter that the module stays dark until the daemon arms it.
