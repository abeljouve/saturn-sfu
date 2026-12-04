# On-flash structures of the vendor firmware

This page describes the data found in each partition of the serial NAND. The partition layout itself is in [boot.md](boot.md). `tools/sfu-flash` reads all of these structures.

## Bootloader area (`ssb`)

The partition starts with a protective MBR and a GUID partition table using 512-byte sectors. The table has two entries:

| Entry | Offset | Content |
| --- | --- | --- |
| `fip0` | 0x020000 | Firmware image package |
| `fip1` | 0x100000 | Copy of the same package |

Each entry holds a Trusted Firmware-A firmware image package (FIP): a 16-byte header (name 0xaa640001, serial number, flags), then 40-byte entries (UUID, offset from the header, size, flags) closed by an all-zero UUID. All fields are little-endian.

| Payload | Role |
| --- | --- |
| Trusted Boot Firmware BL2 | Second stage loader |
| Non-Trusted Firmware BL33 | U-Boot |
| Trusted key certificate | Root of the certificate chain |
| Trusted boot firmware certificate | Covers BL2 |
| SoC firmware key certificate, SoC firmware content certificate | Present although the package has no BL31 payload |
| Non-trusted firmware key certificate, non-trusted firmware content certificate | Cover BL33 |

The certificates are X.509, RSA 2048 with SHA-256, as produced by the Trusted Firmware-A certificate tool. Each one is signed with its own subject key, and the chain is consistent with the payloads:

- the trusted key certificate and the trusted boot firmware certificate are signed with the same root key;
- the trusted key certificate carries the two keys that sign the key certificates, and each key certificate carries the key of its content certificate;
- the trusted boot firmware certificate holds the SHA-256 digest of BL2, and the non-trusted firmware content certificate holds the one of BL33;
- the non-volatile counter of every certificate is zero.

BL2 embeds an X.509 parser, and has messages for an authentication failure, for a rejected non-volatile counter and for a root key that is not deployed. None of them is printed during a normal boot. Enforcement itself has not been tested: no modified BL2 or U-Boot has been booted.

BL2 and U-Boot are little-endian MIPS32 code.

## Image bank (`image0`, `image1`)

A bank starts with an image tag. The device tree and the kernel follow at the offsets given by the tag. An erased bank is all 0xFF.

### Signed image tag

All integers are big-endian, offsets are relative to the start of the bank.

| Offset | Size | Field |
| --- | --- | --- |
| 0x000 | 4 | CRC-32 of the bytes from offset 4 to the total size |
| 0x004 | 4 | Magic, 0x8d7c90bc |
| 0x008 | 4 | Version, 0xffff0001 |
| 0x00c | 4 | Total size of the image, tag included |
| 0x010 | 4 | Flags, meaning not determined, zero in the factory image |
| 0x014 | 4 | Device tree offset |
| 0x018 | 4 | Device tree size |
| 0x01c | 4 | Kernel offset |
| 0x020 | 4 | Kernel size |
| 0x024 | 4 | Root filesystem offset |
| 0x028 | 4 | Root filesystem size |
| 0x02c | 32 | Image name |
| 0x04c | 32 | Build user |
| 0x06c | 32 | Build date |
| 0x08c | 512 | Signature |

The header is 0x28c bytes long. Notes:

- The CRC uses the IEEE 802.3 polynomial with the register preset to all ones, and is stored without the usual final inversion.
- The text fields are NUL-terminated and padded with 0xFF. Their last byte is always NUL.
- The bootloader rejects a section whose offset is below the header size or that ends beyond the total size.
- The factory image has an empty root filesystem section: the root filesystem is inside the kernel image.
- The signature length matches RSA 4096. What it covers and where the public key is stored are not determined.

The bootloader binary also holds messages for an unsigned tag variant, protected by a CRC only. No code checking that variant has been found in it, and its layout is not determined.

### Kernel image

The kernel section is a legacy uImage: MIPS, Linux, not compressed, with valid header and data checksums. Two gzip streams are embedded in the kernel:

| Stream | Content |
| --- | --- |
| First | Kernel build configuration |
| Second | Initramfs, a cpio archive in the "new ASCII" format, about 64 MB once decompressed |

The root node of the device tree is `rtk,sheipa`, with the model `Cortina Access Saturn SFU`. The `cortina,saturn-sfu` compatible string belongs to the SoC node. The kernel and the userspace are little-endian.

## Serial data (`fbxserial`)

A packed structure, all integers big-endian.

| Offset | Size | Field |
| --- | --- | --- |
| 0x00 | 4 | CRC-32 of the bytes from offset 4 to the structure length |
| 0x04 | 4 | Magic, 0x2d9521ab |
| 0x08 | 4 | Structure version, 1 |
| 0x0c | 4 | Structure length |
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
| 0x5a | 16 | Bundle, an ASCII string |

This CRC uses the same polynomial with a zero preset and no final inversion.

The bootloader prints these fields on the console as `Serial: <type>-<version>-<manufacturer>-(20)<year>-<week>-<number> / <flags>`, then `Bundle: <bundle>`.

The structure is 2190 bytes long on the reference unit. Apart from the bundle, the part that follows the random data is not decoded. The bootloader checks a signature over the serial data; its location in the structure is not determined.
