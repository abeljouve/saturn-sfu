# Porting roadmap

The goal is a firmware for the CA8271A built from source only: a current kernel, then an OpenWrt target, with the user port at 10G and the 10G-EPON MAC driven by free code. This page lists the steps, what exists in this repository and upstream, and what remains to be written. To build and install what exists, see [building.md](building.md). The facts it relies on are in [cpu.md](cpu.md), [soc.md](soc.md), [network.md](network.md) and [pon.md](pon.md).

On the board, from power-on and with nothing typed, [the U-Boot of this repository](../u-boot/README.md) starts the kernel of [`linux/`](../linux/README.md) from the flash; the bare-metal probes of [`tools/payloads/`](../tools/payloads/README.md) run from the vendor U-Boot prompt ([secure-boot.md](secure-boot.md)). The kernel boots to the shell of its initramfs, with the console working in both directions. Its serial NAND driver finds the vendor bad block table and reads partitions back as they were written; the I2C master, its multiplexer and the GPIO lines answer; the network engine driver comes up, the user port links at 10GBASE-R and at 1000BASE-X over a passive cable, the PON port registers on a line with the OAM daemon of [`oamd/`](../oamd/README.md), and the layer-3 engine routes between the two ports in hardware. Port 3 has no socket. "Emulated" below means run under QEMU, on models written from the same understanding of the hardware as the code; "on the board" means measured there.

## What exists

| Directory | Content | State |
| --- | --- | --- |
| [`regs/`](../regs/README.md) | Machine-readable registers: GLOBAL, PER, interrupts, packet engine, network engine, XFI, EPON, board wiring | Validated by its checker |
| [`toolchain/`](../toolchain/README.md) | Reproducible C and Rust toolchain for the Taroko core, `isacheck` | Test suite passes under the user-mode `Taroko` CPU model |
| [`u-boot/`](../u-boot/README.md) | Port of upstream U-Boot: FIT images read from the flash, a spare copy, a count of the starts nobody confirms | Starts the board from power-on |
| [`linux/`](../linux/README.md) | Kernel port on mainline: CPU, platform, UART, interrupt controllers, pin multiplexing, GPIO, serial NAND, I2C, MDIO, management Ethernet on port 3, built-in PHY, the network engine with the user port, the PON port and the layer-3 engine (Rust), Rust for MIPS, device trees, defconfig | Runs on the board; routes in hardware on a line |
| [`oamd/`](../oamd/README.md) | OAM daemon in Rust: clause 57 discovery, DPoE, key exchange, operator OAM, refusals of pushed updates and resets | Full dialogue against a simulated OLT; on the board, through the kernel driver, it registers the unit on a line and is provisioned by the OLT |
| [`tools/payloads/`](../tools/payloads/README.md) | Read-only probes for the vendor U-Boot prompt (`go`) and for a root shell: instruction set, CPU registers, memory dump over the console, watchdog, flash backup over the network | Run on the board |
| [`openwrt/`](../openwrt/README.md) | OpenWrt target: toolchain options for the core, image recipes | Runs from the flash of the board, as ONU and router |
| [`tools/sfu-flash`](../tools/README.md) | Flash dump inspection, signature verification, re-signing with zero counters, serial NAND raw dumps and clone images | Used on the dump of the reference unit |

The project also has a full-system QEMU machine for the platform, described in [cpu.md](cpu.md#emulation) and published as patches in [../toolchain/patches/qemu-system](../toolchain/patches/qemu-system).

## Steps

| # | Step | Exists | To write | Risk |
| --- | --- | --- | --- | --- |
| 0 | Run own code on the board | Done from the console: the BL2 partition table defect leads to the vendor U-Boot prompt, where programs and a kernel are loaded over the serial line and started with `go` ([secure-boot.md](secure-boot.md)); [the U-Boot of this repository](../u-boot/README.md) then starts a kernel from the flash at power-on, with nothing typed | Nothing | Low |
| 1 | Validate the instruction set | `isaprobe`, `cpuinfo` and `sfu-probe isa` run on the board ([cpu.md](cpu.md#measured-on-the-board)) | `wait` is not probed | Low |
| 2 | Toolchain | [`toolchain/`](../toolchain/README.md) | Nothing blocking; an upstream submission of the LLVM fix | Low |
| 3 | First kernel messages | [`linux/`](../linux/README.md): Taroko CPU, CCTL caches, early console, timer, device tree; on the board | Nothing | Low |
| 4 | Shell on an initramfs | Interrupt aggregators, Lexra vectored interrupts, UART, GPIO watchdog; on the board | Whether the external watchdog can reset the board ([hardware.md](hardware.md#reset-and-watchdog)) | Low |
| 5 | Flash and UBI | spi-mem driver of the flash controller, read-only use of the vendor bad block table, I2C; on the board, OpenWrt runs from UBI and `sysupgrade` writes the flash of a cloned chip | Nothing. Never write the original chip | Low |
| 6 | Both SFP cages visible | `sff,sfp` cage of the user port through the I2C multiplexer; on the board an empty cage is reported as such and a passive cable is identified from its EEPROM | An optical module; the cage of the PON side | Low |
| 7 | First frame on Ethernet | Port 3 through the XRAM path, emulated | Confirmation on the board; port 3 has no socket on this board ([measurements.md](measurements.md#test-point-row-next-to-the-soc)) | Medium |
| 8 | User port at 10G | Network engine driver ([`linux/`](../linux/README.md#user-port)): forwarding engine, queue manager, transmit DMA, PCS and SerDes bring-up, phylink. On the board, with the analogue settings carried by the device trees of the [OpenWrt target](../openwrt/README.md#serdes-settings), it links at 10GBASE-R and 1000BASE-X over a passive cable and carries traffic both ways without loss | An optical module | Medium: undocumented analogue settings |
| 9 | Switching between the user port and the PON | Routing in hardware by the layer-3 engine between the two ports: IPv6, IPv4 through NAT and through an IPv4-in-IPv6 tunnel ([`linux/`](../linux/README.md#routing-in-hardware)); table formats of the forwarding engine | Bridging between two front ports in hardware; the forwarding engine as a DSA switch using the CPU tag | Medium |
| 10 | 10G-EPON link | MAC driver, part of the network engine driver ([`linux/`](../linux/README.md#pon-port)): listening, then transmission behind explicit permissions, independent gates and a laser watch; OAM frames on network devices; registration, keys, queues and traffic commands for the daemon | The classification rules and the queues the OLT provisions, applied in hardware | High |
| 11 | Registration on the operator's network | [`oamd/`](../oamd/README.md) on the MAC driver: the unit registers, is provisioned and carries user traffic on a line ([`linux/`](../linux/README.md#on-a-line)) | The measurement of the optical silence with a power meter | Operational: your own line only |
| 12 | OpenWrt target | [`openwrt/`](../openwrt/README.md): target, toolchain options for MIPS II without MIPS32 instructions, image recipes, network engine drivers, OAM daemon and line service; runs from the flash on a registered line | Start confirmation without `/dev/mem` | Low |

## Kernel

### CPU

Done in [`linux/`](../linux/README.md), on the R3000 code path of mainline: a `CPU_TAROKO` type with the R3000 TLB (ASID in bits 11:6 of EntryHi), `ll/sc` and the CP0 counter; cache maintenance through CCTL and the `cache` Hit operations; the thread pointer kept in TLPTR, with `rdhwr` emulated in the fault path; an irqchip for the eight Lexra vectored interrupts; the timer on CP0 line 7 at the CPU clock; no `sync` unless the core turns out to have it. The assumptions to check on the board are listed in [the kernel README](../linux/README.md#status).

### Platform drivers

| Block | This repository | Mainline Linux | Upstream U-Boot | Operator kernel tree |
| --- | --- | --- | --- | --- |
| UART | Written | Two Cortina UART drivers under review, none merged | `serial_cortina` (same 12-register layout) | Listed |
| GPIO | Written | None; `gpio-mmio` covers direction and data | `cortina_gpio` | |
| I2C | Written | None | `i2c-cortina` | Listed |
| Watchdog | Written, in Rust, for the one of the SoC; `gpio_wdt` for the external one | `gpio_wdt` | `cortina_wdt` | Listed |
| Serial NAND controller | Written (spi-mem) | None | `ca_sflash` | Listed, as an spi-mem driver |
| Interrupt aggregators | Written | None; a generic chip fits (status, mask) | | Listed |
| Lexra vectored interrupts | Written | None | | Listed |
| Reset | `reset-simple` with two compatibles (block resets, built-in PHY) | `reset-simple` fits | | |
| Pin control | | None; one bit per pin selects GPIO | | Listed |
| Thermal, eFuse | Written, in Rust: a hardware monitoring device, and a read-only nvmem device | None | | Thermal listed |
| Network engine, port 3, MDIO, built-in PHY | Written (XRAM path; PHY in Rust) | None | `cortina_ni`, `ca_phy` (Presidio) | Listed: a simple NI driver, MDIO, integrated PHY |
| QM, DMA LSO, forwarding engine, XFI PCS | | None | None | Not listed |
| EPON MAC | | None | None | Not listed |

"Operator kernel tree" refers to the Kconfig and Makefile entries for a `MACH_CORTINA_SATURN` machine found in the kernel patches the operator publishes for its gateways. The driver sources themselves are not published.

### Device tree

The vendor device tree uses KSEG1 virtual addresses, overlapping nodes and a wrong address for one interrupt aggregator. Those of [the kernel series](../linux/README.md#device-trees) are written with physical addresses, from [`regs/`](../regs/README.md).

### Rust

The OAM daemon, the tools and the payloads are in Rust, and so are, in the kernel, the SoC identification, the built-in PHY, the management Ethernet, the network engine with the PON port and the layer-3 engine and the watchdog of the SoC ([cpu.md](cpu.md#rust-in-the-kernel)). The series brings the abstractions they need. The interrupt controllers, pin control, GPIO, flash, I2C and MDIO drivers are in C: the `kernel` crate has no abstraction for them.

## Bootloader

- The vendor BL2 checks U-Boot against the root digest in the OTP, and the vendor U-Boot checks the kernel against its own key. [`bl2/`](../bl2/README.md) replaces the vendor BL2: the boot ROM accepts it through a defect of its partition table parser (see [secure-boot.md](secure-boot.md)), it trains the DDR and starts the U-Boot of this repository. No vendor stage is left after the boot ROM.
- Without touching the flash, a free kernel is loaded in RAM by the vendor U-Boot from its prompt, with `loady` or `tftpboot`, and started with `go`. The vendor U-Boot has no `bootm` command and `go` passes no device tree: the kernel of [`linux/`](../linux/README.md) is built as a raw image with its device tree inside, and this path runs under emulation with the unmodified vendor U-Boot. From a root shell on the vendor system, a kernel module would be needed: there is no `kexec`.
- [`u-boot/`](../u-boot/README.md) ports upstream U-Boot to this SoC: the previous stage trains the DDR, so the port is a minimal Taroko CPU (MIPS II code, R3000 exception vectors, caches through CCTL), the Cortina UART driver of the Presidio board and its serial flash driver with the accesses rewritten. On the board it sits in the firmware package in place of the vendor U-Boot, reads the serial NAND and starts the kernel from power-on with nothing typed.

## Packet engine

The second core is not needed: the vendor firmware does not start it on this board, and the switching path does not depend on it ([network.md](network.md#packet-engine)).

## What remains

- The list of assumptions of the kernel of [`linux/`](../linux/README.md#status) that the board has not answered yet.
- An optical module in the cage of the user port.
- The optical silence measurement; the classification rules of the OLT applied in hardware.
- A CPU path without copies. The network engine driver copies each frame once each way; handing the receive buffers to the stack and transmitting from the buffer of the stack would bring large frames close to the per-packet ceiling of the path (not measured). The checksum and segmentation offload of the transmit DMA are not used.
- Counters by station of the traffic routed in hardware: written, off by default, not tried on the board ([`linux/`](../linux/README.md#traffic-counters-of-the-stations)).
