# U-Boot on the Cortina Access Saturn SFU (CA8271x)

A port of upstream U-Boot to the Realtek RLX528x "Taroko" core and the Cortina Access "Saturn SFU" platform, with the Free F-MDONU05A as its first board: console, timer, reset, serial NAND, and a boot command that starts the kernel of [`../linux/`](../linux/README.md) from the flash. The code is built from source only.

U-Boot is the third stage of the boot chain ([docs/boot.md](../docs/boot.md)): BL2 trains the DDR, sets the clocks and the console, then loads the image it finds in the firmware package and enters it at `0x84000000`. This port takes that place. What BL2 checks before it does so is in [docs/secure-boot.md](../docs/secure-boot.md).

## Layout

| Path | Content |
| --- | --- |
| `patches/` | The series, as `git format-patch` against U-Boot v2026.10 |
| `build.sh` | Builds U-Boot in the kernel build image of [`../linux/`](../linux/README.md) |

## The series

Apply `patches/*.patch` in order onto the `v2026.10` tag (`git am patches/*.patch`).

| Patch | Content |
| --- | --- |
| MIPS: Taroko CPU | `CPU_TAROKO`: MIPS II code without branch likely or conditional traps; a start-up path with an R3000 style `Status` register that masks the Lexra interrupts and leaves the caches coherent; cache functions through coprocessor 0 register 20 and the Hit operations; exception vectors at the bottom of KSEG0 |
| Cortina UART | The driver of the Cortina Access UART, selectable on this platform, with the compatible string of the SoC |
| Serial flash controller | Every access described from the flash operation: opcode, address bytes, dummy clocks, up to four data bytes, longer data phases as a terminated burst. The serial NAND is identified and read |
| Saturn SFU platform | `ARCH_CORTINA_SATURN`, reset through the peripheral watchdog, device tree of the SoC and of the F-MDONU05A with the partitions of its firmware, `cortina_saturn-sfu_defconfig` |

The upstream tree has no other core of this kind: its MIPS support starts at MIPS32, with `Config` registers to size the caches, an `EBase` register and `eret`. None of that exists here ([docs/cpu.md](../docs/cpu.md)).

## Build

The [kernel build image](../linux/README.md#build) has what the build needs.

```sh
docker run --rm -v <U-Boot tree>:/u-boot -v <output>:/out -v "$PWD":/saturn \
    saturn-sfu/kernel-build /saturn/build.sh /u-boot /out
```

| Output | Use |
| --- | --- |
| `u-boot` | ELF image, for an emulator or a debugger |
| `u-boot.bin` | Raw image with its device tree, loaded and entered at `0x84000000` |
| `isacheck.txt` | Instruction set report |

The image is about 285 KiB, smaller than the vendor boot loader it replaces in the firmware package. It stays within the instructions the core runs: `isacheck` reports nothing with the `kernel` profile.

## Start-up

- U-Boot is linked at `0x84000000` and relocates itself to the top of the 256 MiB of RAM. The memory size comes from the device tree: BL2 has trained the DDR.
- The first instructions set `Status` to kernel mode with interrupts off, mask the eight Lexra interrupts, then continue in the uncached segment to write the data cache back and invalidate both caches, and only then return to the cached segment. The image runs whatever the previous stage left in the caches, with one exception below.
- The CP0 counter is the time base, at the CPU clock (666 MHz).
- Exceptions print the registers and stop.

### Loaded in RAM by another boot loader

A U-Boot that already runs can load this one at `0x84000000` and start it. Enter it through the uncached alias:

```
loadx 0x84000000
go 0xa4000000
```

The vendor boot loader itself ran at `0x84000000` before it relocated, and its `go` does no cache maintenance: the instruction cache still holds lines of its own start-up code for these addresses. Entered at `0x84000000`, the new image executes those stale lines and ends in an address error. The uncached entry reaches the cache invalidation first.

## Boot command

```
mtd read image1 0x80010000 0 0xa00000; go 0x80010000
```

The raw kernel image sits at the start of the `image1` partition and carries its own device tree. A key during the three seconds of the countdown gives the prompt `saturn# `. The environment is the built-in one; nothing is read from or written to the flash for it.

## State

Run on the board, loaded in RAM by the vendor boot loader:

- banner, CPU and memory lines, prompt, commands;
- `time sleep 20` lasts 20 seconds;
- `reset` restarts the board;
- the serial NAND is identified (W25N01GV), 8 MiB are read from `image1` in 4.6 seconds on one data line, and their CRC is the one of the image written there;
- the boot command starts the kernel from the flash, which reaches its shell;
- a kernel received with `loadx` (XMODEM-1K at 921600 baud, 8 MiB in 100 seconds) is written to `image1` with `mtd erase` and `mtd write`, reads back identical, and the board starts from it after a power cycle. A block written then erased elsewhere in the partition reads back blank, and the neighbouring blocks and the first block of the flash are unchanged.

Under emulation only:

- U-Boot entered by BL2 as the image of the firmware package, in place of the vendor boot loader. The unmodified BL2 loads it and jumps to it, and a model of the platform runs it from there to the shell of the kernel.

Not written or not tried:

- Ethernet, GPIO, I2C, a watchdog driver, an environment stored in the flash;
- the bad block table the vendor firmware keeps in the last blocks: U-Boot only knows the block markers;
- dual and quad accesses, and the pin function they need for data lines 2 and 3;
- handing a device tree to the kernel (`bootm`).
