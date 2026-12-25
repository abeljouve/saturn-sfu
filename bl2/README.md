# Second boot stage

`bl2` replaces the vendor second stage of the boot chain ([boot.md](../docs/boot.md)).
The boot ROM loads it at `0x98055000` in the on-chip SRAM and enters it there
([secure-boot.md](../docs/secure-boot.md#the-boot-rom-and-the-result-on-the-board)
explains how a stage that the vendor did not sign is accepted). It then:

1. prints its banner on UART0, which the ROM leaves at 115200 baud, and
   offers a serial loader for one second (below);
2. brings up the DDR3 (below), then checks it with the built-in self-test of
   the controller and a short CPU test;
3. sets the serial NAND in buffer read mode, reads the firmware image package
   at flash offset `0x20000` and finds the U-Boot entry (UUID of the
   non-trusted firmware, BL33), its offset and size checked against the
   package in 64 bits;
4. copies U-Boot to `0x84000000` through the uncached segment, invalidates the
   instruction cache and enters U-Boot with no arguments, as the vendor stage
   does.

It supports this board only: DDR3 on a 16-bit bus, a Winbond W25N01GV serial
NAND, no other boot medium, no fallback between packages, no authentication
of U-Boot.

| Path | Content |
| --- | --- |
| `src/rt.rs` | Entry, stack and `.bss`, stop on error, instruction cache, jump |
| `src/console.rs` | UART0, polled |
| `src/sload.rs` | Serial loader into the SRAM |
| `src/spinand.rs` | Serial flash controller at `0x12223000` and the W25N01GV: identification, page read, ECC status |
| `src/fip.rs` | Firmware image package: the U-Boot entry |
| `src/ddr.rs` | DDR3: clocks, PHY, impedance calibrations, controller, trained settings, self-test |
| `bl2.ld` | Image at `0x98055000` (at most `0x20000` bytes), data and stack at `0x98075000`–`0x9807e000` |

## Memory

| Range | Use |
| --- | --- |
| `0x98055000`–`0x98075000` | the image, as loaded by the ROM |
| `0x98075000`–`0x9807e000` | `.bss` and stack |
| `0x9807f000`–`0x98080000` | left alone: the ROM keeps its copy of the OTP there |

## Build

A nightly Rust toolchain with `rust-src`, and `llvm-objcopy` or `rust-objcopy`:

```sh
./build.sh
```

or, in the toolchain image, `../build-all.sh <output directory> bl2`.

`out/bl2.bin` is the board image; `out/bl2-emu.bin` skips the DDR
initialisation, for emulators that model the DDR as plain memory;
`out/bl2-sram.bin` is linked at `0x98000000`, to be sent to a serial loader
that runs from the SRAM at the usual address. The script
fails if an image exceeds `0x20000` bytes.

## Flash access

The controller sends each access through its extended access register: opcode,
address bytes, dummy clocks and up to four data bytes per start, a longer data
phase being a burst that the force-terminate bit ends. The stage uses four
commands of the chip: read identification (`0x9f`), get and set feature
(`0x0f`, `0x1f`), page read to cache (`0x13`) and read from cache (`0x03`,
column 0, eight dummy clocks). Before reading it sets the buffer-read bit of the
configuration register (`0xb0`, bit 3) if it is clear, keeping the OTP bits of
that register (7 and 6) at zero. A page whose ECC status reads uncorrectable
stops the stage.

## DDR3

The sequence follows the register accesses of the vendor stage on this board:
I/O clock divider, reset of the controller and PHY, PLL and clock tree, RZQ
and ZQ impedance calibrations (done by the hardware and checked), pads and
output drive, controller timings (CL 11, CWL 8, BL8), initialisation of the
DRAM by the controller.

The vendor stage then trains the interface at every start: write levelling,
read DQS delay, write data delay, DQS gating, per-bit read delay. Over a large
number of starts of this board the training ends on the same settings, or one
step away from them, and the margins measured by the vendor stage are wide.
This stage writes those settings directly:

| Register | Value | Setting |
| --- | --- | --- |
| `PLL_PI0` `0x1c108010` | `0x02020c00` | clock and DQS output phases |
| `PLL_PI1` `0x1c108014` | `0x00040a0a` | DQ output phases (DQS + 8 steps) |
| `DQS_IN_DLY_*` `0x1c10828c`... | `0x0f0f0f0f` | read DQS delay of each data bit |
| `READ_CTRL_0_0`, `_0_1` | `0x08000002` | DQS gating |
| `PCTL_DRR` `0x1c108610` | `0x010be040` | refresh, tRFC of a 2 Gbit chip |
| `DDR_SCH_CTRL` `0x1c108864` | `0x01b34010` | 14 row bits: 256 MiB |

and checks them with two BIST patterns before any use of the DDR. A failed
check prints the controller state and a sweep of the read delay, the DQ output
phase and the DQS output phase (one BIST per step), then stops the stage at the
console. The size is not detected: this board has 256 MiB.

Several PHY registers have reset values that must be kept:

| Register | Write | Read back on this board |
| --- | --- | --- |
| `DCC_CMD` `0x1c108030` | its reset value with bit 28 cleared, also written to `DCC_CS` `0x1c1080a4` and to the ten duty cycle registers `0x1c108034` to `0x1c108058` | `0x03052800` in all twelve |
| `DPI_CTRL_0` `0x1c108318` | read-modify-write only | bits 13, 17 and 18 set from reset |
| `TX_FIFO_RST` `0x1c10808c` | read-modify-write only | |

Writing zero to the duty cycle registers leaves the PHY without a working
data path: every BIST fails, whatever the delays and phases.

With these settings the stage starts this board from cold and Linux runs on
the 256 MiB; the calibration codes still vary from one start to the next (RZQ
`0x11` or `0x12`), as with the vendor stage.

The words that the vendor stage leaves at physical `0x01111000` for its own
U-Boot and kernel driver (read delay, bus width, generation, size, clock) are
written as well.

## Serial loader

After the banner the stage prints `CSLD>` and waits one second. If the host
sends `CSLD`, a little-endian address A and length L, L bytes and the 32-bit
sum of those bytes, with A 4-aligned and A..A+L inside `0x98000000`-
`0x98054fff`, the stage writes them through the uncached segment, answers
`OK`, invalidates both caches and jumps to A with `a0` = A. A wrong sum or a
range outside the window gets `E` and a new prompt. Any other first byte, or
none, resumes the normal boot. `out/bl2-sram.bin` is a build of this stage for
that window: a new version can be tried without writing the flash.
