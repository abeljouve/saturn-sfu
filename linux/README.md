# Linux on the Cortina Access Saturn SFU (CA8271x)

A port of a current mainline Linux kernel to the Realtek RLX528x "Taroko" core and the Cortina Access "Saturn SFU" platform: console, interrupts, serial NAND, I2C, GPIO watchdog and Ethernet on the built-in gigabit PHY, with a shell on an initramfs. The code is built from source only; no vendor binary is used or redistributed.

## What this is

The Taroko core (processor ID `0x0000dc02`) keeps the R3000 exception model and a 64-entry R3000-style TLB, but adds MIPS II `ll/sc` and `movn/movz`, a cache controlled through coprocessor 0 register 20 (CCTL) and the Hit cache operations, and a Lexra extended coprocessor 0 register file that also holds eight vectored interrupts. Mainline does not recognise it; these patches add the CPU, the platform and its drivers.

## Layout

| Path | Content |
| --- | --- |
| `patches/` | The series, as `git format-patch` against mainline |
| `dts/` | Device tree sources (also in the patches) |
| `configs/` | `cortina_saturn_defconfig` (also in the patches) |
| `initramfs/` | Recipe for a static busybox test initramfs |
| `Dockerfile` | Kernel build image: the [toolchain image](../toolchain) plus `bindgen` and the image tools |
| `build-images.sh` | Builds the kernel and packages the boot images |

## The series

Apply `patches/*.patch` in order onto mainline (`git am patches/*.patch`).

| Patch | Content |
| --- | --- |
| MIPS: Taroko CPU | Processor ID in `cpu-r3k-probe.c`, `CPU_TAROKO`, `CPU_R3K_EXC` for the R3000 exception return path, R3000 TLB settings keyed on `CPU_R3K_TLB` (ASID field, page sizes), cache driver (`mm/c-taroko.c`), Lexra register accessors (`asm/lexra.h`), thread pointer in the Lexra TLPTR register and `rdhwr` emulation in the page fault path, no `sync` (`CPU_TAROKO_SYNC`), `break` for `BUG_ON` |
| MIPS: Saturn SFU platform | `MACH_CORTINA_SATURN`: device tree boot (UHI or built-in), CP0 timer on IP7 at the CPU clock, early console, restart, write buffer drain, CPU feature overrides |
| UART | `cortina,saturn-uart`, with earlycon |
| Interrupt aggregator | `cortina,per-ictl`: status and mask words, chained |
| Lexra vectored interrupts | `lexra,vectored-intc`: IP8 to IP15 through ESTATUS, ECAUSE and INTVEC |
| GPIO | Four banks of 32 lines |
| Rust for MIPS | `HAVE_RUST` for 32-bit little-endian MIPS, generated target specification, and what a MIPS build of the `kernel` crate needs |
| SoC identification | Minimal platform driver, in C and in Rust |
| Resets | Block resets and built-in PHY reset through `reset-simple` |
| Serial flash controller | `cortina,ca8271a-sflash`, spi-mem |
| Serial NAND bad block table | `nand-on-flash-bbt`: read-only use of the table the vendor firmware keeps in the last blocks |
| I2C master | `cortina,ca8271a-i2c` |
| MDIO bus | `cortina,ca8271a-mdio`: built-in PHY window and MDIO master |
| Management Ethernet | `cortina,ca8271a-ni`: gigabit port through the CPU packet memory of the network interface block |
| Built-in gigabit PHY | Rust PHY driver for `0x001cc900` |
| Rust network device abstractions | Network device, NAPI, socket buffers, a poll timer and phylib attachment, plus consumer-side reset and a syscon handle |
| Management Ethernet (Rust) | Rust rewrite of the management driver on those abstractions, beside the C one; a Kconfig choice selects which is built |
| Device trees | `ca8271a.dtsi` and the `f-mdonu05a` board |
| defconfig | `cortina_saturn_defconfig` |

## Build

Build the toolchain image, then the kernel build image:

```sh
(cd ../toolchain && ./build.sh)
docker build -t saturn-sfu/kernel-build .
```

In that image, from a patched tree:

```sh
make ARCH=mips CROSS_COMPILE=mipsel-linux-gnu- cortina_saturn_defconfig
make ARCH=mips CROSS_COMPILE=mipsel-linux-gnu- vmlinux dtbs
```

The C code is built by GCC (`-march=mips2 -mno-branch-likely -mdivide-breaks`), the Rust code by `rustc` with the target specification the build generates (`cpu = mips2`, `+mips4_32`, soft float). `build-images.sh` does the above and packages the result:

```sh
docker run --rm -v <kernel tree>:/linux -v <output>:/out -v "$PWD":/saturn \
    saturn-sfu/kernel-build /saturn/build-images.sh /linux /out [initramfs.cpio.gz]
```

| Output | Use |
| --- | --- |
| `vmlinux` | ELF kernel, for an emulator or a debugger |
| `vmlinux.bin` | Raw kernel, loaded and entered at `0x80010000` |
| `uImage` | The same in a legacy U-Boot image (no compression, not signed) |
| `f-mdonu05a.dtb` | Device tree |
| `isacheck.txt` | Instruction set report |

### Instruction set

The kernel stays within the instructions the vendor software runs on this core: MIPS I, `ll/sc`, `movn/movz`, the `cache` operations, `wait`, `rfe`, the TLB instructions and the Lexra coprocessor 0 registers. It contains no `sync`: barriers drain the write buffer with an uncached read, as the vendor kernel does (`CONFIG_CPU_TAROKO_SYNC` brings `sync` back). It contains no `eret` or `deret`, no multiply-to-register, count-leading-zeros, bit-field, byte-swap, branch-likely or trap-on-condition instruction, and no FPU instruction (`CONFIG_MIPS_FP_SUPPORT` is off: the platform has no FPU and its user space is soft-float). What `isacheck` still reports is `wait`, which the vendor kernel also contains and which is not used for idle, and coprocessor 0 accesses in code that is never reached on this core: `mfc0`/`mtc0` with a non-zero select (watch and memory attribute registers), one `mftr` and two MSA control register moves in exception handlers that are never installed.

### Rust

`CONFIG_RUST=y` is part of the defconfig. Written in Rust: the SoC identification driver (which also exists in C), the built-in PHY driver, and the management Ethernet driver. The last comes with a set of network device abstractions (network device allocation and registration, the `ndo_*` operations, NAPI receive, socket buffers, a poll timer and phylib attachment from the MAC side), plus a consumer-side reset control and a syscon register-map handle. The C and Rust Ethernet drivers sit side by side; a Kconfig choice selects which is built, and the defconfig selects the Rust one. The Rust rewrite runs the receive side with NAPI driven by a periodic timer.

The interrupt controllers, GPIO, the flash controller, the I2C master and the MDIO bus are in C: the kernel has no Rust abstraction yet for interrupt chips, `gpio_chip`, spi-mem controllers, I2C adapters or MDIO buses.

## Drivers

**Interrupts.** The CP0 lines carry the timer (IP7) and two aggregators (IP2, IP3). The network engine interrupts arrive on Lexra vector 4, through an aggregator of the SoC control block, then one inside the network interface block.

**Serial NAND.** The flash is handled by the generic serial NAND layer with the on-die ECC of the chip. The partitions of the vendor layout are all read-only in the board device tree; remove `read-only` from `image1` or `userdata` to write there, never from `ssb`, `image0` or `fbxserial`. The vendor firmware keeps a bad block table in the last four blocks and trusts it over the block markers: with `nand-on-flash-bbt` the kernel reads that table, skips the blocks it lists and reserves the blocks that hold it. The table is never written, so a block that Linux marks bad later is only known to Linux.

The flash controller driver sends single, dual and quad accesses. Bare opcodes, register accesses, page reads, quad reads, page program and its quad data phase use the access encodings the vendor bootloader uses; block erase goes through the generic encoding, which is the one of the page read and program execute commands.

**Ethernet.** `eth0` is gigabit port 3, whose PHY is built into the SoC. Frames go through the CPU packet memory of the network interface block: no forwarding engine, queue manager or DMA engine is involved, every frame is copied through uncached memory and one frame is transmitted at a time. It is a management interface. The driver takes the block out of reset, routes the port to the CPU and lets phylib manage the link; the PHY driver releases the PHY from reset and runs its bring-up sequence, so nothing depends on the bootloader having used the network. With `interrupts` in the device tree the driver is interrupt driven and a slow timer counts what the interrupts miss (`ethtool -S`, `irq_missed`); without, it polls. The 10G ports and the PON MAC are not supported.

**I2C.** One bus with a PCA9544 multiplexer: channel 0 carries the EEPROM of the PON optical module, channel 2 the one of the SFP+ cage of the user port (`at24`, read-only), channel 3 an LED controller without driver.

**Watchdog.** The external watchdog is kicked through GPIO 3 by `gpio_wdt`, from an early initcall and without waiting for user space.

## Test initramfs

`initramfs/build-initramfs.sh` builds a static busybox with the toolchain of this repository (MIPS II, soft float, musl, thread pointer in TLPTR) and an init that opens a shell on the console. Run it in the toolchain image; see the comments in the script.

## Booting

The kernel accepts two entry conventions: UHI (`a0 = -2`, `a1` = device tree address), and anything else, in which case it uses the device tree built into it. The entry point is the first word of the raw image.

### From the vendor bootloader prompt

The vendor bootloader has no `bootm`; it has `loady`, `tftpboot` and `go`. Load the raw image at its link address and jump to it:

```
loady 0x80010000            # then send vmlinux.bin with YMODEM
go 0x80010000
```

or, with a TFTP server on the gigabit port:

```
tftpboot 0x80010000 vmlinux.bin
go 0x80010000
```

`go` does not pass a device tree: the kernel uses its built-in one and the command line in it (`console=ttyS0,115200 earlycon`).

### From a bootloader with `bootm`

```
tftpboot 0x85000000 uImage
tftpboot 0x84f00000 f-mdonu05a.dtb
bootm 0x85000000 - 0x84f00000
```

### Under QEMU

With a QEMU that models the platform (machine `saturn-sfu`, CPU `rlx5281`):

```sh
qemu-system-mipsel -M saturn-sfu -display none -serial stdio -no-reboot \
    -kernel vmlinux -dtb f-mdonu05a.dtb \
    -global saturn-spinand.dump=<flash dump> -nic user
```

Add `-initrd initramfs.cpio.gz` when the initramfs is not built into the kernel.

## Status

Runs under emulation: the kernel boots to the shell with every driver above probed, reads the flash, finds the vendor bad block table, reads the EEPROMs behind the multiplexer and exchanges traffic on `eth0`. Nothing has been run on hardware yet. To check on a board first:

- the acknowledge polarity of the I2C controller and the interrupt semantics of the network interface block (the driver has a polling mode);
- the encoding of a flash access without address (first identification attempt of the serial NAND layer) and of the block erase;
- whether the core implements `wait` (the kernel does not use it for idle) and `sync`;
- the `rdhwr` behaviour and the CCTL cache semantics, which follow the analysis of the vendor kernel.
