# Second boot stage

`bl2` replaces the vendor second stage of the boot chain ([boot.md](../docs/boot.md)).
The boot ROM loads it at `0x98055000` in the on-chip SRAM and enters it there
([secure-boot.md](../docs/secure-boot.md#the-boot-rom-and-the-result-on-the-board)
explains how a stage that the vendor did not sign is accepted). It then:

1. prints its banner on UART0, which the ROM leaves at 115200 baud;
2. brings up the DDR3 (**not written yet**: the board build stops here);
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
| `src/console.rs` | UART0, polled transmit |
| `src/spinand.rs` | Serial flash controller at `0x12223000` and the W25N01GV: identification, page read, ECC status |
| `src/fip.rs` | Firmware image package: the U-Boot entry |
| `src/ddr.rs` | DDR3 initialisation (to be written) |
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

`out/bl2.bin` is the board image; `out/bl2-emu.bin` skips the DDR
initialisation, for emulators that model the DDR as plain memory. The script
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
