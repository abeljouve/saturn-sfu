# Porting roadmap

The goal is a firmware for the CA8271A built from source only: a current kernel, then an OpenWrt target, with the user port at 10G and the 10G-EPON MAC driven by free code. This page lists the steps, what already exists upstream and what has to be written. The facts it relies on are in [cpu.md](cpu.md), [soc.md](soc.md), [network.md](network.md) and [pon.md](pon.md).

## Steps

| # | Step | Exists | To write | Risk |
| --- | --- | --- | --- | --- |
| 0 | Run own code on the board | Vendor U-Boot prompt in factory mode, root in factory mode, BL2 serial monitor (all untested, see [secure-boot.md](secure-boot.md)) | Nothing; a way in has to be confirmed on hardware | Blocking |
| 1 | Validate the instruction set | QEMU user mode for a first check | A static probe that runs each doubtful instruction and reports the signal; read the processor ID and `Config` registers | Low |
| 2 | Toolchain | GCC and LLVM with `mips2`, musl, Rust with a custom target ([cpu.md](cpu.md#consequences-for-a-compiler)) | Fixed compiler options, a check that rejects objects outside the validated instruction set, optional LLVM support for the Lexra thread pointer | Low |
| 3 | First kernel messages | Mainline R3000 support (`rfe`, R3000 TLB), `cevt-r4k` | Taroko CPU type and probe, CCTL caches, early console, a device tree with physical addresses | Medium: no JTAG, no emulator |
| 4 | Shell on an initramfs | | Lexra vectored interrupt controller, SoC interrupt aggregators, UART driver, early GPIO watchdog | Medium |
| 5 | Flash and UBI | SPI NAND core with W25N01GV support, UBI, UBIFS | spi-mem driver for the serial NAND controller; reset, pinctrl, GPIO, I2C drivers | Medium; never write `ssb`, `image0` or `fbxserial` |
| 6 | Both SFP cages visible | `sfp`, `i2c-mux-pca954x`, phylink | Device tree for the cages (EEPROMs, GPIOs) | Low |
| 7 | First frame on Ethernet | Upstream U-Boot `cortina_ni` for the XRAM path | Network driver: XRAM path first, then the QM path and DMA rings | High |
| 8 | User port at 10G | phylink | PCS and SerDes driver for XFI, speeds from the module EEPROM | High: undocumented analogue settings |
| 9 | Switching between the user port and the PON | DSA, switchdev, bridge offload | Forwarding engine as a DSA switch using the CPU tag ([network.md](network.md#cpu-tag-header-a)) | High |
| 10 | 10G-EPON link | Nothing free for this MAC | MAC driver: PON SerDes, MPCP block, LLIDs, upstream queues, decryption keys; interface to userspace | Very high |
| 11 | Registration on the operator's network | | OAM daemon in Rust: clause 57, DPoE, operator OAM, key exchange, identity ([pon.md](pon.md)) | Very high, and operational: listen-only until transmission is safe |
| 12 | OpenWrt target | `realtek` target (ONU sub-target `rtl960x`) as a template | Target, `CPU_TYPE` for MIPS II without MIPS32 instructions, image recipes for the chosen boot chain | Low to medium |

Steps 1 and 2 can start as soon as a shell exists on the vendor system. Steps 3 onwards need a way to boot an unsigned kernel.

## Kernel

### CPU

Mainline does not recognise the core. The R3000 code path is the base: its probe, `rfe` exception return and TLB code are reusable. To add, about 900 lines:

- a `CPU_TAROKO` type selecting the R3000 TLB, with `ll/sc`, the CP0 counter and a 64-entry TLB;
- cache maintenance through CCTL and the `cache` Hit operations;
- the thread pointer: emulation of `rdhwr` in the fault path, and TLPTR kept up to date for binaries that read it;
- an irqchip for the eight Lexra vectored interrupts;
- the timer on CP0 line 7 at the CPU clock.

An unmerged mainline RFC for the Lexra LX5280 and the GPL sources of Realtek's RLX kernels show the same changes.

### Platform drivers

| Block | Mainline Linux | Upstream U-Boot | Operator kernel tree |
| --- | --- | --- | --- |
| UART | Two Cortina UART drivers under review, none merged | `serial_cortina` (same 12-register layout) | Listed |
| GPIO | None; `gpio-mmio` covers direction and data | `cortina_gpio` | |
| I2C | None | `i2c-cortina` | Listed |
| Watchdog | `gpio_wdt` for the external one | `cortina_wdt` (same register sequence as the vendor reset path) | Listed |
| Serial NAND controller | None | `ca_sflash` (different size, to compare) | Listed, as an spi-mem driver |
| Interrupt aggregators | None; a generic chip fits (status, mask) | | Listed |
| Lexra vectored interrupts | None | | Listed |
| Reset | `reset-simple` fits (one bit per block, 1 holds in reset) | | |
| Pin control | None; one bit per pin selects GPIO | | Listed |
| Thermal, eFuse | None | | Thermal listed |
| Network engine, integrated PHY, MDIO | None | `cortina_ni`, `ca_phy` (Presidio) | Listed: a simple NI driver, MDIO, integrated PHY |
| XFI PCS, EPON MAC | None | None | Not listed |

"Operator kernel tree" refers to the Kconfig and Makefile entries for a `MACH_CORTINA_SATURN` machine found in the kernel patches the operator publishes for its gateways. The driver sources themselves are not published.

### Device tree

The vendor device tree uses KSEG1 virtual addresses, overlapping nodes and a wrong address for one interrupt aggregator. A new one has to be written with physical addresses, from [`regs/`](../regs/README.md).

### Rust

Rust is the default for userspace: OAM daemon, tools. In the kernel, Rust is not enabled for MIPS in mainline; an unmerged series does it with a MIPS II baseline, which suits this core. Only drivers made of platform, MMIO, interrupt and misc-device code are realistic in Rust today (eFuse, thermal, packet engine mailbox, PHY, a character device for the PON MAC). The interrupt controllers, GPIO, flash and network drivers need abstractions that do not exist yet.

## Bootloader

- BL2 checks U-Boot against the root digest in the OTP, and U-Boot checks the kernel against its own key. A free U-Boot or kernel in the flash needs either a unit whose OTP root digest is blank, or a way past BL2 (see [secure-boot.md](secure-boot.md)).
- Short of that, a free kernel can be loaded in RAM by the vendor U-Boot from its prompt, or by a kernel module of the vendor system (there is no `kexec`).
- A mainline U-Boot for this SoC is feasible: BL2 already trains the DDR. It needs a minimal Taroko CPU (MIPS II code, cache setup through CCTL) and the Cortina drivers of the Presidio board, adapted. Upstream U-Boot has no MIPS I or R3000 support.

## Emulation

QEMU has no CPU model for this core. A Saturn machine would need a Taroko CPU (`rfe`, R3000 MMU, Lexra CP0 registers) and the UART, interrupt aggregators, timer, GPIO and serial NAND of the SoC: about 2500 to 3000 lines. Until then, `qemu-mipsel` in user mode checks userspace binaries and the `malta` machine serves for generic kernel code.

## Packet engine

The second core is not needed: the vendor firmware does not start it on this board, and the switching path does not depend on it ([network.md](network.md#packet-engine)).
