# saturn-sfu

Open-source Linux support for the Cortina Access "Saturn SFU" PON SoC family (CA8271x), built from source only.

## Goals

- Boot a current Linux kernel on CA8271x hardware without vendor binaries.
- Provide an OpenWrt target.
- Bring up the 10G UNI and the 10G-EPON MAC with free drivers.
- Document the SoC: memory map, registers, boot flow.

## Status

Documentation, tooling and code. On the board: U-Boot, the kernel and the OpenWrt image of this repository run from a cloned flash chip, and the unit registers on a line, routes in hardware and links its user port at 10G.

| Area | State |
| --- | --- |
| Vendor firmware | Boot chain, on-flash structures, signatures and the bank 0 system described from a flash dump and the boot console |
| Chain of trust | Every signature located and its coverage known; the root of trust is a digest in the OTP |
| Running own code | A partition table defect, present in BL1 and BL2 and used on the board on a cloned flash chip, starts the BL2, the U-Boot and the kernel of this repository from the flash; factory mode and its root shell are described, not tried |
| Registers | Machine-readable database for GLOBAL, PER, interrupts, packet engine, network engine, XFI, EPON and the board wiring |
| Serial NAND | Chip behaviour, read modes and what a cloned chip has to reproduce; raw dump and clone tooling |
| CPU and toolchain | Core identified as an RLX5281 derivative in R3000 mode, instruction set measured on the board in kernel and user mode; reproducible LLVM, musl and Rust toolchain with Lexra thread pointer support, tests pass under a Taroko CPU model |
| Kernel | Mainline series: CPU, platform, console, interrupts, GPIO, serial NAND, I2C, management Ethernet, network engine, Rust. On the board it boots to a shell, reads the flash and brings the network engine up, with the user port and the PON in service |
| Network engine | CPU paths, CPU tag, forwarding tables and XFI described from the vendor driver; driver for the 10G user port written; on the board it links at 10GBASE-R and 1000BASE-X over a passive cable, carries traffic to the CPU and routes in the layer-3 engine (flow table offload) between VLANs of the user port and between the user port and the PON; bridging between ports not written |
| PON | EPON MAC, MPCP, encryption core and laser switches described; OAM daemon and MAC driver: the unit registers on a 10G-EPON line, is provisioned by the OLT and routes user traffic between the user port and the PON in the layer-3 engine, 4.6 Gbit/s downstream on four TCP connections and 840 Mbit/s upstream; the driver watches the transmit-detect line of the optical module and trips the port on a laser held on |
| Boot loader | Upstream U-Boot series: on the board it replaces the vendor U-Boot in the flash, is entered by BL2, checks a FIT image read from the serial NAND and starts the kernel with its device tree, with nothing typed, falling back on a second copy; it receives an image over the serial line and writes it to the flash |
| OpenWrt | Target for Linux 7.4, images built by one script: on the board it runs from the flash as ONU and router, updates with `sysupgrade`, falls back on a recovery system, and registers on the PON with the address given in its web interface |
| Payloads | Read-only probes for the vendor U-Boot prompt and a root shell, tested in a simulator and run on the board |

## Documentation

| Page | Content |
| --- | --- |
| [docs/building.md](docs/building.md) | **Start here to run it**: build and install a free firmware, from a stock unit, end to end |
| [docs/free-line.md](docs/free-line.md) | **On a Free line**: which values to set, and where to find them |
| [docs/hardware.md](docs/hardware.md) | Board, parts, test points, console, GPIO, watchdog |
| [docs/measurements.md](docs/measurements.md) | Raw bench measurements |
| [docs/serial-nand.md](docs/serial-nand.md) | The serial NAND chip, its read modes and ECC, what the boot stages expect, cloning |
| [docs/soc.md](docs/soc.md) | CA8271A overview: clocks, address views, interrupts |
| [docs/cpu.md](docs/cpu.md) | The Taroko core, its instruction set, toolchain, kernel and emulation consequences |
| [docs/boot.md](docs/boot.md) | Boot stages, U-Boot behaviour and commands, flash layout |
| [docs/secure-boot.md](docs/secure-boot.md) | What each stage verifies, OTP, BL2 partition table parser and monitor, one-shot register, factory mode |
| [docs/flash-format.md](docs/flash-format.md) | Firmware image package, image tag, serial data |
| [docs/firmware.md](docs/firmware.md) | The vendor system booted from bank 0, factory mode |
| [docs/network.md](docs/network.md) | Network engine, ports, CPU paths and tag, forwarding engine, XFI, EPON MAC |
| [docs/pon.md](docs/pon.md) | Registration, DPoE and operator OAM, what the OLT expects, encryption, pushed updates, laser safety, other PON standards |
| [docs/porting.md](docs/porting.md) | What exists, roadmap for the kernel, the drivers and the bootloader |

## Target hardware

| Device | SoC | Notes |
| --- | --- | --- |
| Free F-MDONU05A | CA8271A | Reference board, see [docs/hardware.md](docs/hardware.md) |

The PON optics of this board are in a cage and the SoC also has GPON, XG-PON and XGS-PON modes, so another module could make it usable on other networks. Only 10G/1G-EPON is supported today: see [docs/pon.md](docs/pon.md#other-pon-standards-and-other-modules).

## Layout

| Path | Content |
| --- | --- |
| `docs/` | Board, SoC, CPU, boot chain, network and PON documentation, see above |
| [`build-all.sh`](docs/building.md#4-build-the-parts) | Builds every image from nothing |
| [`bl2/`](bl2/README.md) | Second boot stage in Rust: DDR3 bring-up, serial loader, start of U-Boot |
| [`regs/`](regs/README.md) | Machine-readable register descriptions, the single source for headers and register documentation, with a validator |
| [`toolchain/`](toolchain/README.md) | Reproducible C and Rust toolchain for the Taroko core (Docker image), `isacheck` instruction set gate, tests, patches of a full-system QEMU machine |
| [`linux/`](linux/README.md) | Kernel port: the drivers, device trees and defconfig as files, the changes to mainline as patches; initramfs with the service of the PON line, build image |
| [`oamd/`](oamd/README.md) | OAM daemon in Rust: protocol library, ONU state machine, simulated OLT, Linux daemon |
| [`tools/`](tools/README.md) | `sfu-flash`: flash dump inspection, signature verification, firmware package re-signing, serial NAND raw dumps and clone images, whole-flash images; `boot-sim`: the boot ROM and BL2 run on a flash image, in emulation |
| [`tools/payloads/`](tools/payloads/README.md) | Read-only probes for the vendor U-Boot prompt and for a root shell, host tool, simulator bench |
| [`u-boot/`](u-boot/README.md) | U-Boot patch series against upstream: Taroko CPU, platform, serial NAND, GPIO, I2C, watchdog, checked boot of the kernel from the flash |
| [`openwrt/`](openwrt/README.md) | OpenWrt target, and the script that builds its images |

## Disclaimer

This is an independent project, not affiliated with or endorsed by any vendor or operator. All trademarks belong to their respective owners. No vendor firmware, binary or source code is distributed here; the [serdes settings](openwrt/README.md#serdes-settings) of the board are register values taken from the vendor firmware.

## Licence

The `SPDX-License-Identifier` line of each source file gives its licence: version 2 of the GNU General Public License, "or later" where the line says so. The text is in [`LICENSE`](LICENSE).
