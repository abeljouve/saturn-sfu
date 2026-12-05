# Linux on the Cortina Access Saturn SFU (CA8271x)

A first, minimal port of a current mainline Linux kernel to the Realtek RLX528x
"Taroko" core and the Cortina Access "Saturn SFU" platform, enough to reach a
console message and a shell on an initramfs. The code is built from source
only; no vendor binary is used or redistributed.

## What this is

The Taroko core (processor ID `0x0000dc02`) keeps the R3000 exception model and
a 64-entry R3000-style TLB, but adds MIPS II `ll/sc` and `movn/movz`, a cache
controlled through coprocessor 0 register 20 (CCTL) and the Hit cache
operations, and a Lexra extended coprocessor 0 register file. Mainline does not
recognise it; these patches add the CPU, the platform, and the drivers on the
path to a shell.

## Layout

| Path | Content |
| --- | --- |
| `patches/` | The series, as `git format-patch` against mainline |
| `dts/` | Device tree sources (also in the patches) |
| `configs/` | `cortina_saturn_defconfig` (also in the patches) |
| `initramfs/` | Recipe for a static busybox test initramfs |

## The series

Apply `patches/*.patch` in order onto a recent mainline tree
(`git am patches/*.patch`).

1. **MIPS: add Taroko CPU support.** Processor-ID recognition in
   `cpu-r3k-probe.c`, `CPU_TAROKO`, the `CPU_R3K_EXC` symbol carrying the R3000
   exception-return path (shared with `CPU_R3000`), a cache driver using CCTL
   and the Hit operations (`mm/c-taroko.c`), the Lexra register accessors
   (`asm/lexra.h`), and thread-pointer `rdhwr` emulation in the page-fault
   handler (that encoding faults rather than raising RI on this core). Built
   with `-march=mips2 -mno-branch-likely -mdivide-breaks`; `BUG_ON` uses
   `break`.
2. **Platform `MACH_CORTINA_SATURN`.** Device-tree boot (UHI: `a0 = -2`,
   `a1 = dtb`), CP0 timer at the CPU clock on IP7, early console, reset through
   the peripheral watchdog, write-buffer drain.
3. **UART driver** (`cortina,saturn-uart`) with earlycon.
4. **Interrupt aggregator** (`cortina,per-ictl`): status/mask, chained.
5. **GPIO driver**: four banks of 32 lines.
6. **SoC identification**: a minimal `platform` + MMIO driver, provided in both
   C and Rust (one is built).
7. **Device trees**: `ca8271a.dtsi` and the `f-mdonu05a` board, physical
   addresses, clean bindings.
8. **`cortina_saturn_defconfig`**.
9. **Rust for MIPS**: enable `HAVE_RUST` for little-endian 32-bit MIPS, add a
   MIPS branch to `generate_rust_target.rs` (soft-float, noabicalls, ISA from
   the CPU type), wire the generated target, and rename the `mips_instruction`
   typedef to `mips_insn` for bindgen.

## Build

With a MIPS II cross toolchain (little-endian, soft-float):

```sh
make ARCH=mips CROSS_COMPILE=mipsel-linux-gnu- cortina_saturn_defconfig
make ARCH=mips CROSS_COMPILE=mipsel-linux-gnu- vmlinux dtbs
```

This produces a MIPS little-endian `vmlinux` (o32, MIPS II) and
`arch/mips/boot/dts/cortina/f-mdonu05a.dtb`.

The kernel text stays within the instruction set the hardware is known to run:
MIPS I plus `ll/sc`, `movn/movz`, the `cache` operations and the Lexra
coprocessor 0 registers. `sync` is emitted by the generic barriers and is
assumed supported; no `mul`, `clz`, `madd`, `ext/ins`, `seb/seh`, `wsbh`,
`rotr`, branch-likely or trap-on-condition instruction is generated.

## Rust

The Rust support is source-complete but needs a Rust-capable toolchain
(`rustc` with a recent LLVM, and `bindgen`) that is not part of the minimal
cross image; build it where that toolchain is available. MIPS has no suitable
builtin `rustc` target, so the kernel's generated `target.json` is used, as on
x86.

## Test initramfs

`initramfs/build-initramfs.sh` builds a static busybox (MIPS II, soft-float)
against a musl sysroot and exported kernel headers, with an init that prints a
banner and opens a shell. See the comments in that script for the inputs.

## Loading on the board

Build a legacy uImage with load and entry address `0x80010000`, then from the
bootloader prompt:

```
loady 0x80010000            # or: tftpboot 0x80010000 <uImage>
bootm 0x80010000 - <dtb-address>
```

The entry is the raw image in KSEG0; the bootloader passes the device tree with
the UHI convention. The device tree may instead be built into the kernel.

## Status

Early. The kernel and device tree build and the instruction set has been
checked, but nothing here has been run on hardware yet. The vectored Lexra
interrupt controller, the serial-NAND controller and the Ethernet engine are
not done.
