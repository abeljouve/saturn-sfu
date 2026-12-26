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

- Docker: every part is built in a container.
- `sfu-flash` ([tools/README.md](../tools/README.md)) for the dumps: a stable Rust toolchain on the host, `cargo build --release` in `tools/`.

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

```sh
./build-all.sh <output directory>
```

builds everything from nothing: the toolchain, BL2, U-Boot, the kernel, OpenWrt, then the flash images of the next step. It needs a network access for the sources, whose digests are fixed in the scripts, and about 40 GB in Docker volumes. Parts can be named to build only those: `./build-all.sh <output directory> bl2 u-boot flash`. Two more, `sources` and `openwrt-sources`, gather the sources the images were built from.

| Output | Content |
| --- | --- |
| `flash-bl2.bin`, `flash-bl2-uboot.bin`, `flash-bl2-uboot-linux.bin`, `flash-bl2-uboot-openwrt.bin` | Whole-flash images, see [step 5](#5-choose-a-flash-image) |
| `ssb-bl2-uboot.bin` | The bootloader area alone, 4 MiB |
| `bl2.bin`, `bl2-sram.bin`, `u-boot.bin`, `linux.fit` | The parts |
| `openwrt/` | The OpenWrt images, with their package list and digests |

The images of the [releases](https://github.com/abeljouve/saturn-sfu/releases) are built the same way, by [`images.yml`](../.github/workflows/images.yml) on the runners of GitHub: [verifying them](#verify-a-release).

Each part can also be built on its own, for work on it:

| Part | How | Output |
| --- | --- | --- |
| Toolchain | [toolchain/README.md](../toolchain/README.md) builds the Docker image | `saturn-sfu/taroko-toolchain` |
| BL2 | `bl2/build.sh` ([bl2/README.md](../bl2/README.md)) | `bl2/out/bl2.bin` |
| U-Boot | `u-boot/build.sh` ([u-boot/README.md](../u-boot/README.md)) | `u-boot.bin` |
| Linux | `linux/build-images.sh` ([linux/README.md](../linux/README.md)) | `image.fit` and the device trees |
| OpenWrt | `openwrt/build-image.sh` ([openwrt/README.md](../openwrt/README.md)) | the `*-fit.itb` and `*-sysupgrade.bin` images |

The OpenWrt build carries the kernel of the `linux/` series, so for an
OpenWrt firmware only the OpenWrt build and BL2 and U-Boot are needed.

### Verify a release

Every file of a release built by the workflow has a SHA-256 digest, a signed attestation of the run and of the commit that built it, and is described by a software bill of materials. With the files in the current directory:

```sh
sha256sum -c --ignore-missing SHA256SUMS
gh attestation verify flash-bl2-uboot-openwrt.bin.gz --repo abeljouve/saturn-sfu \
    --signer-workflow abeljouve/saturn-sfu/.github/workflows/images.yml
gh attestation verify flash-bl2-uboot-openwrt.bin.gz --repo abeljouve/saturn-sfu \
    --predicate-type https://cyclonedx.org/bom
```

The first command finds a damaged download. The second proves that the file is what the workflow built from this repository, and prints the tag; the third, that the bill of materials is the one of this file. `gh` is the [GitHub CLI](https://cli.github.com).

The boot loaders and `linux.fit` come out the same, byte for byte, of a second build of the commit on the same kind of machine. The OpenWrt images differ by the key that signs their packages, drawn at each build, whose public half they carry.

| File | Content |
| --- | --- |
| `saturn-sfu-<version>.cdx.json` | Bill of materials, CycloneDX: the images with their digests, what each is made from, versions, licences, digests of the sources |
| `saturn-sfu-<version>-sources.tar` | The sources: this repository, U-Boot, Linux, BusyBox, the toolchain and its libraries, the Rust crates |
| `saturn-sfu-<version>-sources-openwrt.tar` | The sources of the OpenWrt images: OpenWrt, its feeds, every archive they download |

## 5. Choose a flash image

Each image fills the flash (128 MiB, data area) and starts from power-on on the free boot chain. They only differ by where they stop:

| Image | What the unit runs |
| --- | --- |
| `flash-bl2.bin` | The boot ROM, then BL2: it brings the DDR up, reports that there is no U-Boot and stops. Its [serial loader](../bl2/README.md#serial-loader) takes programs for the SRAM |
| `flash-bl2-uboot.bin` | The same, then U-Boot. With no system in the flash it ends at its prompt |
| `flash-bl2-uboot-linux.bin` | The same, then the kernel of [`linux/`](../linux/README.md) with a small system in RAM: a shell on the console, the OAM daemon and the service of the PON line, whose settings are kept in the flash. Two copies: U-Boot falls back on the second |
| `flash-bl2-uboot-openwrt.bin` | The same, then OpenWrt, installed: the web interface, the PON line, the packages of this repository, and the recovery system that U-Boot falls back on |

[`tools/flash-images.sh`](../tools/flash-images.sh) makes them from the parts. By hand, and for any other combination:

```sh
sfu-flash boot-area --bl2 bl2.bin --uboot u-boot.bin --out ssb.bin
sfu-flash flash-image --out flash.bin \
    ssb.bin@0 \
    openwrt-saturn-generic-freebox_f-mdonu05a-squashfs-factory.ubi@0x500000 \
    openwrt-saturn-generic-freebox_f-mdonu05a-kernel-fit.itb@0x3400000 \
    openwrt-saturn-generic-freebox_f-mdonu05a-initramfs-fit.itb@0x4c00000
```

The bootloader area (`ssb`) holds the partition table that starts the unsigned BL2, with BL2 and U-Boot inside. U-Boot looks for a system at `0x3400000`, then at `0x4c00000`: the offsets of the OpenWrt flash layout ([openwrt/README.md](../openwrt/README.md#flash)).

[`boot-sim`](../tools/README.md#boot-sim) runs an image in emulation up to U-Boot, with the boot ROM read from a unit: use it before programming an image made from modified parts.

Program the image onto the clone with the ECC of the chip enabled ([tools/README.md](../tools/README.md), `data` format), refit it, and connect the console. An image does not know the bad blocks of the chip: every block it fills must be good on the clone. `sfu-flash nand-info` lists the bad blocks of a raw read. The images carry no `fbxserial` and no bad block table: U-Boot and the kernel then use the markers of the chip.

## 6. First boot

- From the U-Boot prompt (`saturn# `, the countdown stops on the word
  `saturn`), a kernel can be loaded over the serial line and started, without
  writing the flash ([u-boot/README.md](../u-boot/README.md#updating-the-kernel-over-the-serial-line)).
- `flash-bl2-uboot-openwrt.bin` starts OpenWrt from the flash. The first boot
  formats the overlay: leave it the time to finish. The unit answers at
  `192.168.1.1` on the user port, over HTTP and HTTPS, without a password: set
  one before connecting it to a network.
- On a unit that already runs another system of this repository, OpenWrt can
  also be installed from its recovery system started in RAM
  ([openwrt/README.md](../openwrt/README.md#first-installation-to-the-flash)).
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
  daemon and its service. Both images transmit once they have the address of
  the unit, and only then: it is the one value the service waits for. The
  identity the OLT expects and the addressing of the line are proper to a
  subscriber, and are not in this repository.

On OpenWrt, everything is in the web interface:

1. *Network → PON line → Settings*: the MAC address the line knows, then the
   attributes the OLT reads (serial number, model, versions), whose shipped
   values are placeholders. *Save & Apply* starts the registration. On a line
   of Free these are the values of the Freebox: [free-line.md](free-line.md)
   gives them one by one;
2. *Network → Interfaces*: `wan6` is there already, DHCPv6 on the VLAN 836 of
   the PON port, brought up by the service. What the line needs for IPv4 is
   added next to it ([openwrt/README.md](../openwrt/README.md#pon-line));
3. *Network → PON line → Status* shows the registration, the light received
   and sent, and the state of the WAN.

On the bare Linux, the same settings are files of `/etc/saturn/line`, kept in
the flash ([linux/README.md](../linux/README.md#settings-of-a-line)): set the
address in `oamd.toml`, then `saturn-line start`.

A PON is shared with other subscribers. Register only the unit of your own
line, with no other equipment answering with the same identity, and read
[how the driver keeps the transmitter in its grants](../linux/README.md#pon-port).
The restraint on the optical module when nothing drives it was measured on one
unit ([Before a fibre](../linux/README.md#before-a-fibre)): check it on yours
with an optical power meter.
