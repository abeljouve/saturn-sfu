<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# QEMU patches

These apply to QEMU 11.1.93.

| Patch | Build | What it adds |
| --- | --- | --- |
| `0001-target-mips-Taroko-CPU-model-and-o32-syscall-limit.patch` | user mode | The `Taroko` / `Taroko-rdhwr` CPU models and the o32 system-call limit, used by the toolchain image and `isacheck` (see [../../README.md](../../README.md#qemu)). |
| `0002-target-mips-rlx5281-system-CPU.patch` | full system | The `rlx5281` system CPU: the Taroko core on the MIPS R3000 exception base, 64-entry TLB, `rfe`, Lexra vectored interrupts and coprocessor-0 registers. |
| `0003-hw-mips-saturn-sfu-machine.patch` | full system | The `saturn-sfu` machine and the CA8271A device models (UART, GPIO, GLOBAL block, I2C with the PCA9544 multiplexer, serial NAND, network interface CPU path). |

Patch 0001 is for a **user-mode** QEMU (`qemu-mipsel`); patches 0002 and 0003
are for a **full-system** QEMU (`qemu-system-mipsel`). The two touch the MIPS
target differently (0001 adds the user-mode `Taroko` models, 0002 renames the
target CPU to `rlx5281`), so one source tree carries one build or the other,
not both. Build them from two checkouts.

## Build the full-system machine

```sh
git clone https://gitlab.com/qemu-project/qemu.git && cd qemu
git checkout v11.1.93            # or the matching snapshot
git apply .../0002-target-mips-rlx5281-system-CPU.patch
git apply .../0003-hw-mips-saturn-sfu-machine.patch
./configure --target-list=mipsel-softmmu
ninja -C build qemu-system-mipsel
```

## Run

The serial NAND is backed by a flash dump (the data area, without the spare
area), given with `-global saturn-spinand.dump=<dump>`. The vendor U-Boot
(`bl33.bin`, extracted from the dump with [`sfu-flash`](../../../tools/README.md))
is entered with `-bios`.

```sh
# Vendor U-Boot -> vendor kernel, normal boot
qemu-system-mipsel -M saturn-sfu -serial stdio -display none -no-reboot \
    -global saturn-spinand.dump=flash-data.bin -bios bl33.bin

# The kernel of ../../../linux to a shell with networking
qemu-system-mipsel -M saturn-sfu -serial stdio -display none -no-reboot \
    -bios bl33.bin -kernel image.fit -nic user
```

Options:

- `-global saturn-spinand.neutral-serial=on` blanks the `fbxserial` partition,
  so the console output carries no serial number or MAC and can be shared. The
  signature check then fails and the unit falls back to its test identity.
- `-global saturn-gpio.gpio6=0` drives GPIO6 low at power-on, which selects the
  factory test mode; `-global saturn-gpio.gpio7=0` forces image bank 0.
- `-machine saturn-sfu,bl2=<bl2.bin>` enters a BL2 image through a trampoline
  that skips DDR training (which needs the boot ROM): it reaches the
  partition-table parser and the authentication against the NAND and OTP
  models, but it is not a faithful BL2 boot and says nothing about DDR init.

The machine reaches the vendor U-Boot prompt and the vendor kernel login, and
runs the kernel of [`../../../linux`](../../../linux/README.md) to a shell with
the network up. It is a model checked against the current understanding of the
hardware, not the hardware itself; it does not model the PON datapath or the
DDR PHY.
