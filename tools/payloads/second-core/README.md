# Starting the second core

The CA8271A has two Taroko cores. Linux runs on the first one; the vendor software calls the second one the packet engine and never starts it on the F-MDONU05A ([docs/network.md](../../../docs/network.md#packet-engine)). The two programs here start it from the prompt of [the U-Boot of this repository](../../../u-boot/README.md), with nothing but `md`, `mw` and `loadx`, and make it report what it is. Nothing is checked or signed on the way: the second core runs whatever the first one puts in front of its reset vector.

| Program | Language | Runs from | Purpose |
| --- | --- | --- | --- |
| `stub` | assembly, in a Rust crate | on-chip SRAM, at the reset vector | Proof of life: identifies the core, counts, catches exceptions, optionally jumps to a program |
| `probe` | Rust `no_std`, leaf functions in assembly | DDR at physical `0x02000000` | Coprocessor 0 and Lexra registers, clock rate, cache sizes |

`stub` and `probe` are built for the `mipsel-taroko-none` target of [`../onboard/`](../onboard), and `isacheck` accepts them with the `kernel` profile.

```sh
ISACHECK=<isacheck> ./build.sh        # out/stub.bin, out/probe.bin
```

## What holds the core

| Register | Bits | Role |
| --- | --- | --- |
| GLOBAL+0x28 | 19, 21 | Each one holds the second core in reset. It runs with both at 0, and restarts from its reset vector each time they come back to 0 |
| GLOBAL+0x28 | 24 | Reset of the address translation unit (ATU) of the second core |
| GLOBAL+0x34 | 3 | Strap: second core available. Set on this board. Forced to 0 through GLOBAL+0x38 and +0x3c, the core does not start |
| `0x1c101200` | | ATU of the second core: command word, then compare, mask, output |

The clock of the second core needs nothing: its clock generator words read the same as those of the first core.

### Address translation unit

The second core sees the bus through eight entries, each matching the top 16 bits of an address (compare, mask) and replacing them (output).

- Read entry `n`: write `0x40000000 | n << 24 | enable mask` to the command word, then read +4 (compare), +8 (mask), +0xc (output).
- Write entry `n`: set +4, +8, +0xc, then write `0x80000000 | n << 24 | enable mask`.

The enable mask has one bit per entry. Out of reset it is `0x9f`:

| Entry | Compare / mask | Output | Meaning |
| --- | --- | --- | --- |
| 0 | `0x1800` / `0xf800` | `0x4000` | `0x18000000`, 128 MiB: on-chip SRAM, OTP |
| 1 | `0x1e00` / `0xffe0` | `0x6000` | |
| 2 | `0x1420` / `0xff40` | `0xc000` | |
| 3 | `0x1400` / `0xffe0` | `0xd000` | Network engine |
| 4 | `0x1000` / `0xfc00` | `0x5000` | Peripherals |
| 5, 6 | empty | | |
| 7 | `0x1fc0` / `0xfffe` | `0x4204` | **Reset vector `0x1fc00000` to the boot ROM** |

An address that matches no entry goes to the bus as it is (seen for the DDR).

**Entry 7 must be rewritten before the core is released.** As it comes out of reset, it sends the reset vector of the second core to the boot ROM, next to a first core that is already running.

## Sequence

At the U-Boot prompt, addresses as the first core sees them through KSEG1:

1. Release the ATU: clear bit 24 of `0xbc100028`.
2. `loadx 0xb8000000` with `stub.bin` (on-chip SRAM), `loadx 0xa2000000` with `probe.bin` (DDR). Compare `crc32` with the files.
3. Parameters of the stub: `0xb80003f8` = flags (0), `0xb80003fc` = address the stub jumps to, as the second core sees it (`0xa0000000` for the probe, 0 to stay in the stub).
4. Flags of the probe at `0xa208002c`: 1 = Lexra registers, 2 = cache sizes.
5. Entry 7, reset vector to the SRAM: compare `0x1fc0`, mask `0xfff0`, output `0x4000`, command `0x8700009f`.
6. Entry 6, DDR window: compare `0x0000`, mask `0xffe0`, output `0x0200`, command `0x860000df`. The second core then sees physical `0x02000000` at its own address 0, over 2 MiB.
7. Release the core: clear bits 19 and 21 of `0xbc100028`.
8. Read the reports: `md.l 0xb8000400 0x18` (stub), `md.l 0xa2080000 0x28` (probe).
9. Stop the core: set bits 19 and 21 again.

The SRAM used here does not depend on the network engine: it is reachable with the network engine still in reset. Its first four words are left by the boot loaders and overwritten by the stub; a cold start writes them again.

### Before a warm reset

Set bits 19 and 21 before any `reset` or `reboot`. GLOBAL+0x28 keeps its value through a warm reset of the first core while the ATU goes back to its reset entries: a second core left running would restart on the boot ROM. Measured: after a reset by the watchdog with the second core running, both cores run the boot ROM at once, their messages mix on the console and neither loads the second boot stage. Only a power cut ends it. With the second core held, by the first one or by itself, the same reset boots.

## Measured on the board

| | Second core | First core |
| --- | --- | --- |
| PRId | `0x0001dc02` | `0x0000dc02` |
| Status, Cause, Count at reset | `0x00400000`, `0x08000000`, 0 | |
| Coprocessor 0 register 20 at reset | 0 | |
| Lexra registers 3, 4, 10 | `0x000d2182`, `0x38`, `0x55855555` | the same |
| Count rate | 666.67 MHz | 666 MHz |
| Data cache | 32 KiB | 32 KiB |
| Instruction cache | 64 KiB | 64 KiB |
| Three-instruction loop, cached | 2.0 counts a turn | the same |

- The stub counts 0.3 seconds after the release, and the probe reaches its main loop; no exception is taken.
- The cache sizes are the knees of the access time against the size walked, one access per 32-byte line: 3 counts a read up to 32 KiB and 30 beyond for data; 2 to 8 counts a line up to 64 KiB and 68 beyond for instructions.
- Count is stopped at reset (the `Cause` bit that stops it is set) and starts when the stub clears `Cause`.
- While the core runs, only GLOBAL+0x28 and the pending bits of the per-core interrupt word (GLOBAL+0xd8) change in the SoC control block.

### Holding the first core

Bits 18 and 20 of `GLOBAL+0x28` hold the first core as bits 19 and 21 hold the second. Measured with a program on each core: the second core points entry 7 of the translation unit of the first (`GLOBAL+0x1100`, same layout as its own) to the program, sets one of the bits, sees the counter of the first core stop, clears the bit, and the first core starts again from its reset vector. Either bit is enough.

The first core can also change its own translation unit while it runs: a window declared in entry 5 (enable mask `0xbf`) shows the memory it names.

### User mode and TLB

On the second core, with a page of code entered through `rfe` with `KUp` set and coprocessor 0 closed: a system call, a load and a store in its own pages work; a store to a read-only page, a load without a translation, a load from KSEG0 or from a register in KSEG1, a read of `Status` and a jump to KSEG0 each raise the exception an R3000 raises. One load in each of 32 pages costs 8 cycles a load, in each of 512 pages 61: a refill by a handler of nine instructions costs about 50 cycles.

### Attributes and secured regions

Loads through an entry of the translation unit marked secure, not secure or without attribute (`DATA3` bits 25, 6:4, 2:0) all succeed, in GLOBAL, the clock generator, the UART, the flash controller and the DDR. So do loads and stores in a page declared as secured region 7 of the DDR scheduler (`GLOBAL+0x8838`, `+0x883c`), with each value of its two enables. No way to close a block or a part of the memory to one core was found this way.

## From a single `go`

[`smpprobe`](../README.md#smpprobe-the-second-core) starts the core with the same sequence (stub in the SRAM or in the DDR, entry 7, bits 19 and 21), from one `go` command and without `mw`, then probes what a multiprocessor kernel needs: the memory view of both cores, exceptions with vectors at the reset window and in RAM, the TLB, Count and Compare and the timer interrupt, the caches across the cores, `ll`/`sc`, the hardware semaphores, the mailbox and the software interrupts, the routing of a peripheral interrupt. It puts the core back in reset and restores what it changed before returning. Its results are not recorded on this page.

## What `smpprobe` measures

Every step of `smpprobe` completes on the board and leaves the second core in reset.

| Subject | Result |
| --- | --- |
| Memory view | The same as the first core: the DDR at sixteen points across 256 MiB, the SoC control block, the clock generator, the peripheral block and the on-chip SRAM read the same words, and a word written by one core is read by the other. Only the reset vector window differs, as entry 7 of the ATU sets it |
| Start | From a stub in the SRAM or in the DDR alike |
| Exceptions | The R3000 model of the first core, at the reset vector window with `Status.BEV` set and at `0x80000000` and `0x80000080` with it clear; the interrupt enable stack is pushed and popped by `rfe` |
| TLB | Its own 64 entries, in the R3000 format: an entry of one core is not seen by the other; `tlbp`, the dirty bit and the ASID behave as expected. The entries are not cleared by reset |
| Count, Compare | Its own, at the rate of the first core (a few hundred ticks apart over 143 million). A match raises `Cause` bit 15 and is taken as an interrupt, spinning or in `wait`; writing Compare clears it. Count is writable |
| Data caches | **Not coherent across the cores.** A line one core holds does not see what the other writes to memory, and a store stays in the cache of the core that made it until that core writes the line back |
| Instruction caches | Code rewritten by one core runs stale on the other until that core invalidates the line or its whole cache |
| `ll`/`sc` | **Not atomic across the cores.** `sc` succeeds after the other core has written the word, through memory or through its own `ll`/`sc`: of 20000 increments made by each core on one uncached word, 20004 are left |
| Mailbox doorbells | A doorbell written by one core sets the status of the other and the IPC soft-interrupt aggregators of both. With the aggregator of the second core enabled it takes a Lexra vectored interrupt (`ECAUSE` bit 22). Polled, a round trip takes 9 µs |
| Software interrupt registers | `SW_INTERRUPT` and `SW_INTERRUPT_EXT` of each core set the pending bit of the other core; no interrupt is taken with the aggregators as found |
| Peripheral interrupts | Routed per core: the peripheral block has one mask per core, and a source enabled for the second core only interrupts that core alone (`Cause` bit 11) |
| Hardware semaphores | The first read of a free semaphore returns all ones; what releases it is not established: after the release the vendor software uses, both cores read zero |

### Looking for a coherence switch

Taroko cores built as a coherent cluster by their vendor have a control block at physical `0x1fbfa000` (core states with an online and a coherent bit, a cache coherency unit, a level 2 cache), a coherent cache attribute in bits 7:5 of EntryLo, and `sync` as the barrier. The translation units of this SoC also carry AXI bus attributes per entry, with the shareability domain and snoop type of the AMBA coherency extensions. Measured:

| Tried | Result |
| --- | --- |
| Reading `0x1fbfa000` to `0x1fbfa500` and `0x1fbfb000` from the first core | Bus error at every address: no such block |
| Bus attributes on both cores' accesses to the test area (`cache attr=7ff0022`, read and write user words `80`, `40`/`440`, `c0`: outer, inner and system domains, ReadOnce, ReadShared, WriteUnique) | No change: stale lines, write-back, `ll`/`sc` as without them |
| Bits 7:5 of EntryLo | Kept by the TLB of both cores (`0x20`, `0x40`, `0x80`, `0xa0`, `0xe0` read back) |
| A page mapped on both cores with bits 7:5 at `0x20`, `0x80`, `0xa0`, `0xe0` (`cohere`) | The bits change when a store reaches memory: through a page with any of them, a store of the first core is in memory before any write back, and one of the second core is with `0x80` and `0xe0` only. A line one core holds is never refreshed or invalidated when the other writes, whatever the value. `ll`/`sc` on a word of the page: 20000 left of 2 × 20000 increments, no `sc` failed |
| `ll`/`sc` with the bus attributes | The link of the first core survives every write of the second core |

No coherence was found: no control block, no effect of the bus attributes on the caches, and a cache attribute that changes the write policy of a core without making it see the other one.

**A symmetric multiprocessor kernel cannot run on these two cores as they are**: it needs caches that agree and an atomic primitive that works across the cores, and the board gives neither. The second core is usable as the vendor software uses it: a program of its own, with its own memory, that shares uncached memory and doorbells with the first.

## From Linux

The kernel of this repository has a remoteproc driver for the second core (`drivers/remoteproc/saturn_rproc.c`, [linux/README.md](../../../linux/README.md)). The board device tree reserves 2 MiB at physical `0x02000000`, where the vendor firmware puts its packet engine, and hands them to the core. The driver:

- holds the core (bits 19 and 21) when it probes, when it is stopped and when the system shuts down; the restart code of the platform holds it as well, on every path to a restart;
- loads an ELF file whose segments carry the addresses of the core, 0 to 2 MiB, into that region;
- releases the translation unit (bit 24), points entry 7 to the start of the region and maps the region at address 0 of the core with entry 6, then releases the core. The first instruction of the program, at its address 0, is fetched from the reset vector; no stub in the SRAM is needed.

```sh
cp saturn-second-core.elf /lib/firmware/
echo start > /sys/class/remoteproc/remoteproc0/state
echo stop > /sys/class/remoteproc/remoteproc0/state
```

`heartbeat/` is a program of a few instructions for it, in assembly, built with GNU binutils (`heartbeat/build.sh`). It writes at offset `0x100` of its memory a magic word, its processor ID, a turn counter and Count, all uncached, which the first core reads with `devmem 0x02000100` and the following words.

### Measured with the heartbeat

| | Result |
| --- | --- |
| Probe | Region reserved and kept out of the kernel memory map; the core held, reset word `0x4b280000` |
| Start | The state goes to `running`; the processor ID is `0x0001dc02`; Count advances by about 690 million between two reads one second apart (the reads themselves add time); about 1.7 million turns a second, each with two uncached stores |
| Stop | The state goes to `offline`, bits 19 and 21 are set again, the counters stay still |
| Start again | The program runs again from its first instruction |
| Warm reboot with the core running | The system restarts once and boots; the core is held after the restart. The shutdown hook of the driver ran before the restart code here: the restart code alone, as after a panic, is not exercised |

### Clock of the second core

`burn/` is a load for the second core, in assembly like `heartbeat`: it invalidates both caches, runs cached, fills 16 KiB with a xorshift sequence, then forever computes a checksum of it with a multiply-accumulate and counts the passes whose checksum differs from the first (report at offset `0x200` of its memory). Its clock is changed with `CPU1_FREQ_CONF` ([`regs/ca8271a/global.json`](../../../regs/ca8271a/global.json)): 4000 MHz divided by an integer.

Measured with the first core busy in a shell loop, two minutes a step, the Count rate of the second core against the time of the first every 4 s:

| Divider | Clock | Passes a second | Passes that differ | SoC temperature |
| --- | --- | --- | --- | --- |
| 6 (as found) | 666.7 MHz | 14 790 | 0 | 56.5 to 57.0 °C |
| 5 | 799.8 MHz | 17 750 | 0 | 56.9 to 57.2 °C |
| 4 | 1000 MHz (set) | about 22 000 | every pass, from the first 4 s | 57.3 °C |

Back at 666 MHz the checksums are right again. The current at the 19 V input does not move between 666 and 800 MHz (median 211 mA over each step) and the temperature of the SoC stays within a degree: the load of one core does not heat the board measurably. The first core is not changed: Linux keeps time with its Count, which would follow the new clock.

## Not tried
- The release of a hardware semaphore. The vendor driver of the semaphore block of this family writes a mask of Taroko bus identifiers at `+0xc4` (it reads `0x1f` here) before using it.
- The coprocessor 0 registers with a select field, and the Lexra registers not listed in [cpu.md](../../../docs/cpu.md).
- The local memories, the second UART, any access to the network engine.
- The vendor firmware images.
