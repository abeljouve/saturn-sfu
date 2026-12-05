# saturn-sfu

Open-source Linux support for the Cortina Access "Saturn SFU" PON SoC family (CA8271x), built from source only.

## Goals

- Boot a current Linux kernel on CA8271x hardware without vendor binaries.
- Provide an OpenWrt target.
- Bring up the 10G UNI and the 10G-EPON MAC with free drivers.
- Document the SoC: memory map, registers, boot flow.

## Status

Documentation, tooling and code under emulation. Nothing has run on the board yet.

| Area | State |
| --- | --- |
| Vendor firmware | Boot chain, on-flash structures, signatures and the bank 0 system described from a flash dump and the boot console |
| Chain of trust | Every signature located and its coverage known; the root of trust is a digest in the OTP |
| Running own code | Three candidate ways in, found by static analysis and run in emulation (factory mode with the U-Boot prompt and a root shell, a BL2 partition table defect); none tried on hardware |
| Registers | Machine-readable database for GLOBAL, PER, interrupts, packet engine, network engine, XFI, EPON and the board wiring |
| Serial NAND | Chip behaviour, read modes and what a cloned chip has to reproduce; raw dump and clone tooling |
| CPU and toolchain | Core identified as an RLX5281 derivative in R3000 mode; reproducible LLVM, musl and Rust toolchain with Lexra thread pointer support, tests pass under a Taroko CPU model |
| Kernel | Mainline series: CPU, platform, console, interrupts, GPIO, serial NAND, I2C, management Ethernet, Rust; boots to a shell with networking under emulation |
| Network engine | CPU paths, CPU tag, forwarding tables and XFI described from the vendor driver; 10G user port and switching drivers not written |
| PON | EPON MAC, MPCP, encryption core and laser switches described; OAM daemon written and run against a simulated OLT; no MAC driver yet |
| Payloads | Read-only probes for the vendor U-Boot prompt and a root shell, tested in a simulator |

## Documentation

| Page | Content |
| --- | --- |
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
| [docs/pon.md](docs/pon.md) | Registration, DPoE and operator OAM, what the OLT expects, encryption, pushed updates, laser safety |
| [docs/porting.md](docs/porting.md) | What exists, roadmap for the kernel, the drivers and the bootloader |

## Target hardware

| Device | SoC | Notes |
| --- | --- | --- |
| Free F-MDONU05A | CA8271A | Reference board, see [docs/hardware.md](docs/hardware.md) |

## Layout

| Path | Content |
| --- | --- |
| `docs/` | Board, SoC, CPU, boot chain, network and PON documentation, see above |
| [`regs/`](regs/README.md) | Machine-readable register descriptions, the single source for headers and register documentation, with a validator |
| [`toolchain/`](toolchain/README.md) | Reproducible C and Rust toolchain for the Taroko core (Docker image), `isacheck` instruction set gate, tests |
| [`linux/`](linux/README.md) | Kernel patch series against mainline, device trees, defconfig, test initramfs, build image |
| [`oamd/`](oamd/README.md) | OAM daemon in Rust: protocol library, ONU state machine, simulated OLT, Linux daemon |
| [`tools/`](tools/README.md) | `sfu-flash`: flash dump inspection, signature verification, firmware package re-signing, serial NAND raw dumps and clone images |
| [`tools/payloads/`](tools/payloads/README.md) | Read-only probes for the vendor U-Boot prompt and for a root shell, host tool, simulator bench |
| `u-boot/` | Bootloader support (empty for now) |
| `openwrt/` | OpenWrt target (empty for now) |

## Disclaimer

This is an independent project, not affiliated with or endorsed by any vendor or operator. All trademarks belong to their respective owners. No vendor firmware, binary or source code is distributed here.
