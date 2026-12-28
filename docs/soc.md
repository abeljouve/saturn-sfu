# CA8271A

Overview of the SoC as the vendor firmware sets it up. Addresses, registers, interrupts and confidence levels live in [`regs/`](../regs/README.md); this page only points to them.

## CPU

| Item | Value |
| --- | --- |
| Core | Realtek "Taroko", MIPS |
| Processor ID | 0x0000dc02 |
| Clock | 666 MHz |
| Instruction cache | 64 kB, 32-byte lines |
| Data cache | 32 kB, 32-byte lines |
| Chip revision | D |

The kernel first identifies the machine as `Sheipa Platform`, then as `Cortina Access Saturn SFU`. The core is a Realtek RLX5281 derivative with an R3000 exception model: see [cpu.md](cpu.md).

## Clocks

| Clock | Frequency |
| --- | --- |
| CPLL | 2000 MHz |
| CPU | 666.66 MHz |
| Core | 333.33 MHz |
| EAXI | 200 MHz |
| Fabric | 250 MHz |
| Ethernet reference 2 | 250 MHz |
| Peripheral | 125 MHz |
| I/O | 100 MHz |
| OTP | 62 MHz |

The CPU clock comes from the straps (`STRAP` in [`regs/ca8271a/global.json`](../regs/ca8271a/global.json)). Each core can also be moved, while it runs, to 4000 MHz divided by a number written to its `FREQ_CONF` register: measured on the second core at 200, 333, 667 and 800 MHz, and on the first at 800 MHz.

Between 800 and 1000 MHz there is no divider, but the CPLL itself moves: a core runs at twice the CPLL divided by its divider, and the CPLL at 12.5 MHz × (`PLL_MULT` + 3), once the mode override bit of `CLK_DIV1` is set (without it the register is ignored). Everything the CPLL feeds follows, buses and peripherals included. **Measured** at the boot loader prompt, while the board runs:

- the second core, with the divider 5, computes without an error at 850 MHz, makes rare errors at 900 MHz (none in 40 seconds of one trial, one packet in 99 000 in another) and frequent ones at 910 MHz;
- the first core hangs within seconds at 900 MHz, and runs at 850 MHz;
- the dividers of the engine, EAXI, I/O and Ethernet reference clocks can be changed as well, so that the cores alone run faster. With both cores at 850 MHz (`PLL_MULT` 0xa7, `CLK_DIV0` `0x088d0000`, `CLK_DIV1` `0xab169101`), copies in the DDR and reads of the flash match those made at the usual clocks.

These trials last about two minutes and leave out Linux, the network engine and the PON: they measure the margin of the cores, not a setting to use.

The UART base baud rate is 7812500, which is the peripheral clock divided by 16.

## Address map

The vendor software uses three forms of the same address: physical, KSEG1 virtual (physical + 0xa0000000, used throughout the vendor device tree) and an SDK bus view shared with the ARM-based members of the family. The rules and the translation windows are in [`regs/README.md`](../regs/README.md#address-views). A device tree for a current kernel uses physical addresses.

| Area | Content | Description |
| --- | --- | --- |
| DRAM | DDR3, 256 MiB on the reference board | [`address-map.json`](../regs/ca8271a/address-map.json) |
| PER | Serial NAND and flash controllers, watchdog, timer, SPI, MDIO, I2C, two UARTs, GPIO | [`per.json`](../regs/ca8271a/per.json) |
| GLOBAL | Chip ID, straps, resets, pin multiplexing, clocks, eFuse, thermal sensor | [`global.json`](../regs/ca8271a/global.json) |
| GLOBAL | Interrupt aggregators | [`interrupts.json`](../regs/ca8271a/interrupts.json) |
| GLOBAL | Hardware semaphores, packet engine IPC | [`pe.json`](../regs/ca8271a/pe.json) |
| Network engine | NI and forwarding engines, DMA, integrated gigabit PHY, XFI, PTP, SRAM, XRAM | [`address-map.json`](../regs/ca8271a/address-map.json) |

Board wiring (GPIO roles, I2C devices) is in [`regs/boards/f-mdonu05a.json`](../regs/boards/f-mdonu05a.json).


### Above the peripherals

Physical addresses from `0x20000000` are out of reach of KSEG0 and KSEG1. Read through a TLB entry from the boot loader prompt, with the `memwin` program of [tools/payloads](../tools/payloads/README.md), on the reference board (256 MiB of DDR):

| Physical range | Content | Evidence |
| --- | --- | --- |
| `0x20000000` to `0x2fffffff` | The whole DDR again, at the address modulo 256 MiB. The same memory: a word written through KSEG1 is read back here, and the other way round | measured |
| `0x30000000` to `0x37ffffff` | Not the DDR at the matching address: every 512 KiB the words of the row the CPU last used are read back. A read there can upset the DDR accesses that follow (an unexpected exception in the reading program, a kernel panic from user space). **Not to be accessed** | measured |
| `0x38000000` to `0x3fffffff` | The upper half of the DDR again (`0x08000000` + offset) | measured, read only |
| `0x40000000` and above | The bus view of the SDK: on-chip SRAM, then the peripherals. Unmapped areas raise a bus error; a read at `0x60000000` stalls the bus | measured at a few points |

Presumably the memory controller decodes a 512 MiB window from `0x20000000`, of which a 2 Gbit device fills half; whether a 4 Gbit device makes the second half usable is not established.

### Memory DMA

The LDMA block (`0x1c103000`) copies from memory to memory without a core. **Measured**, with queue 0: 2048 bytes in 3650 cycles of the core at 666 MHz, about 370 MB/s, all right. Release `LDMA_RESET`; reset then enable the queue (`+0x210`, bits 28 and 31); write the source to `+0x20c`, the destination to `+0x208`, the length (12 bits) to `+0x204`, then bits 31 and 30 and the index of the descriptor to `+0x200`; advance the write pointer (`+0x220`). Addresses are physical, and the caches are not looked up.

The direct read window of the flash (physical `0x1e000000`, bus `0x60000000`) stalls the bus when a core reads it, and gives nothing to the DMA. The flash chip is then left in a state where the boot ROM no longer reads it until the power is cut.

## Interrupts

Three levels feed the CPU:

- the eight standard MIPS interrupt lines (IP0 to IP7, IP7 being the CP0 timer), through CP0 Status and Cause;
- eight vectored lines held in extended coprocessor 0 registers, used by the PON MAC, the network engine and the packet engine IPC;
- two-register aggregators (status, mask) in GLOBAL and PER, each chained to one line of the levels above.

The tree is in [`regs/ca8271a/interrupts.json`](../regs/ca8271a/interrupts.json).

## Packet engine

A second core of the same family serves as a packet engine. The vendor userspace can load its firmware, under conditions that the F-MDONU05A does not meet: on this board it is never started. It does start with a program loaded from the boot loader prompt: same core (PRId `0x0001dc02`), same clock, same caches. See [network.md](network.md#packet-engine) and [tools/payloads/second-core](../tools/payloads/second-core/README.md).

## PON

The vendor driver brings the PON MAC up in 10G EPON mode, with the SerDes in asymmetric 10G/1G mode and downstream encryption enabled. It configures 16 LLIDs with 8 queues each. MPCP runs in hardware; OAM runs in userspace. See [network.md](network.md#epon-mac) and [pon.md](pon.md).

## Boot ROM and OTP

The boot ROM (BL1) is mapped at physical `0x1fc00000`: 128 KiB read back, of which the image fills about the first 96 KiB. It stays readable from BL2 and from U-Boot; see [boot.md](boot.md#bl1). The OTP controller is at physical `0x1a000000`. It is byte-addressed: a 32-bit read returns the addressed byte four times, so the fuse array is read one byte at a time. Its layout and the content of the reference unit are in [secure-boot.md](secure-boot.md#otp-layout-used-by-bl2).
