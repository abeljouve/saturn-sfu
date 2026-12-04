# Boot flow of the vendor firmware

Observed on the serial console of the Free F-MDONU05A (115200 8N1).

## Stages

| Stage | Identification | Role |
| --- | --- | --- |
| BL1 | `Secure Boot Firmware - Cortina Access Inc.`, v1.3 (957a6b2) | Reads the straps, sets the clocks, probes the serial NAND and loads BL2 |
| BL2 | v1.3 (1230a14) | DDR3 training and initialisation, then loads U-Boot |
| U-Boot | 2015.04, board `Saturn-ASIC` | Selects an image bank, checks its image tag, boots the kernel |
| Linux | 4.4.198, `saturn-sfu` vendor tree | Runs from an initramfs embedded in the kernel image |

Notes:

- BL1 does not recognise the W25N01GV and falls back to a default serial NAND profile (64-byte OOB, 2048-byte pages, 128 KiB blocks).
- U-Boot runs with its built-in environment and prints no autoboot prompt.
- There are two image banks. An empty bank is rejected with `invalid imagetagrsa magic`, which suggests that the image tag carries an RSA signature. The bootloader area carries a certificate chain covering BL2 and U-Boot (see [flash-format.md](flash-format.md)); that each stage enforces it is likely but not tested.
- The image tag check is done by a `fbxboot` command. It validates a magic number, then a CRC. When no bank is valid, the boot command returns an error and the board restarts: there is no fallback to a command prompt.
- BL1 runs from the boot ROM address range (exception program counter in 0x9fc0xxxx). When it cannot identify the flash it stops on an exception and prints a few SoC registers: `GLOBAL_STRAP`, `GLOBAL_SYSTEM_INTERRUPT`, `GLOBAL_JTAG_TAP_CONTROL`, `GLOBAL_SOFTWARE`, `GLOBAL_SOFTWARE2`, `FLASH_STATUS`, `FLASH_FLASH_INTERRUPT`.
- The kernel is an uncompressed legacy uImage loaded at 0x80010000, booted with a separate flattened device tree.
- The userspace ends on a login prompt on the serial console. An SSH server is started.

## Flash layout

Serial NAND, 128 MiB, partitions passed on the kernel command line:

| Partition | Offset | Size | Access |
| --- | --- | --- | --- |
| `ssb` | 0x0000000 | 4 MiB | read-only |
| `uboot-env` | 0x0400000 | 1 MiB | read-only |
| `image0` | 0x0500000 | 47 MiB | read-only |
| `image1` | 0x3400000 | 47 MiB | read-write |
| `userdata` | 0x6300000 | 20 MiB | read-write |
| `fbxserial` | 0x7700000 | 1 MiB | read-only |

The bad block table sits in the last blocks of the device. The vendor firmware uses the on-die ECC of the flash.

## Flash content of a factory-fresh unit

Nothing on the flash is encrypted. Images are signed. The structures are detailed in [flash-format.md](flash-format.md).

| Partition | Content |
| --- | --- |
| `ssb` | 3 MiB used. A GUID partition table with two entries, each holding the same Trusted Firmware-A firmware image package: BL2, U-Boot and a certificate chain. The BL1 banner is absent, which places BL1 in the SoC boot ROM. |
| `uboot-env` | Blank. U-Boot only uses its built-in environment. |
| `image0` | Signed image tag at the start of the bank, device tree at offset 0x1000, kernel uImage at offset 0x4000. |
| `image1` | Blank. |
| `userdata` | Blank. |
| `fbxserial` | A small signed structure holding the unit serial data. |

### U-Boot

- Built-in environment: `bootcmd=fbxboot`, `bootdelay=1`, static network settings, `active_port=3`.
- The binary contains the usual autoboot prompt, a command prompt and the hush shell, although no countdown is printed on the console.
- The boot command checks the signed image tag. Messages for an unsigned variant, protected by a CRC only, are present in the binary, but no code checking that variant has been found.
- The serial data partition is also checked against a signature.
- A test bed mode exists. What enables it is not determined yet.

### Kernel image

- The root node of the device tree is `rtk,sheipa`. The SoC node is `cortina,saturn-sfu`.
- Kernel arguments come from the device tree: the root filesystem is a RAM disk started with `rdinit=/sbin/init`.
- Two gzip streams are embedded in the kernel image: the kernel build configuration and the initramfs.
