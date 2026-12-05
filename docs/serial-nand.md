# Serial NAND flash

The F-MDONU05A stores everything in one Winbond W25N01GV serial NAND (U1800, marking `W25N01GVZEIR`, WSON-8). This page describes how the chip behaves, what the boot stages expect from it, and what a cloned chip has to reproduce. The partition layout is in [boot.md](boot.md#flash-layout), the structures in [flash-format.md](flash-format.md), the board side (supply, footprint, probing) in [hardware.md](hardware.md#reading-the-flash).

Sources are marked as follows: **datasheet** (Winbond W25N01GV datasheet), **console** (boot console of an unmodified unit), **static** (analysis of the vendor bootloaders and kernel), **dump** (a full data dump of the reference unit, read twice with identical hashes). A raw read with the spare area has not been made yet: everything said here about the spare area of the reference unit is inferred.

> [!CAUTION]
> - Two bits of the chip are one-time programmable: `OTP-L` locks the OTP pages, `SR1-L` freezes the protection register for good. Set with a non-zero block protection, `SR1-L` would leave the chip read-only forever. They are only set by an explicit sequence (OTP mode enabled, bit set, then a Program Execute command without page address); writing the register alone does not burn them.
> - The absolute maximum on any pin is 4.6 V. Some CH341A programmers drive their lines at 5 V: measure before connecting the original chip.
> - Never erase a new chip before a raw read of it: erasing destroys its factory bad block markers.

## Organisation

**datasheet**

| Item | Value |
| --- | --- |
| Page | 2048 data bytes + 64 spare bytes |
| Block | 64 pages, 128 KiB of data |
| Device | 1024 blocks, 128 MiB of data |
| Dump size | 134 217 728 bytes without spare area, 138 412 032 bytes with it |

The spare area of a page has four 16-byte sections, one per 512-byte sector:

| Bytes of a section | Role | Covered by the ECC |
| --- | --- | --- |
| 0-1 | Bad block marker | no |
| 2-3 | User data | no |
| 4-7 | User data | yes |
| 8-15 | ECC parity of the sector and of bytes 4-7 | |

Factory bad blocks (20 at most) are marked by a byte other than `0xFF` at byte 0 of page 0 and at the first spare byte of that page. The chip also has an internal remapping table of 20 links, programmed by a dedicated command; links are permanent. Nothing in the vendor firmware is known to use it.

## On-die ECC

**datasheet**

- The ECC is enabled at power-on (`ECC-E` = 1 in status register 2) and is not reset by the Reset command. Parity is computed when a page is programmed and checked and corrected on read; status register 3 reports corrections and uncorrectable pages.
- With `ECC-E` = 0, a read returns the 2112 raw bytes of a page, parity included, and a program writes the spare area as given.
- The vendor bootloaders and kernel rely on the on-die ECC; they have no software ECC (**static**).

## Read modes and the package variants

The `BUF` bit of status register 2 selects how reads behave (**datasheet**):

| `BUF` | Mode | Column address | Spare area | Page buffer after /CS rises |
| --- | --- | --- | --- | --- |
| 1 | Buffer read | used | readable | kept |
| 0 | Continuous read | ignored: output starts at byte 0 and runs into the next pages | not readable | lost |

Its power-on value depends on the part: 1 on the `xxxIG` parts, 0 on the `xxxIT` parts. The newer datasheet lists a buffer-read-only instruction table for the `xxxR` parts, and the vendor's product brief files the `ZEIR` with them. **Inferred, strong:** on the `W25N01GVZEIR` of this board, `BUF` is fixed at 1.

What the boot stages do with it (**console, static**):

- BL1 and BL2 do not recognise the chip (`chip_id Unknown`) and write `0x10` to status register 2: ECC on, `BUF` = 0. They read it back and print `OTP Status :0x18 != 0x10 ?` when it differs, then carry on. On the reference unit the line appears at every boot, in BL1 and in BL2: the write has no effect, consistent with a fixed `BUF`.
- BL2 then builds a bad block table by reading two bytes at column `0x800` of page 0 of every block of the first 16 MiB, and prints `Bad block @ 0x…` for each marked block, up to 16. The console of the reference unit shows none.
- The upstream Linux driver for these chips forces `BUF` = 1 at initialisation, so a Linux kernel reads a chip correctly whatever the bootloaders left.

**Inferred, strong, not tested:** on a `W25N01GVZEIG`, the write of `0x10` succeeds and the chip switches to continuous read. The read at column `0x800` then returns the first bytes of the page instead of the spare area. On the reference unit every occupied block of the first 16 MiB starts with a byte other than `0xFF` (**dump**), so BL2 would see them as bad, fill its 16-entry table and read the firmware package from the wrong place. A clone on a `ZEIG` is expected not to boot. Use a `W25N01GVZEIR`. On a `ZEIG`, the symptom to watch is the disappearance of the `OTP Status` line followed by `Bad block @` lines; it does no harm to the clone or to the board.

## Bad block table

**console, dump**

- The vendor kernel keeps a bad block table in the data area of the last two blocks: a `Bbt0` copy in block 1023 and a `1tbB` mirror in block 1022, version 1, two bits per block (`11` good, `00` factory bad, other values worn). The console prints `Bad block table found at page 65472, version 0x01`, then `65408`.
- On the reference unit both copies agree and every block is good.
- When the table is found, Linux trusts it and does not scan the markers again: a bad block of a clone that the table does not list would be used. Without a valid table, Linux scans the markers and writes a new table.
- U-Boot carries code that skips marked blocks when reading; whether it uses the markers or a table is not determined.

## What a clone has to reproduce

| Item | Where | Copied by a data image |
| --- | --- | --- |
| Bootloaders, image banks, serial data | Data area | yes |
| Linux bad block table | Data area, blocks 1022 and 1023 | yes |
| ECC parity | Spare area, bytes 8-15 | recomputed by the new chip |
| Factory markers of the original | Spare area | no; the reference unit is believed to have none |
| User bytes of the spare area | Spare area, bytes 2-7 | no; believed unused |
| Read mode behaviour | The chip itself | no: depends on the part variant |

On the reference unit, blocks 0-23, 40-221, 952, 1022 and 1023 hold data (**dump**). A data image (128 MiB) written with the ECC on is enough, provided that:

1. a raw read of the original confirms that its spare area holds parity only, with no factory marker and no user byte;
2. the new chip has no factory bad block among the occupied blocks; a bad block elsewhere has to be added to both copies of the table;
3. the new chip is a `ZEIR`, or a `ZEIG` turns out to boot after all.

## Reading the original

A safe sequence, with the chip off the board on a short, decoupled socket:

1. Check the logic level of the programmer without a chip.
2. Read the identification several times (`EF AA 21`); do nothing else until it is stable. A corrupted command on an unstable bus is the only plausible way to set a one-time bit by accident.
3. Make two raw reads (ECC off, 2112 bytes per page) and compare their hashes. A few scattered bit differences are normal raw read noise on NAND; differences in content mean a wiring problem.
4. Compare the raw read with a read made with the ECC on: only bit errors that the ECC corrects should differ.
5. Put the original away; it is never written.

For a new chip: read its identification, make a raw read without erasing it, note its factory markers, then write the image without an erase (a new chip is already blank) and read it back.

`tools/sfu-flash` has commands for these steps (`nand-info`, `nand-split`, `nand-compare`, `nand-clone`): it reports markers, spare area usage and the bad block table, compares reads, and builds the image to write, refusing a copy that would not be faithful. See [the tools README](../tools/README.md).

### Programmer pitfalls

Seen in the source of SNANDer, a common CH341A programmer tool (**static**, on that source):

- Every start on a Winbond chip writes the status registers and passes briefly through OTP mode with both protection lock bits set; it then leaves OTP mode. Only a further bit and a Program Execute command would burn anything, and the tool sends neither; these writes are volatile.
- Its erase command does not read the factory markers first.
- Its option that skips a failing page shifts every following address, in reads and in writes. It must not be used for a clone.
- Pages that are entirely `0xFF` in the image are not programmed, which leaves a blank page of the chip, spare area included, as it was.
- Raw mode (ECC off) reads and writes 2112 bytes per page, parity and markers included; verification rereads in the same mode.
- The tool has no notion of factory bad blocks, of a bad block table or of the internal remapping table.

## Open questions

- Content of the spare area of the original: to be settled by a raw read.
- Whether `BUF` is really fixed on the `ZEIR`, and how a `ZEIG` behaves at boot.
- How BL1 and BL2 use their bad block table when reading the firmware package.
- Whether U-Boot resets the chip (which would restore the power-on `BUF`) and how it skips bad blocks.
