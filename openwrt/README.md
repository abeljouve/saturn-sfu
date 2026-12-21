# OpenWrt for the Cortina Access Saturn SFU (CA8271x)

An OpenWrt target, `saturn`, for boards built on the Cortina Access CA8271x "Saturn SFU" system-on-chip, with one board: the Free F-MDONU05A. Everything is built from source by the OpenWrt build system, toolchain included; no vendor binary is used.

The target follows the OpenWrt main branch, whose only kernel is Linux 6.18. Its kernel patches are the [kernel series](../linux) of this repository, written against a later mainline kernel, carried back to 6.18 (see [Kernel](#kernel)).

## Layout

| Path | Content |
| --- | --- |
| `target/linux/saturn/` | The target: `Makefile`, `config-6.18`, `patches-6.18/`, `dts/`, `image/`, `base-files/` |
| `toolchain/gcc/patches-15.x/` | GCC: `-mlexra` and `-mlexra-tls` |
| `toolchain/musl/patches/` | musl: thread pointer read from the Lexra TLPTR register |
| `patches/` | Changes to existing OpenWrt files: the `taroko` CPU type |
| `install.sh` | Copies the above into an OpenWrt tree and applies `patches/` |
| `Dockerfile` | Build environment |

## Build

OpenWrt needs a case-sensitive file system. In a Docker volume:

```sh
docker build -t saturn-openwrt-build .
docker volume create openwrt
docker run --rm -it -v openwrt:/build -v "$PWD":/saturn:ro saturn-openwrt-build bash
# inside the container
git clone https://github.com/openwrt/openwrt.git && cd openwrt
sh /saturn/install.sh .
cat > .config <<EOF
CONFIG_TARGET_saturn=y
CONFIG_TARGET_saturn_generic=y
CONFIG_TARGET_saturn_generic_DEVICE_freebox_f-mdonu05a=y
CONFIG_TARGET_ROOTFS_INITRAMFS=y
CONFIG_TARGET_INITRAMFS_COMPRESSION_XZ=y
EOF
make defconfig
make -j"$(nproc)"
```

The images are in `bin/targets/saturn/generic/`. With the xz-compressed initramfs, the raw initramfs kernel is about 13 MB (19 MB uncompressed). The kernel is built with `-O2`, the OpenWrt default; `CONFIG_KERNEL_CC_OPTIMIZE_FOR_SIZE=y` selects `-Os`.

## Toolchain

The core is a Realtek RLX528x "Taroko", a Lexra design: MIPS I with the MIPS II `ll`/`sc`, no FPU, no branch-likely and no conditional trap instruction, and a thread pointer kept by the kernel in the Lexra TLPTR register. OpenWrt builds its own GCC and musl; the target sets `CPU_TYPE := taroko`, which compiles everything, the GCC runtime libraries included, with:

| Option | Effect |
| --- | --- |
| `-march=mips2` | MIPS II: no MIPS32 instruction (`mul`, `clz`, `movn`/`movz`, `ext`/`ins`, `seb`/`seh`...) |
| `-msoft-float` | Set by OpenWrt for targets without an FPU; GCC is configured `--with-float=soft` |
| `-mno-branch-likely` | Set by OpenWrt for every MIPS target |
| `-mlexra` | New GCC option: no conditional trap (division checks and `__builtin_trap` use `break`), no branch-likely |
| `-mlexra-tls` | New GCC option: thread pointer read with `mflxc0 $3, $8` instead of `rdhwr $3, $29`; musl does the same in `__get_tp` |

The kernel reads none of these: its own Makefile builds it with `-march=mips2 -mno-branch-likely -mdivide-breaks`.

`rdhwr` still works: the kernel emulates it in its page fault and reserved instruction paths, at the cost of a trap per access. Binaries built by this toolchain do not use it.

### Instruction set check

Every binary of the image passes [`isacheck`](../toolchain/isacheck) (check the unstripped copies in `staging_dir/target-*/root-saturn`: the image copies have no section headers):

- the GCC and musl runtime libraries (`libgcc.a`, `libc.a`, `libstdc++.a`, `libatomic.a`, the `crt` objects), member by member: `user` profile;
- the executables and shared libraries of the root file system: `user` profile, apart from one data word in `ujail`, the MIPS16 and microMIPS breakpoint templates that `procd` keeps in `.text` and only copies into traced processes;
- the kernel modules: `kernel` profile. `vmlinux` keeps the forms described in [`../linux`](../linux#instruction-set), in code never reached on this core.

The user space holds MIPS I instructions, `ll`/`sc`, `sync` and `mflxc0 $8`, and no `rdhwr`, branch-likely, conditional trap, multiply-to-register, `clz` or FPU instruction.

## Kernel

`patches-6.18/` holds the series of [`../linux`](../linux), applied to Linux 6.18:

- the CPU, platform, interrupt, UART, GPIO, reset, serial flash, bad block table, I2C, MDIO and Ethernet patches apply to 6.18 unchanged, apart from the context of a few `Makefile` and `Kconfig` lines;
- the device tree lives in `dts/` and is appended to the kernel image (`CONFIG_MIPS_RAW_APPENDED_DTB`), as in other OpenWrt MIPS targets; the defconfig is replaced by `config-6.18`;
- Rust is left out: OpenWrt does not enable Rust in the kernel on MIPS, and the Rust support of the series targets the later kernel. The built-in PHY driver, written in Rust in the series, is replaced by a C driver with the same bring-up sequence; the SoC identification driver uses its C version;
- two fixes: the C SoC identification driver no longer claims the whole control block, which kept the reset controllers, and with them the Ethernet port, from probing; and the TLB patch of the series, `0016-MIPS-Taroko-flush-every-TLB-entry-the-refill-handler.patch`, which flushes every entry from the Wired register on, entries 0 to 7 included, so that a process never goes through a translation left by another.

The patches are refreshed against the OpenWrt kernel tree (generic OpenWrt patches applied first).

## Board support

| Item | State |
| --- | --- |
| Console | UART0, 115200 8N1 |
| Network | `lan` bridge on `eth0`, the port of the built-in gigabit PHY, static 192.168.1.1; Ethernet address read from the serial data partition |
| Watchdog | External watchdog on GPIO3, toggled by the kernel from early boot |
| Button | GPIO7 (low forces bank 0 in the vendor bootloader), polled and reported as `BTN_0` without an action |
| LEDs | None: the LED controller has no driver |
| I2C | Multiplexer and the EEPROMs of the PON module and of the SFP+ cage, read-only |

## Images

| File | Use |
| --- | --- |
| `*-initramfs-kernel.bin` | Raw kernel with the initramfs and the device tree appended, loaded and entered at `0x80010000` |
| `*-initramfs-bank.bin` | The same as a legacy uImage in an image bank of the vendor format (tag with a valid CRC and a blank signature) |
| `*-squashfs-sysupgrade.bin` | `sysupgrade` archive: kernel bank for the `kernel` partition, root file system for UBI |
| `*-squashfs-factory.ubi` | Content of the `ubi` partition: root file system and overlay volumes |

## Boot

The vendor bootloader verifies a signature over the whole image bank and reads no environment, so none of these images boots from the flash with an unmodified bootloader. What works depends on the access path:

1. **From the prompt of the vendor bootloader**, kernel in RAM. The image is received with `loady` (serial) or `tftpboot` (management port), then entered with `go`:

   ```
   loady 0x82000000
   cp.b 0x82000000 0x80010000 <size>
   go 0x80010000
   ```

   `go` passes no device tree: the kernel uses the one appended to it. Nothing is written to the flash. Each boot needs the prompt again.

2. **Vendor bootloader with its signature check disabled.** It boots a bank whose tag has a valid CRC, from RAM (`fbxboot memory` with `*-initramfs-bank.bin` at `0x85000000`) or from the flash. In normal mode it tries bank 1 first, then bank 0: the `kernel` partition starts where bank 1 does, so the kernel installed there by `sysupgrade` boots by default, and the vendor system in bank 0 stays the fallback (GPIO7 low forces it).

3. **Replacement bootloader.** A bootloader of our own can read the same `kernel` partition, or a FIT image in a UBI volume, and keep its environment in `uboot-env`.

## Flash layout

| Partition | Offset | Size | Access | Content |
| --- | --- | --- | --- | --- |
| `ssb` | 0x0000000 | 4 MiB | read-only | Vendor bootloaders |
| `uboot-env` | 0x0400000 | 1 MiB | read-only | Unused, kept for a future bootloader environment |
| `image0` | 0x0500000 | 47 MiB | read-only | Vendor image bank 0, kept as the fallback system |
| `kernel` | 0x3400000 | 16 MiB | read-write | Image bank: tag, device tree, kernel |
| `ubi` | 0x4400000 | 51 MiB | read-write | UBI: `rootfs` (squashfs), `rootfs_data` |
| `fbxserial` | 0x7700000 | 1 MiB | read-only | Signed serial data; the Ethernet address is read from it |

`kernel` and `ubi` cover the vendor `image1` and `userdata` partitions. The bad block table of the vendor firmware, in the last four blocks, is read and never written. UBI attaches `ubi` at boot only if it already holds a UBI image: a blank partition is not written.

## What is missing

- **10G user port**: XFI PCS and SerDes, the forwarding engine queues and DMA, then phylink and the `sff,sfp` cage on channel 2 of the I2C multiplexer (power on GPIO2, TX_DISABLE on GPIO4, presence on GPIO9).
- **PON**: 10G-EPON MAC driver, laser control, and the OAM daemon as an OpenWrt package. The PON module is never powered by this image (GPIO10 is left alone).
- **Rust packages**: OpenWrt selects the `mipsel-unknown-linux-musl` Rust target, a MIPS32r2 one; it needs the Taroko CPU settings and the TLPTR thread pointer before a Rust daemon can be packaged.
- **LEDs**: the LED controller on channel 3 of the multiplexer has no driver.
- **Management Ethernet**: the port of the built-in PHY has no connector on the F-MDONU05A, only test points.
