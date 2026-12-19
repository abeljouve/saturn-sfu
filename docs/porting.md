# Porting roadmap

The goal is a firmware for the CA8271A built from source only: a current kernel, then an OpenWrt target, with the user port at 10G and the 10G-EPON MAC driven by free code. This page lists the steps, what exists in this repository and upstream, and what has to be written. The facts it relies on are in [cpu.md](cpu.md), [soc.md](soc.md), [network.md](network.md) and [pon.md](pon.md).

On the board, started from the U-Boot prompt ([secure-boot.md](secure-boot.md)): the bare-metal probes of [`tools/payloads/`](../tools/payloads/README.md), and the kernel of [`linux/`](../linux/README.md) with its built-in device tree. The kernel boots to the shell of its initramfs, with the console working in both directions. Its serial NAND driver finds the vendor bad block table and reads partitions back as they were written; the I2C master, its multiplexer and the GPIO lines answer; the network engine driver comes up, and the user port links at 10GBASE-R and at 1000BASE-X over a passive cable and exchanges traffic with the CPU. Port 3 has no socket. "Emulated" below means run under QEMU, on models written from the same understanding of the hardware as the code; "on the board" means measured there.

## What exists

| Directory | Content | State |
| --- | --- | --- |
| [`regs/`](../regs/README.md) | Machine-readable registers: GLOBAL, PER, interrupts, packet engine, network engine, XFI, EPON, board wiring | Validated by its checker |
| [`toolchain/`](../toolchain/README.md) | Reproducible C and Rust toolchain for the Taroko core, `isacheck` | Test suite passes under the user-mode `Taroko` CPU model |
| [`linux/`](../linux/README.md) | Mainline kernel series: CPU, platform, UART, interrupt controllers, GPIO, serial NAND, I2C, MDIO, management Ethernet on port 3, built-in PHY (Rust), Rust for MIPS, device tree, defconfig | Boots to a shell with networking, emulated |
| [`oamd/`](../oamd/README.md) | OAM daemon in Rust: clause 57 discovery, DPoE, key exchange, operator OAM, refusals of pushed updates and resets | Full dialogue against a simulated OLT, and against a simulation that replays exchanges recorded on the operator's line; no driver for the real MAC yet |
| [`tools/payloads/`](../tools/payloads/README.md) | Read-only probes for the vendor U-Boot prompt (`go`) and for a root shell: instruction set, CPU registers, memory dump over the console, watchdog, flash backup over the network | Tested in a simulator; not run on the board |
| [`tools/sfu-flash`](../tools/README.md) | Flash dump inspection, signature verification, re-signing with zero counters, serial NAND raw dumps and clone images | Used on the dump of the reference unit |

The project also has a full-system QEMU machine for the platform, described in [cpu.md](cpu.md#emulation), not yet published here.

## Steps

| # | Step | Exists | To write | Risk |
| --- | --- | --- | --- | --- |
| 0 | Run own code on the board | Done from the console: the BL2 partition table defect leads to the vendor U-Boot prompt, where programs and a kernel are loaded over the serial line and started with `go` ([secure-boot.md](secure-boot.md)) | A start that needs no operator on the console | Medium |
| 1 | Validate the instruction set | `isaprobe`, `cpuinfo` and `sfu-probe isa` run on the board ([cpu.md](cpu.md#measured-on-the-board)) | `wait` is not probed | Low |
| 2 | Toolchain | [`toolchain/`](../toolchain/README.md) | Nothing blocking; an upstream submission of the LLVM fix | Low |
| 3 | First kernel messages | [`linux/`](../linux/README.md): Taroko CPU, CCTL caches, early console, timer, device tree; on the board | Nothing | Low |
| 4 | Shell on an initramfs | Interrupt aggregators, Lexra vectored interrupts, UART, GPIO watchdog; on the board | Whether the external watchdog can reset the board ([hardware.md](hardware.md#reset-and-watchdog)) | Low |
| 5 | Flash and UBI | spi-mem driver of the flash controller, read-only use of the vendor bad block table, I2C; reads on the board | UBI; flash writes, on a clone first. Never write `ssb`, `image0` or `fbxserial` | Medium |
| 6 | Both SFP cages visible | `sff,sfp` cage of the user port through the I2C multiplexer; on the board an empty cage is reported as such and a passive cable is identified from its EEPROM | An optical module; the cage of the PON side | Low |
| 7 | First frame on Ethernet | Port 3 through the XRAM path, emulated | Confirmation on the board; port 3 has no socket on this board ([hardware.md](hardware.md#test-point-row)) | Medium |
| 8 | User port at 10G | Network engine driver ([`linux/`](../linux/README.md#user-port)): forwarding engine, queue manager, transmit DMA, PCS and SerDes bring-up, phylink. On the board, given the analogue settings of the SerDes, it links at 10GBASE-R and 1000BASE-X over a passive cable and carries traffic both ways without loss | An optical module; throughput, bounded by the CPU path; the analogue settings stay board tuning data, outside this repository | Medium: undocumented analogue settings |
| 9 | Switching between the user port and the PON | Table formats of the forwarding engine | Forwarding engine as a DSA switch using the CPU tag | High |
| 10 | 10G-EPON link | Register description of the MAC, MPCP block, encryption core, PON SerDes ([pon.md](pon.md)) | MAC driver: listen-only first, transmission behind an explicit permission, no automatic re-arming; OAM frames on a network device; registration, keys, queues and traffic commands for the daemon | Very high |
| 11 | Registration on the operator's network | [`oamd/`](../oamd/README.md) | Its `Platform` implementation on the MAC driver; the optical module reads; a first capture of this ONU on the line | Very high, and operational: measure the optical silence first |
| 12 | OpenWrt target | `realtek` target (ONU sub-target `rtl960x`) as a template | Target, `CPU_TYPE` for MIPS II without MIPS32 instructions, image recipes for the chosen boot chain | Low to medium |

Steps 1 and 2 can start as soon as a prompt or a shell exists on the vendor system. Steps 3 onwards need a way to boot an unsigned kernel.

## Kernel

### CPU

Done in [`linux/`](../linux/README.md), on the R3000 code path of mainline: a `CPU_TAROKO` type with the R3000 TLB (ASID in bits 11:6 of EntryHi), `ll/sc` and the CP0 counter; cache maintenance through CCTL and the `cache` Hit operations; the thread pointer kept in TLPTR, with `rdhwr` emulated in the fault path; an irqchip for the eight Lexra vectored interrupts; the timer on CP0 line 7 at the CPU clock; no `sync` unless the core turns out to have it. The assumptions to check on the board are listed in [the kernel README](../linux/README.md#status).

### Platform drivers

| Block | This repository | Mainline Linux | Upstream U-Boot | Operator kernel tree |
| --- | --- | --- | --- | --- |
| UART | Written | Two Cortina UART drivers under review, none merged | `serial_cortina` (same 12-register layout) | Listed |
| GPIO | Written | None; `gpio-mmio` covers direction and data | `cortina_gpio` | |
| I2C | Written | None | `i2c-cortina` | Listed |
| Watchdog | `gpio_wdt` for the external one | `gpio_wdt` | `cortina_wdt` | Listed |
| Serial NAND controller | Written (spi-mem) | None | `ca_sflash` | Listed, as an spi-mem driver |
| Interrupt aggregators | Written | None; a generic chip fits (status, mask) | | Listed |
| Lexra vectored interrupts | Written | None | | Listed |
| Reset | `reset-simple` with two compatibles (block resets, built-in PHY) | `reset-simple` fits | | |
| Pin control | | None; one bit per pin selects GPIO | | Listed |
| Thermal, eFuse | | None | | Thermal listed |
| Network engine, port 3, MDIO, built-in PHY | Written (XRAM path; PHY in Rust) | None | `cortina_ni`, `ca_phy` (Presidio) | Listed: a simple NI driver, MDIO, integrated PHY |
| QM, DMA LSO, forwarding engine, XFI PCS | | None | None | Not listed |
| EPON MAC | | None | None | Not listed |

"Operator kernel tree" refers to the Kconfig and Makefile entries for a `MACH_CORTINA_SATURN` machine found in the kernel patches the operator publishes for its gateways. The driver sources themselves are not published.

### Device tree

The vendor device tree uses KSEG1 virtual addresses, overlapping nodes and a wrong address for one interrupt aggregator. The one in [`linux/dts/`](../linux/dts) is written with physical addresses, from [`regs/`](../regs/README.md).

### Rust

Rust is the default for userspace: the OAM daemon, the tools, the payloads. In the kernel, `CONFIG_RUST=y` builds and runs under emulation with the series of [`linux/`](../linux/README.md) ([cpu.md](cpu.md#rust-in-the-kernel)). Only drivers made of platform, MMIO and PHY code are possible in Rust today; the interrupt controllers, GPIO, flash, I2C, MDIO and network drivers need abstractions that do not exist yet. The next network driver (step 8) is the natural first user of a `net_device` abstraction.

## Bootloader

- BL2 checks U-Boot against the root digest in the OTP, and U-Boot checks the kernel against its own key. A free U-Boot or kernel in the flash needs either a unit whose OTP root digest is blank, or a way past BL2 (see [secure-boot.md](secure-boot.md)).
- Short of that, a free kernel is loaded in RAM by the vendor U-Boot from its prompt, with `loady` or `tftpboot`, and started with `go`. The vendor U-Boot has no `bootm` command and `go` passes no device tree: the kernel of [`linux/`](../linux/README.md) is built as a raw image with its device tree inside, and this path runs under emulation with the unmodified vendor U-Boot. From a root shell on the vendor system, a kernel module would be needed: there is no `kexec`.
- [`u-boot/`](../u-boot/README.md) ports upstream U-Boot to this SoC: BL2 already trains the DDR, so the port is a minimal Taroko CPU (MIPS II code, R3000 exception vectors, caches through CCTL), the Cortina UART driver of the Presidio board and its serial flash driver with the accesses rewritten. On the board it sits in the firmware package in place of the vendor U-Boot, reads the serial NAND and starts the kernel from power-on with nothing typed; BL2 only loads it once its image check is passed ([secure-boot.md](secure-boot.md)).

## Packet engine

The second core is not needed: the vendor firmware does not start it on this board, and the switching path does not depend on it ([network.md](network.md#packet-engine)).

## What remains

- A start that needs no operator on the console.
- The list of assumptions of the kernel of [`linux/`](../linux/README.md#status) that the board has not answered yet.
- A link and frames on the user port at 10G: a module in the cage and the analogue settings of the SerDes.
- The EPON MAC driver, the `Platform` implementation of `oamd`, the optical silence measurement, then a first registration.
- OpenWrt, then a boot chain without the vendor bootloaders where the OTP allows it.
