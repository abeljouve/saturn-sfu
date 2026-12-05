# saturn-sfu

Open-source Linux support for the Cortina Access "Saturn SFU" PON SoC family (CA8271x), built from source only.

## Goals

- Boot a current Linux kernel on CA8271x hardware without vendor binaries.
- Provide an OpenWrt target.
- Bring up the 10G UNI and the 10G-EPON MAC with free drivers.
- Document the SoC: memory map, registers, boot flow.

## Status

Documentation and tooling stage. No code runs on the board yet.

| Area | State |
| --- | --- |
| Vendor firmware | Boot chain, on-flash structures, signatures and the bank 0 system described from a flash dump and the boot console |
| Chain of trust | Every signature located and its coverage known; the root of trust is a digest in the OTP |
| Running own code | Candidate ways in found by static analysis, none tested on hardware |
| Registers | Machine-readable database for GLOBAL, PER, interrupts and the board wiring |
| CPU and toolchain | Core identified as an RLX5281 derivative in R3000 mode; a MIPS II LLVM, GCC and Rust userspace toolchain needs no compiler patch |
| Kernel, network, PON | Not started; the work is listed in [docs/porting.md](docs/porting.md) |

## Documentation

| Page | Content |
| --- | --- |
| [docs/hardware.md](docs/hardware.md) | Board, parts, test points, console, GPIO, watchdog |
| [docs/measurements.md](docs/measurements.md) | Raw bench measurements |
| [docs/soc.md](docs/soc.md) | CA8271A overview: clocks, address views, interrupts |
| [docs/cpu.md](docs/cpu.md) | The Taroko core, its instruction set, toolchain and kernel consequences |
| [docs/boot.md](docs/boot.md) | Boot stages, U-Boot behaviour, flash layout |
| [docs/secure-boot.md](docs/secure-boot.md) | What each stage verifies, OTP, BL2 monitor, factory mode |
| [docs/flash-format.md](docs/flash-format.md) | Firmware image package, image tag, serial data |
| [docs/firmware.md](docs/firmware.md) | The vendor system booted from bank 0 |
| [docs/network.md](docs/network.md) | Network engine, ports, CPU paths, XFI, EPON MAC |
| [docs/pon.md](docs/pon.md) | ONU state machine, DPoE and operator OAM, encryption, pushed updates |
| [docs/porting.md](docs/porting.md) | Roadmap for the kernel, the drivers and the toolchain |

## Target hardware

| Device | SoC | Notes |
| --- | --- | --- |
| Free F-MDONU05A | CA8271A | Reference board, see [docs/hardware.md](docs/hardware.md) |

## Layout

| Path | Content |
| --- | --- |
| `docs/` | Board, SoC, CPU, boot chain, network and PON documentation, see above |
| `regs/` | Machine-readable register descriptions, the single source for headers and register documentation |
| `linux/` | Out-of-tree kernel drivers and device trees (empty for now) |
| `u-boot/` | Bootloader support (empty for now) |
| `openwrt/` | OpenWrt target (empty for now) |
| `oamd/` | Userspace OAM daemon (empty for now) |
| `tools/` | `sfu-flash`: flash dump inspection, signature verification, firmware package re-signing |

## Disclaimer

This is an independent project, not affiliated with or endorsed by any vendor or operator. All trademarks belong to their respective owners. No vendor firmware, binary or source code is distributed here.
