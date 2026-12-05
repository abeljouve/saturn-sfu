# On-flash structures of the vendor firmware

This page describes the data found in each partition of the serial NAND. The partition layout itself is in [boot.md](boot.md#flash-layout), what verifies each structure in [secure-boot.md](secure-boot.md). `tools/sfu-flash` reads all of these structures and verifies their signatures.

## Bootloader area (`ssb`)

The partition starts with a protective MBR (`55 AA` at offset `0x1fe`) and a GUID partition table using 512-byte sectors. The table has two entries:

| Entry | Offset | Size | Attributes | Content |
| --- | --- | --- | --- | --- |
| `fip0` | 0x020000 | 0x67e00 | bit 48 set: active | Firmware image package |
| `fip1` | 0x100000 | 0x67e00 | bit 48 clear: standby | Copy of the same package, byte for byte |

Neither the MBR nor the GPT is signed, and BL2 checks no CRC of the GPT. On the serial NAND, BL2 does not read the MBR at all: its driver supplies the `55 AA` signature itself. BL2 walks as many entries as the header announces, without a bound: see [secure-boot.md](secure-boot.md#bl2-partition-table-parser).

Each entry holds a Trusted Firmware-A firmware image package (FIP), `0x67b4f` bytes long on the reference unit: a 16-byte header (name `0xaa640001`, serial number, flags), then 40-byte entries (UUID, offset from the header, size, flags) closed by an all-zero UUID. All fields are little-endian.

| Payload | Size | Role |
| --- | --- | --- |
| Trusted Boot Firmware BL2 | 0x1c200 | Second stage loader |
| Non-Trusted Firmware BL33 | 0x49e84 | U-Boot |
| Trusted key certificate | 0x5ae | Root of the chain that covers U-Boot |
| Trusted boot firmware certificate | 0x37f | Covers BL2 |
| SoC firmware key certificate, SoC firmware content certificate | 0x47a, 0x389 | Present although the package has no BL31 payload |
| Non-trusted firmware key certificate, non-trusted firmware content certificate | 0x48a, 0x399 | Cover BL33 |

The certificates are X.509, RSA 2048 with SHA-256, as produced by the Trusted Firmware-A certificate tool, with the Arm TBBR extensions (`1.3.6.1.4.1.4128.2100.*`). Each one is self-issued and signed with its own subject key; the trust flows through the keys carried in extensions:

- the trusted key certificate and the trusted boot firmware certificate are signed with the same root key;
- the trusted key certificate carries the trusted world and non-trusted world keys, which sign the key certificates, and each key certificate carries the key of its content certificate;
- the trusted boot firmware certificate holds the SHA-256 digest of BL2, and the non-trusted firmware content certificate holds the one of BL33;
- the non-volatile counter of every certificate is zero.

`openssl verify` rejects these certificates because their TBBR extensions are marked critical; each self-signature verifies directly.

BL2 and U-Boot are little-endian MIPS code. BL2 is linked at `0x98055000`, U-Boot at `0x84000000`.

## Image bank (`image0`, `image1`)

A bank starts with an image tag. The device tree and the kernel follow at the offsets given by the tag. An erased bank is all `0xFF`.

| Offset in bank 0 | Content |
| --- | --- |
| 0x0000 | Signed image tag, `0x28c` bytes |
| 0x1000 | Device tree |
| 0x4000 | Kernel uImage |

### Signed image tag

All integers are big-endian, offsets are relative to the start of the bank.

| Offset | Size | Field |
| --- | --- | --- |
| 0x000 | 4 | CRC-32 of the bytes from offset 4 to the total size |
| 0x004 | 4 | Magic, `0x8d7c90bc` |
| 0x008 | 4 | Version, `0xffff0001` |
| 0x00c | 4 | Total size of the image, tag included |
| 0x010 | 4 | Flags, meaning not determined, zero in the factory image |
| 0x014 | 4 | Device tree offset |
| 0x018 | 4 | Device tree size |
| 0x01c | 4 | Kernel offset |
| 0x020 | 4 | Kernel size |
| 0x024 | 4 | Root filesystem offset |
| 0x028 | 4 | Root filesystem size, must be zero |
| 0x02c | 32 | Image name |
| 0x04c | 32 | Build user |
| 0x06c | 32 | Build date |
| 0x08c | 512 | RSA 4096 signature |

Notes:

- The CRC uses the IEEE 802.3 polynomial with the register preset to all ones, and is stored without the usual final inversion. It covers the tag from offset 4, signature included, then the body.
- The signature is RSA 4096, PKCS #1 v1.5 with SHA-256, over the whole image with the CRC field replaced by four zero bytes and the signature field by 512 bytes of `0xFF`. Details and the location of the public key: [secure-boot.md](secure-boot.md#u-boot-and-the-image-tag).
- The text fields are NUL-terminated and padded with `0xFF`. Their last byte is always NUL.
- The total size must not exceed the bank size, `0x2f00000`. A section whose offset is below the header size or that ends beyond the total size is rejected.
- The factory image has an empty root filesystem section: the root filesystem is inside the kernel image.
- The image name is passed to the kernel as `freebox.image_name=`, and the vendor PON software reports it to the OLT as its software version.

#### Unsigned variant

Version `1` of the same tag stops at offset `0x8c`, without the signature. Its fields up to `0x8c` are those of the table above. The U-Boot of this unit holds messages for this variant but does not accept it.

### Kernel image

The kernel section is a legacy uImage: MIPS, Linux, not compressed, load address `0x80010000`, entry point `0x802a2050`, with valid header and data checksums. Two gzip streams are embedded in the kernel:

| Stream | Content |
| --- | --- |
| First | Kernel build configuration |
| Second | Initramfs, a cpio archive in the "new ASCII" format, about 20 MB compressed and 64 MB once decompressed |

The root node of the device tree is `rtk,sheipa`, with the model `Cortina Access Saturn SFU`. The `cortina,saturn-sfu` compatible string belongs to the SoC node. Most `reg` properties hold KSEG1 virtual addresses rather than physical ones (see [soc.md](soc.md#address-map)). The `bootargs` and partitions of the device tree are not used: U-Boot replaces them (see [boot.md](boot.md#bank-selection-fbxboot)).

## Serial data (`fbxserial`)

A fixed header of `0x4e` bytes followed by up to sixteen extension blocks of 132 bytes. All integers are big-endian. The structure is 2190 bytes long (`0x4e + 16 × 132`).

### Header

| Offset | Size | Field |
| --- | --- | --- |
| 0x00 | 4 | CRC-32 of the bytes from offset 4 to the structure length |
| 0x04 | 4 | Magic, `0x2d9521ab` |
| 0x08 | 4 | Structure version, 1; U-Boot rejects 2 and above |
| 0x0c | 4 | Structure length; U-Boot rejects `0x2001` and above |
| 0x10 | 2 | Board type |
| 0x12 | 1 | Board version |
| 0x13 | 1 | Manufacturer, an ASCII letter |
| 0x14 | 2 | Manufacturing year |
| 0x16 | 1 | Manufacturing week |
| 0x17 | 4 | Serial number |
| 0x1b | 4 | Flags |
| 0x1f | 6 | First MAC address |
| 0x25 | 1 | Number of MAC addresses |
| 0x26 | 32 | Random data, all zero on the reference unit |
| 0x46 | 4 | Last modification |
| 0x4a | 4 | Number of extension blocks in use |
| 0x4e | 16 × 132 | Extension blocks |

This CRC uses the same polynomial as the image tag with a zero preset and no final inversion.

### Extension blocks

Each block is a 4-byte type followed by 128 bytes of payload.

| Type | Payload |
| --- | --- |
| 1 | External device: subtype (4 bytes), model (4 bytes), string (64 bytes). Subtype 1 is the bundle; when it is the first block, its string starts at offset `0x5a` of the structure |
| 2, 3, 4, 5 | One quarter each of the 512-byte RSA 4096 signature, concatenated in this order |

The reference unit uses five blocks, types 1 to 5.

### Signature

RSA 4096, PKCS #1 v1.5 with SHA-256, with a key distinct from the image tag key. The digest covers the header (`0x4e` bytes) with the CRC field set to zero, then each extension block that is not a signature block, 132 bytes each. If one of the four signature blocks is missing, U-Boot reports `missing sig for fbxserial info`.

### Console output

The bootloader prints these fields as `Serial: <type>-<version>-<manufacturer>-(20)<year>-<week>-<number> / <flags>`, then `Bundle: <bundle string>`. The vendor init scripts derive the DPoE manufacturer information string from the same fields.
