<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# Full-system QEMU machine

Three patches on QEMU 11.2.0 that add the platform to `qemu-system-mipsel`. The user-mode emulator of the toolchain image has [its own patch](../qemu), which gives the core another name and another instruction set check: one source tree carries one or the other.

| Patch | What it adds |
| --- | --- |
| `0001-target-mips-rlx5281-system-CPU.patch` | The `rlx5281` CPU: the Taroko core on the MIPS R3000 exception base, 64-entry TLB, `rfe`, Lexra vectored interrupts and coprocessor 0 registers. |
| `0002-hw-mips-saturn-sfu-machine.patch` | The `saturn-sfu` machine and the CA8271A device models (UART, GPIO, GLOBAL block, I2C with the PCA9544 multiplexer, serial NAND, network interface CPU path). |
| `0003-hw-mips-saturn-second-core.patch` | The second core of the machine: held at start until bits 19 and 21 of `GLOBAL` + `0x28` are cleared, the address translation units of both cores, the doorbells between them, its interrupt aggregator. Bits 18 and 20 hold the first core. The watchdog of the SoC, which keeps the reset word: a machine whose second core runs when it bites stops with a message, as the board does not start. Frames the transmit DMA sends past the forwarding decision to a CPU port come back in the queue of that port. The network engine as two programs and a router need it: the 10G port, the flooding decision, a pool and a queue for each CPU port. The EPON MAC, with a far end on a socket. |

## Build

```sh
git clone --depth 1 -b v11.2.0 https://gitlab.com/qemu-project/qemu.git && cd qemu
git apply .../qemu-system/*.patch
./configure --target-list=mipsel-softmmu --disable-docs --disable-tools
make qemu-system-mipsel
```

On macOS, add `--disable-curses` if the link fails on `_libiconv`.

## Run

The serial NAND is backed by a flash dump (the data area, without the spare
area), given with `-global saturn-spinand.dump=<dump>`. The vendor U-Boot
(`bl33.bin`, extracted from the dump with [`sfu-flash`](../../../tools/README.md))
is entered with `-bios`.

```sh
# Vendor U-Boot -> vendor kernel, normal boot
qemu-system-mipsel -M saturn-sfu -serial stdio -display none -no-reboot \
    -global saturn-spinand.dump=flash-data.bin -bios bl33.bin

# An image of ../../../build-all.sh, from its U-Boot on
qemu-system-mipsel -M saturn-sfu -serial stdio -display none \
    -global saturn-spinand.dump=flash-bl2-uboot-openwrt.bin -bios u-boot.bin

# The kernel of ../../../linux to a shell with networking
qemu-system-mipsel -M saturn-sfu -serial stdio -display none -no-reboot \
    -bios bl33.bin -kernel image.fit -nic user
```

The second core sees the memory through its translation unit, whose entries a program on the first core writes before it lets the core go ([the measured sequence](../../../tools/payloads/second-core/README.md)). The two cores are coherent in the model and `ll`/`sc` is atomic between them; on the chip neither holds: a program that relies on it runs here and fails there. The plugin `coherence` (`make contrib-plugins`, then `-plugin contrib/plugins/libcoherence.so -d plugin`) follows each line of the memory through the cached and uncached accesses of both cores, and reports a line read before the other core wrote it back, an old copy used, or a line both modified. It does not follow DMA nor instruction fetches.

Options:

- `-global saturn-spinand.neutral-serial=on` blanks the `fbxserial` partition,
  so the console output carries no serial number or MAC and can be shared. The
  signature check then fails and the unit falls back to its test identity.
- `-global saturn-gpio.gpio6=0` drives GPIO6 low at power-on, which selects the
  factory test mode; `-global saturn-gpio.gpio7=0` forces image bank 0.
- `-global saturn-ni.xfi=on -global saturn-ni.l2fe=on` make the user port wait
  for its PCS and serdes, and the frames for the tables of the forwarding
  engine, as on the board. `saturn-ni.uni-rate` is the line rate of the far
  end in Mbit/s.
- `-global saturn-ni.pon-fibre=signal` gives the PON port a signal, `olt` an OLT
  that registers it. With `-global saturn-ni.pon-peer=<peer>:<local>` the OLT
  is a program on UDP port `<peer>` of this machine: the frames the unit sends
  inside a grant go to it, those it sends come down on the link. It is told
  `EV registered`, `dropped`, `lit` and `unlit` (whether light can leave the
  module), and may send `CTL cut`, `light` or `dereg`. The supply of the module
  is GPIO 10. The OLT gives up a unit it has not heard for a second.
- `-machine saturn-sfu,bl2=<bl2.bin>` enters a BL2 image through a trampoline
  that skips DDR training (which needs the boot ROM): it reaches the
  partition-table parser and the authentication against the NAND and OTP
  models, but it is not a faithful BL2 boot and says nothing about DDR init.

The machine reaches the vendor U-Boot prompt and the vendor kernel login, and
runs the kernel of [`../../../linux`](../../../linux/README.md) to a shell with
the network up. It is a model checked against the current understanding of the
hardware, not the hardware itself; it does not model the PON datapath, the
link of the 10G user port (OpenWrt starts, without a network) or the DDR PHY.
What a system writes to the flash stays in the memory of QEMU: it survives
`system_reset` in the monitor, and is lost at the end.
