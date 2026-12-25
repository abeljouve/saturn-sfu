# Tools

A Cargo workspace. `cargo build --release` from this directory builds `sfu-flash`; `-p boot-sim` builds the boot simulator, which needs CMake and a C compiler.

| Path | Content |
| --- | --- |
| [`sfu-flash/`](#sfu-flash) | Flash dumps and flash images |
| [`boot-sim/`](#boot-sim) | Runs the boot ROM and BL2 on a flash image, in emulation |
| `flash-images.sh` | Makes the whole-flash images from the parts ([docs/building.md](../docs/building.md#5-choose-a-flash-image)) |
| `build-part.sh` | The steps of [`../build-all.sh`](../build-all.sh) that run in the container |
| `release-assets.sh`, `release-sbom.sh` | The files of a release, from what `build-all.sh` built: images, bill of materials, sources, digests ([docs/building.md](../docs/building.md#verify-a-release)) |
| [`payloads/`](payloads/README.md) | Bare-metal probes, with their own simulator |

## sfu-flash

Inspects and unpacks a full flash dump of a board running the vendor firmware,
verifies its signatures, and rebuilds a re-signed firmware image package. The
structures it reads are described in [docs/flash-format.md](../docs/flash-format.md).

```
sfu-flash info       [options] <dump>            describe the content of a flash dump
sfu-flash extract    [options] <dump> <out-dir>  describe and unpack a flash dump
sfu-flash dts        <blob>                      print a device tree blob as source
sfu-flash cpio       <archive> <out-dir>         unpack a cpio archive without privileges
sfu-flash uboot-keys <bl33.bin>                  find the RSA public keys embedded in U-Boot
sfu-flash fip-resign <dump-or-fip> --out <fip> [options]
sfu-flash patch-dump <dump> --fip <fip> --out <dump>
sfu-flash nand-info    [geometry] <dump>
sfu-flash nand-split   [geometry] <raw-dump> --data <file> --oob <file>
sfu-flash nand-compare [geometry] [--limit <n>] <dump> <dump>
sfu-flash nand-clone   [geometry] <source> --out <image> [options]
sfu-flash boot-area    --bl2 <file> [--uboot <file>] --out <area>
sfu-flash flash-image  --out <image> <file>@<offset>...
```

Options of `info` and `extract`:

| Option | Effect |
| --- | --- |
| `--mtdparts <spec>` | Partition layout in the kernel `mtdparts` syntax. Defaults to the layout of the F-MDONU05A vendor firmware. |
| `--identity` | Print the serial number and the MAC address of the unit. They are hidden otherwise, so that a report can be shared. |
| `--tag-key <file>` | Public key, PEM or DER `SubjectPublicKeyInfo`, that verifies the image tag signature. Without it the signature is reported but not checked. |
| `--serial-key <file>` | Public key that verifies the serial-data signature. |

The dump is expected to hold the data area only, as read through the on-die ECC
of the flash, without the out-of-band bytes.

`extract` refuses to write into a directory that is not empty. It produces:

| Path | Content |
| --- | --- |
| `report.txt` | The text printed by `info` |
| `partitions/<name>.bin` | Each partition that is not blank |
| `ssb/<package>/` | Payloads of the firmware image package: `bl2.bin`, `bl33.bin` (U-Boot) and the certificates, DER encoded |
| `<bank>/tag.bin` | Image tag |
| `<bank>/devicetree.dtb`, `devicetree.dts` | Device tree, as stored and as source |
| `<bank>/kernel.uImage`, `kernel.bin` | Kernel, with and without its uImage header |
| `<bank>/kernel-config.txt` | Kernel build configuration |
| `<bank>/initramfs.cpio` | Initramfs archive |
| `<bank>/rootfs/`, `rootfs.manifest` | Unpacked initramfs and its manifest |

A package identical to an earlier one is reported and not written again.

The initramfs is unpacked without privileges. Ownership, set-uid bits and device
nodes are not applied to the files: they are listed in the manifest, one
tab-separated line per archive member (type, mode, uid, gid, size, device
numbers, path, link target). Members whose name would lead outside of the output
directory are skipped and reported.

### Verification

`info` and `extract` always verify the certificate chain of trust of each
firmware image package and report it as consistent or not. Every certificate is
self-issued and signed with its own subject key; the trust flows through public
keys carried in extensions, following the Trusted Firmware-A TBBR model:

- the trusted key certificate carries the trusted-world and non-trusted-world
  public keys;
- the SoC and non-trusted key certificates are signed by those world keys and
  carry the public key of their content certificate;
- the content certificates carry the SHA-256 digest of the image they
  authenticate, BL2 and BL33, which is checked against the payloads.

This is an internal-consistency check. A platform can additionally bind the root
key in one-time-programmable memory; where it does, a package signed with a
different root is rejected by the boot ROM regardless of what this reports.

The image tag and the serial data are each signed with RSA-4096, PKCS#1 v1.5,
SHA-256, under a key embedded in U-Boot (a different key for each). `uboot-keys`
finds those keys by their shape — a 512-byte little-endian modulus followed by
its Montgomery R-squared constant — and prints each as a PEM public key, with
the file offset and the `n0inv` Montgomery constant in a comment. Feed the
output back through `--tag-key` and `--serial-key`:

```
sfu-flash uboot-keys ssb/fip0/bl33.bin > keys.txt
sfu-flash info --tag-key tag.pem --serial-key serial.pem <dump>
```

### Re-signing a firmware image package

`fip-resign` rebuilds a package under a fresh root of trust. The whole
certificate chain is regenerated: a split root, with the original trusted boot
firmware certificate next to a new trusted key certificate, would leave two
roots in one package, so the trusted boot branch is regenerated too and simply
carries the SHA-256 digest of the BL2 that is in the package. The BL2 and BL33
payloads are preserved unless replaced.

| Option | Effect |
| --- | --- |
| `--out <fip>` | Where to write the rebuilt package (required). |
| `--bl33 <file>` | Replace the U-Boot payload. Default: keep the original. |
| `--bl2 <file>` | Replace the BL2 payload. Requires `--all`. |
| `--all` | Also re-sign the trusted boot branch (needed to change BL2). |
| `--keys <dir>` | Read the signing keys from this directory, generating and saving any that are missing. Default: generate ephemeral keys that are not saved. |

The input may be a bare package or a full flash dump whose bootloader area holds
a `fip0` entry. Each certificate is produced in the shape of the TF-A
`cert_create` tool: the same fields, extension object identifiers, critical
flags and ordering, with the common name and validity copied from the
certificate being replaced. The anti-rollback counters are forced to zero and a
non-zero counter in the input is refused: an accepted counter above the device
value can burn one-time-programmable bits.

`patch-dump` writes the package to both the `fip0` and `fip1` entries of a copy
of a dump, refusing to proceed if the package does not fit the partition-table
entry.

```
sfu-flash fip-resign dump.bin --out fip.bin --keys keys/
sfu-flash patch-dump dump.bin --fip fip.bin --out dump-resigned.bin
```

### Serial NAND dumps

The `nand-*` commands work page by page on a whole-device dump. Two layouts
are recognised from the size of the file:

- **data only**: the pages one after the other, as read through the on-die ECC
  of the flash (134217728 bytes for a W25N01GV);
- **raw**: each page followed by its spare area, as read with the on-die ECC
  disabled (138412032 bytes for a W25N01GV, 2112 bytes per page).

Geometry options, shared by all of them:

| Option | Effect |
| --- | --- |
| `--page-size <n>` | Data bytes per page. Default 2048. |
| `--oob-size <n>` | Spare bytes per page. Default 64. |
| `--pages-per-block <n>` | Pages per erase block. Default 64. |
| `--oob-layout <winbond\|none>` | Role of the spare bytes. `winbond` (default) reads each 16-byte section as bad-block marker (0-1), user bytes without ECC (2-3), user bytes under ECC (4-7) and ECC parity (8-15). `none` interprets nothing, for chips that keep their parity out of the readable spare area. |

`nand-info` reports the blocks that hold data, the factory bad-block markers
(a byte other than 0xFF at the start of the spare area of the first page of a
block), what the spare areas hold, and the bad block tables that the Linux NAND
layer keeps in the last four blocks: signature `Bbt0` (main) or `1tbB`
(mirror) followed by a version byte, then two bits per block (`11` good, `00`
factory bad, other values worn). It flags disagreements between the two copies
and between the tables and the factory markers.

`nand-split` writes the data areas and the spare areas of a raw dump to two
files.

`nand-compare` compares two dumps of the same device. The data areas are always
compared; the spare areas too when both dumps have them, so a raw read can be
checked against a read through the ECC. Each differing page is listed with the
number of differing bits per 512-byte sector. A page that differs by at most
four bits per sector is reported as bit errors, the kind an on-die ECC
corrects; more than that, or a blank page against a written one, as different
content.

`nand-clone` builds the image to program onto a blank chip of the same type so
that it reads back as the source:

| Option | Effect |
| --- | --- |
| `--out <image>` | Where to write the image (required). |
| `--format data` | Default. Data areas only, to program with the on-die ECC enabled: the chip computes fresh parity. Refused when the source has factory bad blocks or user bytes in its spare areas, which this format cannot carry. |
| `--format raw` | Data and spare areas, to program with the on-die ECC disabled. Every byte is copied, parity and markers included. Needs a raw source. |
| `--ecc-data <dump>` | A read of the same chip through the ECC. Its data replaces that of the raw source on the pages where the two differ by bit errors, so that the image carries no bit error of the raw read; any difference in content is refused. |
| `--target <dump>` | A raw read of the chip to program, taken before it is ever erased: its factory bad blocks are taken into account. |
| `--target-bad <list>` | The same, given as block numbers, for example `12,40-41`. |

A bad block of the target is accepted only where the source is blank, and
never on a block holding a bad block table. When the source has a table in the
data area, the block is added to both copies as factory bad, which only the
`data` format can carry: a raw image would hold a table page whose ECC parity no
longer matches.

Blank pages (all 0xFF, spare area included in the raw format) are left out by
programmers that skip them, so a factory bad block of the target is never
programmed. Erasing the whole chip before programming would also erase its
factory markers: a new chip is already blank and needs no erase.

With SNANDer and a CH341A programmer, for a W25N01GV:

```
snander -d -r raw.bin              # raw read, 2112 bytes per page
snander -r data.bin                # read through the on-die ECC
sfu-flash nand-compare raw.bin data.bin
sfu-flash nand-clone raw.bin --ecc-data data.bin --target blank-raw.bin --out image.bin
snander -w image.bin -v            # data format; add -d for the raw format
```

## boot-sim

Checks that a flash image starts before it is programmed. The boot ROM of the SoC (BL1) runs on the image, from its reset entry: partition table, firmware package, certificates, signatures. The BL2 it loaded then runs from the SRAM as BL1 left it, up to the jump into U-Boot.

```sh
cargo build --release -p boot-sim
target/release/boot-sim --rom bl1.bin flash.bin
```

It prints both consoles, then one line per check, and fails if one does:

- BL1 starts BL2, and BL2 is in the SRAM as it is in the image;
- BL1 writes nothing to the OTP controller and reaches no path that programs a fuse;
- BL2 enters U-Boot, and U-Boot is in the DDR as it is in the image. With `--no-uboot`, for an image that has none, BL2 stops and says so;
- BL2 leaves the OTP bits of the flash chip alone.

The boot ROM is not distributed here. Read it from a unit: 128 KiB at physical `0x1fc00000`, for example with the `dump` program of the [payloads](payloads/README.md) from the U-Boot prompt. The addresses of the functions it replaces belong to one version of the ROM, `v1.3(release):957a6b2`; another one is refused.

| Real | Replaced |
| --- | --- |
| All the code of BL1 but the functions beside; all the code of BL2 | In BL1, the console, the delays, the cache maintenance, and the set-up of the OTP driver and of the flash controller |
| The page reads of BL1, down to the registers | The serial flash controller and a W25N01GV without a bad block |
| | The DDR: plain memory, with the status bits the bring-up waits for |

By default the fuses hold a root key digest that no certificate matches, so the image does not depend on a unit; `--otp` takes the copy read from one (0x3e0 bytes at `0x9807fc00`, once BL1 has run). It says nothing about the DDR settings, the timing or the bad blocks of a chip.
