# Payloads

Small programs to run on a board with the vendor firmware, as soon as one of
two footholds is available:

- the U-Boot command prompt (`Oscar# `, see [boot.md](../../docs/boot.md)),
  with `md`, `mw`, `crc32`, `loadx`/`loady`/`loadb`, `tftpboot` and `go`;
- a root shell on the vendor Linux system.

Each program reads, measures and reports. None of them can write to the flash
or to the one-time-programmable memory (OTP): see [What the programs write](#what-the-programs-write).

| Program | Runs from | Purpose |
| --- | --- | --- |
| `hello` | U-Boot `go` | Checks loading, the calling convention of `go`, the console driver |
| `isaprobe` | U-Boot `go` | Which instructions the CPU executes, in kernel mode, with its own exception handler |
| `cpuinfo` | U-Boot `go` | Coprocessor 0 and Lexra registers, exception model, Count rate, TLB size, cache sizes, SoC registers |
| `dump` | U-Boot `go` | Memory ranges (boot ROM, OTP, SRAM, registers, RAM) over the console, in checked lines |
| `wdt` | U-Boot `go` | State of the external watchdog input (GPIO3); optionally measures its reset delay (resets the board) |
| `memwin` | U-Boot `go` | Physical memory from `0x20000000` through one TLB entry: which windows return the DDR, which address bits they change, which reads fault; optionally writes one DDR word to check the aliases |
| `sfu-probe` | Linux shell | The same probes from user space, plus SFP EEPROMs and a network backup of the flash partitions |
| `sfu-payload` | host | Sends payloads (XMODEM), captures the console, decodes dumps, receives the flash backup, checks images |

## Layout

| Path | Content |
| --- | --- |
| `common/` | Wire formats shared by board and host: dump lines, backup frames, CRC-32, SHA-256 (`no_std`) |
| `onboard/` | Code that runs on the board: bare-metal runtime (`src/bare/`), Linux runtime (`src/user/`), instruction probes (`src/isa.rs`), programs (`src/bin/`) |
| `host/` | The `sfu-payload` tool and its library: instruction decoder and checks, dump decoder, backup receiver, XMODEM sender |
| `second-core/` | Two programs that start the second core of the SoC from the boot loader prompt and identify it ([README](second-core/README.md)) |
| `sim/` | Test bench: a Unicorn MIPS core with the Taroko exception model and simulated peripherals, and the tests of every bare-metal program |
| `histograms/` | Instruction histogram of each image (`<name>.txt`) and of each simulated run (`<name>.executed.txt`) |
| `build.sh` | Builds, checks and tests everything |

## Build

Requirements: a nightly Rust toolchain with `rust-src`, `rust-lld` (shipped
with Rust), `llvm-objcopy`. The tests also build Unicorn (CMake and a C
compiler).

```sh
./build.sh           # images in out/, histograms, all tests
./build.sh --qemu    # also runs sfu-probe under qemu-mipsel in Docker
```

The image for `--qemu` only needs `qemu-user`, for instance
`FROM debian:13-slim` + `apt-get install qemu-user`, tagged `qemu-user` or
named with `QEMU_IMAGE`.

`out/` then holds `hello.bin`, `cpuinfo.bin`, `isaprobe.bin`, `dump.bin`,
`wdt.bin`, `memwin.bin` (raw images for `go`) and `sfu-probe` (static ELF for
Linux).
`sfu-payload info out/*` prints the size, CRC-32 and SHA-256 of each image, and the
U-Boot `crc32` command that checks it once loaded.

### Target and instruction set

The CPU is a Realtek Taroko (Lexra lineage) core. Code is generated for MIPS II
without branch-likely instructions (LLVM never emits them), with `movn`/`movz`,
soft float, and `-mno-check-zero-division`: the custom target is
`onboard/mipsel-taroko-none.json`, used for both bare-metal and Linux images
(the Linux program makes its system calls itself and needs no C library).

`sfu-payload isa` checks each image: every instruction outside the
`.isaprobe` section must be MIPS I, `movn`, `movz`, or a coprocessor 0 move
with select 0, the instructions found in the vendor firmware. The
instructions under test live in `.isaprobe` and are only reported. The same
command runs a static census of stores (below).

## Memory used by the bare-metal programs

| Address (KSEG1) | Size | Use |
| --- | --- | --- |
| `0xa2000000` | 64 KiB | `hello` or `memwin` |
| `0xa2010000` | 64 KiB | `cpuinfo` |
| `0xa2020000` | 64 KiB | `isaprobe` |
| `0xa2030000` | 64 KiB | `dump` |
| `0xa2040000` | 64 KiB | `wdt` |
| `0x82100000` (KSEG0) | 1 MiB | scratch (cache and timing probes) |
| `0x80000000` | 512 bytes | RAM exception vectors, saved and restored |

Each program is linked at its own slot, except `memwin`, which uses the slot
of `hello`: `hello`, `cpuinfo`, `isaprobe`, `dump` and `wdt` can be loaded
once and started in any order, and `memwin` replaces `hello` when loaded. They are loaded and run through KSEG1 (uncached): what
the loader wrote is what the CPU fetches, without any cache maintenance.
Always load them at these KSEG1 addresses, never at the KSEG0 aliases.

The programs run on the U-Boot stack, keep U-Boot's global data pointer (`k0`)
and `gp`, and return to the prompt with a return code, which U-Boot prints
(`## Application terminated, rc = 0x...`).

## Loading

From the host, with the board at the U-Boot prompt on a serial port:

```text
Oscar# loadx a2000000                       (U-Boot waits for XMODEM)
$ sfu-payload send /dev/ttyUSB0 out/hello.bin
Oscar# crc32 a2000000 1148                  (compare with sfu-payload info)
Oscar# go a2000000 one two
```

`sfu-payload send` waits for the poll of `loadx`, so it can be started
before or after the command. Any XMODEM sender works as well (`sx` of
`lrzsz`, the send function of `picocom`/`minicom`). `loady` (YMODEM) and
`loadb` (Kermit) are alternatives. With a network link, `tftpboot a2000000
hello.bin` is faster (U-Boot defaults: `ipaddr=192.168.1.1`,
`serverip=192.168.1.254`).

At 115200 baud, XMODEM moves about 9 KB/s: `hello` takes under a second,
`cpuinfo` about 3 s; the five images together about 8 s.

## Run order at the U-Boot prompt

In order of usefulness. Times are at 115200 baud, loading included. Run
`sfu-payload capture /dev/ttyUSB0 console.log` in a second terminal (or log
the terminal program) from start to end: the dumps are decoded from that
log.

| # | Commands | Time | What to see |
| --- | --- | --- | --- |
| 1 | `version`, `bdinfo`, `coninfo`, `printenv` | 10 s | U-Boot banner, memory layout, console, environment |
| 2 | `md.b ba000030 20` | 1 s | The root key digest in OTP, if programmed (32 bytes). Plain read, no payload needed; the OTP is addressed by byte, `md.l` returns each byte four times |
| 3 | `loadx a2000000`, send `hello.bin`, `crc32 a2000000 <size>`, `go a2000000 x` | 5 s | `hello from the payload at a2000000`, `arguments: 1`, Status and Count, then `rc = 0x600D` |
| 4 | `loadx a2030000`, send `dump.bin`, `go a2030000 otp otpcopy global` | 5 s | `#R`, `:`, `#E` record lines, then `dump: 2560 bytes read, 0 unreadable`, `rc = 0x0` |
| 5 | `go a2030000 rom` | 35 s | Boot ROM, 128 KiB: about 4100 lines |
| 6 | `loadx a2020000`, send `isaprobe.bin`, `go a2020000` | 5 s | Trap self-test (`break: Bp`), exception model, one line per instruction, `done: ...`, `vectors and Status restored`; rc = number of probes not OK |
| 7 | `loadx a2010000`, send `cpuinfo.bin`, `go a2010000` | 8 s | Registers, `exception model`, a row of dots (calibration), Count rate, TLB size, cache tables, SoC registers, `done` |
| 8 | `go a2030000 sram` | 65 s | Boot SRAM, 256 KiB, where the second boot stage ran |
| 9 | `loadx a2040000`, send `wdt.bin`, `go a2040000` | 4 s | GPIO3 and watchdog registers, read only |
| 10 | `spi_nand probe`, `spi_nand read 83000000 0 400000`, `crc32 83000000 400000`, `go a2030000 83000000 400000` | 3 min at 921600 baud, 18 min at 115200 | The first 4 MiB of flash (boot loaders), copied to RAM by U-Boot then dumped; add `baud=921600` if the serial adapter supports it |
| 11 | `loadx a2000000`, send `memwin.bin`, `go a2000000`, then `go a2000000 write` | 10 s | Self-test of the TLB mapping, one line per point, a summary; with `write`, the alias and high window tests; `read back equal`, rc = 0x0 |
| 12 | `go a2040000 kick 10` | 12 s | One dot per second, `no reset while toggling; GPIO3 restored` |
| 13 | `go a2040000 bite reset` | 3 s | **Resets the board.** `t=0`, `t=20`... then the boot ROM banner: the last `t=` value is the reset delay |

Then, on the host:

```sh
sfu-payload dump dumps/ console.log
```

writes one file per range (`bfc00000-20000.bin`...) and `report.txt`. A line
damaged on the serial link fails its CRC and is dropped; the report lists
what each range lacks and prints the `go a2030000 ...` command that reads it
again. Feed the log of that second run along with the first one.

Notes:

- `dump` presets: `rom`, `otp`, `otpcopy`, `sram`, `global`, `all`; or up to
  eight `<addr> <len>` pairs in hexadecimal, multiples of 4. Each word is read
  under the exception handler: an address that faults gives a `!` record
  instead of stopping the program. The OTP data area is read one byte at a
  time, by `dump` and by `sfu-probe mem` alike: its controller is addressed
  by byte.
- `baud=<rate>` (`dump` only) switches the console for the data, after a
  two-second notice, and restores it at the end. Switch the terminal at the
  notice and back after the `#E` line.
- `cpuinfo quick` skips timing, TLB and cache probes.
- `wdt bite` and `wdt float` require the word `reset` on the command line.
  `float` releases GPIO3 after arming it, which tells whether the watchdog
  stays disabled when its input floats.
- `memwin` options, values in hexadecimal: `from=` (default `20000000`, at
  least that), `to=` (inclusive, default `3fffffff`, at most `7fffffff`),
  `step=` (default `1000000`), `off=` (added to each point), `words=` (1 to 8,
  default 4), `write`, `at=` (the DDR word of the write tests, default
  `6000000`, accepted from `2200000` to `dffffff`), `high=` (window of the
  second write test, default `30000000`), `nohigh`. Without `write` nothing
  is written outside the TLB, the vectors and the program's own slot.

### Reading the output of `memwin`

The DDR is 256 MiB at physical `0` to `0x0fffffff`. `memwin` borrows TLB
entry 63 and maps one 4 KiB page at a time at a user address that no other
entry uses (`7f000000` when free), as a global, valid, uncached page
(EntryLo N, V, G set; D clear except for the one page the alias test writes).
It assumes the R3000 layout: Index bits 13:8, EntryHi VPN 31:12 and ASID
11:6, EntryLo PFN 31:12, N 11, D 10, V 9, G 8.

```text
self-test: entry 63 maps 7e000000 to 02000000 (EntryLo N V G): same words as KSEG1
  20000000  3c1aa000 8f5a01f0 00000000 03400008  = ddr 00000000
  30000000  bb0d77ee 346b912a ad49aa66 26a7c3a2  != ddr 00000000 (...); = ddr 00000800 (xor 00000800)
  38000000  word 0: fault DBE cause=0000001c epc=a2000168 badvaddr=00000000
```

- `self-test`: the page of the program itself, read through the mapping,
  must give the words read through KSEG1. `FAILED` means the TLB layout above
  does not hold: nothing else is read, and the entry is restored.
- One line per point: the physical address, the words read through the TLB,
  then the comparison with the DDR words at the same address modulo 256 MiB,
  read through KSEG1. `= ddr` means the same words. `!= ddr` shows the DDR
  words, then every DDR address, at one or two flipped address bits (2 to
  27), that holds the words read: `xor 00000800` means the window returns
  the DDR word at the address with bit 11 flipped. `uniform words` marks a
  block whose words are all equal, where a match proves little.
- `fault`: the read raised an exception; Cause, EPC and BadVAddr follow.
  `DBE` is a bus error. A TLB exception (`TLBL`, `Mod`) here would mean the
  mapping itself is wrong.
- `summary`: consecutive points with the same result, as address ranges.
- `alias test` (with `write`): the alias `0x20000000 + at` must first read
  the word KSEG1 reads; then `KSEG1 write <p>, alias reads <p>: same memory`
  and `alias write <q>, KSEG1 reads <q>: same memory` show one memory behind
  both addresses. `DIFFERENT` after the KSEG1 write, with the scan showing
  `= ddr` for the same area, would point to a cached mapping (N not honoured).
- `high window test` (with `write`): two patterns are written in turn at
  `at` through KSEG1 and the window read at `high + (at xor m)` for m = 0,
  each single bit from 2 to 27 and the masks the scan found. A line
  `follows the patterns` gives the window address where the DDR word `at` is
  read; `changes, not as the patterns` lists words that moved for another
  reason. The window itself is only read.
- Every write test ends with `restored`, and the program with
  `read back equal` for the TLB entry. Return codes: `0` done, `0xdead0300`
  bad arguments, `0xdead0301` TLB not usable as assumed, `0xdead0302`
  interrupted (Ctrl-C or `q` between points), `0xdead0303` a DDR word not
  restored.

### If the console stops

| Symptom | Meaning | Action |
| --- | --- | --- |
| Nothing after `## Starting application at ...` | The program is stuck before its first line, or the load address was wrong | Check `crc32` first next time. Power cycle |
| `trap self-test ... power cycle` is the last line | The RAM exception vectors are not used (Status.BEV kept, or vectors elsewhere) | Power cycle. Only `hello` can run on such a core: the other programs rely on their exception handler. Report it |
| A boot ROM register dump (`EPC`, `CAUSE`...) | An exception reached the boot ROM handler | Note EPC and CAUSE, power cycle |
| `unexpected exception ...` | An exception outside a probe; the program restored vectors and Status itself | The prompt is back; report the line |
| A long dump runs | Normal: about 11 KB/s of text | Ctrl-C or `q` stops it after the current line, with a `#A` record |
| `memwin` stops after a point address, before its words | That read stalled the bus | Power cycle. Run again with `to=` below that address, or `from=` above it; the point is the finding |
| Garbage after `switching the console to ...` | The terminal is still at the old rate | Switch the terminal; at the end, switch back |
| The board reboots during `wdt bite`/`float` | Expected: that is the measurement | Read the last `t=` line |
| The board reboots at another time | The external watchdog is armed after all, or an internal one | Note the time since power-on; `wdt` (status) shows GPIO3 and the internal watchdog |

## Run order in a root shell on the vendor Linux

`sfu-probe` is one static file of about 30 KB. `/tmp` is a writable tmpfs.
Transfer it with `wget`, `nc`, or by pasting `base64` text into
`base64 -d > /tmp/sfu-probe` on a serial console; check it with
`sha256sum` against `sfu-payload info`, then `chmod +x /tmp/sfu-probe`.

| # | Command on the board | Host side | Time | What to see |
| --- | --- | --- | --- | --- |
| 1 | `sfu-probe mtd <host ip>:5000` | `sfu-payload netdump 0.0.0.0:5000 backup/` | a few minutes (flash read speed) | One line per partition with size, erase block, page and offset, dots per MiB, then `sent ... sha256 ...`; on the host, `digests match` for each partition |
| 2 | `sfu-probe mem otp otpcopy global` | log the shell | 2 s | Record lines, decoded by `sfu-payload dump` |
| 3 | `sfu-probe memraw rom > /tmp/rom.bin` | copy the file back (`nc`) | 1 s + transfer | 131072 bytes |
| 4 | `sfu-probe isa` | | 1 s | One line per instruction, then timings in ns per iteration |
| 5 | `sfu-probe regs` | | 1 s | SoC registers with physical addresses |
| 6 | `sfu-probe sfp` | | 2 s | Identification and diagnostics pages of each SFP module, serial number masked (`--identity` shows it) |

Notes:

- `mtd` sends every `/dev/mtd*` in order, or the numbers given after the
  address. The receiver writes `mtd<n>-<name>.bin` per partition and, when the
  kernel exports partition offsets, `flash.bin` (partitions at their offsets,
  0xff elsewhere: the reference dump format, data area without out-of-band
  bytes). Bad blocks, ECC corrections and read errors are recorded per range
  in `report.txt`. The vendor partition table covers 120 of the 128 MiB of
  flash: the last 8 MiB are not reachable through `/dev/mtd*`.
- `mem` and `regs` need `/dev/mem` (root). Each word is read under SIGBUS and
  SIGSEGV handlers; an unreadable word gives a `!` record.
- `isa` expects `rdhwr $29` to raise SIGSEGV on a core that decodes it as a
  Radiax store, and `mflxc0 $8` to return the thread pointer set by the
  program (0x12345670). The last probe, MIPS16, ends the program on
  `qemu-mipsel` (use `--no-mips16` there); a real kernel sends SIGBUS.
- `sfp` reads `/sys/bus/i2c/devices/<bus>-00<addr>/eeprom` when a kernel
  driver exports it, otherwise uses `I2C_RDWR` on `/dev/i2c-<bus>` with a
  one-byte address write and a read; the multiplexer is left to the kernel.

### If the shell stops

| Symptom | Action |
| --- | --- |
| `sfu-probe` hangs in `mem` or `regs` | An address stalled the bus. Ctrl-C if the shell answers; otherwise the external watchdog, fed by the kernel, resets the board within seconds |
| `mtd` stops making progress | Ctrl-C on the board; the receiver writes what it got and reports the partition as incomplete. Run `mtd` again with the remaining partition numbers |
| `cannot connect` | Check the host address and firewall; the receiver must be started first |

## Output formats

**Dump lines** (`common/src/dumpline.rs`): one record per line,
`<body> <crc32 of body>`. `#R <start> <len>` opens a range, `:<addr> <hex>`
carries up to 32 bytes in memory order, `!<addr> <len> <cause> <epc>` marks
bytes whose read faulted, `#E <start> <len> <crc32> <unreadable>` closes the
range with the CRC-32 of its readable bytes, `#A <addr>` marks an
interruption. Any other console text is ignored. CRC-32 is the one of the
U-Boot `crc32` command, so a range can be cross-checked on the board.

**Backup frames** (`common/src/netdump.rs`): over TCP, 16-byte headers
(`SFUB`, type, length, CRC-32 of the payload) followed by the payload;
partition begin (geometry, offset, name), data (64 KiB), bad block, ECC event,
read error, partition end (size, CRC-32, SHA-256), end.

## What the programs write

| Program | Writes |
| --- | --- |
| all bare-metal | the 512 bytes of RAM exception vectors at `0x80000000` and Status (both restored before returning), their own image slot |
| `hello`, `isaprobe`, `dump` | UART0 transmit register; `dump` with `baud=`: UART0 `CFG` and `RX_SAMPLE` (restored) |
| `isaprobe` | scratch words at `0x821f0000` |
| `cpuinfo` | scratch RAM at `0x82100000`; TLB entries, EntryHi, Index (restored) |
| `memwin` | TLB entry 63, Index, EntryHi, EntryLo, Context, EPC (restored); with `write` only, the DDR word `at` (default physical `0x06000000`), through KSEG1 and through its alias at `0x20000000 + at` (saved and restored) |
| `wdt` | GPIO bank 0 `CFG` and `OUT`, bit 3 only, in `kick`, `bite` and `float` (restored unless the board resets) |
| `sfu-probe` | standard output, a TCP socket; for EEPROMs without a kernel driver, the one-byte address write of an EEPROM read |

How this is enforced:

- Bare metal: the only store helpers to I/O space (`onboard/src/bare/mmio.rs`)
  accept the registers above and stop the program on anything else.
  `memwin` maps every page without the TLB dirty bit, so that a store through
  it raises an exception, except the one page of the alias test, which it
  maps writable only for the store and only inside `0x20000000`-`0x2fffffff`,
  after it read there the word KSEG1 reads.
  `sfu-payload isa` lists every constant address an image stores to, and fails
  on the flash controllers, the OTP, the eFuse block, or any I/O register
  outside the list. This is a static bound: it does not see addresses
  computed at run time, which only exist in the read paths and in the helpers.
- Linux: files can only be opened read-only, memory mappings are read-only,
  and `ioctl` only accepts four requests that read (`MEMGETINFO`,
  `MEMGETBADBLOCK`, `ECCGETSTATS`, `I2C_RDWR`). See `onboard/src/user/sys.rs`.
- In the simulator, every store to I/O space is logged; the tests fail on any
  store outside UART0 and GPIO bank 0, and on any store to ROM, OTP or
  unmodelled space.

## Tests

`cargo test --release -p taroko-sim` runs each bare-metal image in the
simulator, as U-Boot `go` would (arguments, stack, `k0`, `gp`, Status with
BEV set) and checks the output and the state after return: registers of the
caller, RAM vectors and Status restored, no forbidden store.

The simulator (`sim/src/lib.rs`) puts a Unicorn MIPS32 core under a model of
what the payloads depend on. Unicorn does not deliver exceptions through the
vectors, so the bench decodes each instruction first and takes exceptions
itself, with the R3000 model of this core (KU/IE stack, general vector at
`0x80000080`) or the MIPS32 one. It emulates coprocessor 0, the Lexra
registers, a 64-entry R3000 TLB, Count (one tick per instruction), UART0 with
a character time, GPIO, a watchdog on GPIO3 that is disabled while its input
floats, and fills boot ROM, OTP and SRAM with known patterns. User-segment
loads and stores are translated through the TLB (a miss, an invalid entry, a
store without D and two matching entries are all modelled), and a test can
place physical windows above the DRAM that alias it, with an address bit
flipped, or raise bus errors; the `memwin` tests use one such map and check
that only the expected DDR word and TLB state change, and that all of it is
restored. The
"Taroko" instruction model implements what the vendor firmware uses and
raises RI for everything else; it is an assumption to exercise both paths
of the probes, not a description of the silicon.

Not modelled: caches (the cache probes find no knee), bus stalls (an
unmodelled address reads as a bus error), the boot ROM exception handler
(reported as a stop), interrupts.

`host/` tests the dump decoder against a stream with flipped bits, dropped and
inserted bytes, then completes it with the retry commands it prints; the
backup receiver against a damaged frame; the XMODEM sender against a
receiver that rejects a block.
