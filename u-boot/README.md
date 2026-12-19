# U-Boot on the Cortina Access Saturn SFU (CA8271x)

A port of upstream U-Boot to the Realtek RLX528x "Taroko" core and the Cortina Access "Saturn SFU" platform, with the Free F-MDONU05A as its first board: console, timer, reset, serial NAND, GPIO, I2C, watchdog, an environment in the flash, and a boot command that checks and starts the kernel of [`../linux/`](../linux/README.md) from the flash, with a second copy to fall back on. The code is built from source only.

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
| Cortina UART | The driver of the Cortina Access UART, selectable on this platform, with the compatible string of the SoC; baud count rounded to the nearest value, and the transmitter drained before the count changes |
| Serial flash controller | Every access described from the flash operation: opcode, address bytes, dummy clocks, up to four data bytes, longer data phases as a terminated burst. The serial NAND is identified and read |
| Cortina GPIO | Output levels written (the driver could only set a line, never clear it); four banks behind one node; a pin handed to the GPIO controller in the pin multiplexer when its line is requested |
| Cortina I2C | Registers mapped as device registers (the driver used the mapping meant for memory, which faults on MIPS); a transfer fails when the address is not acknowledged (every address used to answer a probe); compatible string of the SoC |
| Cortina watchdog | Private data allocated (the probe wrote through a null pointer); selectable on this platform; compatible string of the SoC |
| Serial NAND bad block table | With `nand-on-flash-bbt`, the table the vendor firmware keeps in the last four blocks seeds the in-memory one, and those blocks are reserved. Never written |
| Saturn SFU platform | `ARCH_CORTINA_SATURN`, reset through the peripheral watchdog, device tree of the SoC and of the F-MDONU05A with the partitions of its firmware, routing of data lines 2 and 3 of the flash for four-wire reads, default environment, `cortina_saturn-sfu_defconfig` |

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

The image is about 370 KiB. It stays within the instructions the core runs: `isacheck` reports nothing with the `kernel` profile.

### Place in the firmware package

The vendor boot loader is 296 KiB and sits between BL2 and the certificates of the firmware package: an image that is larger does not fit there. The package is a table of contents followed by its images, and BL2 finds its next stage through the table alone: the image goes behind the certificates, at `0x88000` of the flash, and the offset and size of its entry in the table of contents are rewritten. BL2, the certificates and their entries stay where they are. The first package ends where the second one starts, at `0x100000`: 480 KiB are available there.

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

The boot command is `run boot_saturn`. It expects a FIT image ([`../linux/build-fit.sh`](../linux/build-fit.sh)) at the start of the `image1` partition and a second copy 24 MiB further in the same partition:

1. If the rescue line of the board (GPIO 7, low when held) is low, the second copy is tried first.
2. The first copy is read: one page for its header, which gives its size, then the whole image. `bootm` checks the CRC32 and the SHA-256 of the kernel and of the device tree of the configuration, uncompresses the kernel and enters it with the device tree.
3. If the header is not one of a FIT image, or a checksum does not match, the second copy is read and started the same way.

A kernel that passes its checks and then fails to start is not detected: nothing counts the attempts.

| Variable | Default | Role |
| --- | --- | --- |
| `image_part` | `image1` | Partition of both copies |
| `image_off`, `rescue_off` | `0`, `0x1800000` | Place of each copy in the partition |
| `rescue_gpio` | `7` | Line read before the first copy |
| `fit_conf` | empty | Configuration to start, as `#f-mdonu05a-uni`; empty for the default one of the image |
| `loadaddr` | `0x81000000` | Where a copy is read |

The countdown lasts three seconds and stops on the word `saturn`, which gives the prompt `saturn# `. Any other input is ignored: a console input left unconnected cannot stop the boot.

The environment is stored in the `uboot-env` partition (`saveenv`). While that partition is blank, U-Boot says so and uses its built-in defaults.

## Updating the kernel over the serial line

From the prompt, with `image.fit` as [`../linux/build-fit.sh`](../linux/build-fit.sh) makes it (kernel already compressed, padded to a flash page):

```
loadx 0x81000000 3000000
mtd erase image1 0 0x400000
mtd write image1 0x81000000 0 <size of image.fit>
```

and the same at `0x1800000` for the second copy. Writing the second copy first leaves the board able to start at every step.

`loadx` switches the line to the given rate for the transfer (XMODEM-1K) and back. The baud count divides the 125 MHz peripheral clock: 3 Mbaud is 0.8 % off, 2 Mbaud 0.8 %, 1.5 Mbaud 0.4 %, 921600 baud 0.3 %. There is no flow control.

## State

Entered by BL2 from the firmware package of the flash, in place of the vendor boot loader, with a build small enough for that place and a boot command that reads a raw kernel and enters it with `go`:

- from power-on, with nothing sent on the console: BL1, BL2, U-Boot, its countdown, the kernel read from the flash in 3.4 seconds, the shell of the kernel 8.6 seconds after the first line of BL1. Seen on four consecutive cold starts and after a warm reset;
- the registers the vendor boot loader used to set for its Ethernet driver keep their reset values (resets of the network interface and of the transmit DMA, pad drive, PHY reset, MDIO clock), and the kernel runs from there with no error in its log;
- the flash blocks that hold the firmware package were themselves rewritten from U-Boot running in RAM, read back and compared before the board was restarted.

The build of this series, on the board, loaded in RAM by the one above or by itself (`loadx`, then `go 0xa4000000`):

- banner, CPU and memory lines; `time sleep 20` lasts 20 seconds; `reset` restarts the board;
- the countdown stops on the word and gives the prompt;
- the bad block table of the flash is read: the two blocks it lists are the ones the kernel finds;
- `gpio input 7` reads 1 with the rescue button released, and the pin multiplexer shows the pin handed to the GPIO controller;
- `i2c probe` finds the multiplexer at `0x70` on every bus, two devices (`0x59`, `0x5c`) behind its third channel, and nothing behind the channels of the two empty cages;
- the serial NAND is read with four-wire reads: 8 MiB in 2.7 seconds (4.6 seconds on one data line);
- `image.fit` (4 MiB) is received with `loadx` at 3 Mbaud in 20 seconds through a USB adapter and 20 cm of loose wires, with no block sent twice, written at two places of `image1` and read back identical; the same transfer takes 52 seconds at 921600 baud, 35 at 1.5 Mbaud, 28 at 2 Mbaud;
- the boot command reads the image in 1.4 seconds, checks it and starts it: the kernel reaches its shell with the device tree of the configuration (its `/chosen` node carries the properties U-Boot adds) and no error in its log;
- with a first copy that is not a FIT image, the boot command says so, reads the second copy and starts it.

Under emulation only:

- this build entered by BL2 from its place behind the certificates: the unmodified BL2 follows the rewritten table of contents, loads the image and jumps to it, and a model of the platform runs it from there to the shell of the kernel;
- a first copy with one byte changed fails its checksum and the second copy is started; the rescue line held low starts the second copy first; characters other than the word do not stop the countdown;
- the environment saved with `saveenv` and loaded at the next start, with another configuration of the image selected through it;
- a block that only the bad block table lists is skipped by a read that crosses it, and the blocks that hold the table refuse an erase.

Not written or not tried:

- Ethernet;
- starting the watchdog;
- the rescue line with the button of the board actually held;
- counting the attempts: a kernel that passes its checks and then hangs is started again at every power-on;
- four-wire program loads: writes go out on one data line;
- a write to the blocks that hold the bad block table is not refused when it addresses the whole device.
