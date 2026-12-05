# Linux on the Cortina Access Saturn SFU (CA8271x)

A port of a current mainline Linux kernel to the Realtek RLX528x "Taroko" core and the Cortina Access "Saturn SFU" platform: console, interrupts, serial NAND, I2C, GPIO watchdog, Ethernet on the built-in gigabit PHY and on the 10G user port behind the forwarding engine, the 10G-EPON port as a receiver whose transmitter stays gated, with a shell on an initramfs. The code is built from source only; no vendor binary is used or redistributed.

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
| Rust network device abstractions, second part | Interrupt handler of a network device, coherent DMA buffers, device naming, link management as a driver constant |
| Rust phylink abstraction | A MAC with a built-in PCS managed by phylink: interface mode changes, PCS link state, SFP cages |
| Network engine | `cortina,ca8271a-ne`: forwarding engine, traffic manager, CPU queue manager, CPU transmit DMA and the XFI ports (10G MAC, PCS, serdes), one network device per front port |
| Device trees | `ca8271a.dtsi` and the `f-mdonu05a` board in three variants (see [Device trees](#device-trees)) |
| defconfig | `cortina_saturn_defconfig` |
| Rust generic netlink commands | A generic netlink family that receives commands: attribute policy, handlers, replies, and a notifier of released sockets |
| Rust GPIO output line, reboot notifier | The consumer side of one output line described in a firmware node; a callback when the machine goes down |
| Rust network device abstractions, third part | A station address set by the driver; reads and writes of a system controller register |
| PON port | The EPON MAC, its controllers and its serdes in the network engine driver, receive only, with the control interface `saturn-epon` (see [PON port](#pon-port)) |
| Device trees, PON | The register range of the EPON MAC, and the `f-mdonu05a-pon` board variant |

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
| `f-mdonu05a.dtb` | Device tree, management port (the default built-in one) |
| `f-mdonu05a-uni.dtb` | Device tree, 10G user port following the module in its SFP cage |
| `f-mdonu05a-uni-10g.dtb` | Device tree, user port forced to 10GBASE-R |
| `f-mdonu05a-pon.dtb` | Device tree, user port and listening PON port |
| `isacheck.txt` | Instruction set report |

`CONFIG_FRAGMENT=<file>` in the environment of `build-images.sh` merges a configuration fragment over the defconfig.

### Instruction set

The kernel stays within the instructions the vendor software runs on this core: MIPS I, `ll/sc`, `movn/movz`, the `cache` operations, `wait`, `rfe`, the TLB instructions and the Lexra coprocessor 0 registers. It contains no `sync`: barriers drain the write buffer with an uncached read, as the vendor kernel does (`CONFIG_CPU_TAROKO_SYNC` brings `sync` back). It contains no `eret` or `deret`, no multiply-to-register, count-leading-zeros, bit-field, byte-swap, branch-likely or trap-on-condition instruction, and no FPU instruction (`CONFIG_MIPS_FP_SUPPORT` is off: the platform has no FPU and its user space is soft-float). What `isacheck` still reports is `wait`, which the vendor kernel also contains and which is not used for idle, and coprocessor 0 accesses in code that is never reached on this core: `mfc0`/`mtc0` with a non-zero select (watch and memory attribute registers), one `mftr` and two MSA control register moves in exception handlers that are never installed.

### Rust

`CONFIG_RUST=y` is part of the defconfig. Written in Rust: the SoC identification driver (which also exists in C), the built-in PHY driver, the management Ethernet driver and the network engine driver. The Ethernet drivers come with a set of network device abstractions: network device allocation and registration, the `ndo_*` operations, NAPI receive, socket buffers, a poll timer, an interrupt handler that is a method of the driver, coherent DMA buffers, phylib attachment from the MAC side and phylink for a MAC with a built-in PCS, plus a consumer-side reset control and a syscon register-map handle. The C and Rust management drivers sit side by side; a Kconfig choice selects which is built, and the defconfig selects the Rust one, which runs the receive side with NAPI driven by a periodic timer. The network engine driver only exists in Rust and is interrupt driven.

The interrupt controllers, GPIO, the flash controller, the I2C master and the MDIO bus are in C: the kernel has no Rust abstraction yet for interrupt chips, `gpio_chip`, spi-mem controllers, I2C adapters or MDIO buses.

## Drivers

**Interrupts.** The CP0 lines carry the timer (IP7) and three aggregators (IP2, IP3, and IP4 for the CPU queue manager). The interrupts of the network interface block arrive on Lexra vector 4, through an aggregator of the SoC control block, then one inside the block.

**Serial NAND.** The flash is handled by the generic serial NAND layer with the on-die ECC of the chip. The partitions of the vendor layout are all read-only in the board device tree; remove `read-only` from `image1` or `userdata` to write there, never from `ssb`, `image0` or `fbxserial`. The vendor firmware keeps a bad block table in the last four blocks and trusts it over the block markers: with `nand-on-flash-bbt` the kernel reads that table, skips the blocks it lists and reserves the blocks that hold it. The table is never written, so a block that Linux marks bad later is only known to Linux.

The flash controller driver sends single, dual and quad accesses. Bare opcodes, register accesses, page reads, quad reads, page program and its quad data phase use the access encodings the vendor bootloader uses; block erase goes through the generic encoding, which is the one of the page read and program execute commands.

**Ethernet.** `eth0` is gigabit port 3, whose PHY is built into the SoC. Frames go through the CPU packet memory of the network interface block: no forwarding engine, queue manager or DMA engine is involved, every frame is copied through uncached memory and one frame is transmitted at a time. It is a management interface. The driver takes the block out of reset, routes the port to the CPU and lets phylib manage the link; the PHY driver releases the PHY from reset and runs its bring-up sequence, so nothing depends on the bootloader having used the network. With `interrupts` in the device tree the driver is interrupt driven and a slow timer counts what the interrupts miss (`ethtool -S`, `irq_missed`); without, it polls.

**User port (10G).** The XFI ports and the PON MAC have no path to the CPU packet memory: their frames go through the forwarding engine, a traffic manager and a queue manager that stores them in memory buffers of a CPU port, and the CPU transmits through a DMA engine with an 8-byte tag naming the egress port. The network engine driver (`saturn_ne`) brings all of this up from reset and gives each front port of the device tree a network device. See [User port](#user-port) below.

**PON port.** The 10G-EPON MAC is brought up as a receiver. Its transmitter is gated at several independent levels and the driver contains no code that opens a gate unless it is built for it. See [PON port](#pon-port) below.

**I2C.** One bus with a PCA9544 multiplexer: channel 0 carries the EEPROM of the PON optical module, channel 2 the one of the SFP+ cage of the user port (`at24`, read-only), channel 3 an LED controller without driver.

**Watchdog.** The external watchdog is kicked through GPIO 3 by `gpio_wdt`, from an early initcall and without waiting for user space.

## User port

### What the driver programs

After reset the forwarding engine drops everything: its port tables read zero and nothing is flooded. The driver programs the least that carries frames between a front port and the CPU:

- the pipeline length, the receive multiplexer of the network interface block and the output selector of the layer-3 engine;
- the internal buffers and the egress scheduler of the traffic manager;
- the identity map from physical to logical source port, and the map from logical destination port to traffic-manager port;
- forwarding of frames whose VLAN has no entry (no VLAN is created) to one replication group, with address learning off, so that every frame is flooded to the members its source port may reach;
- one pair per front port: the port and a CPU port of its own are added to the group, and each may only reach the other.

The front ports are therefore independent interfaces, isolated from each other. Frames sent by the CPU carry a tag with the egress port and the bypass flag, and skip the forwarding decision. The pairing is the only forwarding rule: letting the hardware bridge two front ports is a change of the member maps (and of learning), which the driver does not do yet.

On the CPU side each port has the eight receive FIFOs and the interrupt of its CPU port, and one transmit ring. Both directions copy the frame, into and out of coherent memory: this path carries the traffic of the device itself, not the forwarded traffic. Checksum and segmentation offload of the DMA engine are not used.

`ethtool -S` shows, beside the counters of the driver, where frames die on the way: frames entering the forwarding engine and leaving it for the traffic manager, drop counters by cause, frames into the CPU queue manager and its drops, free buffers of the traffic manager, and the raw status words of the serdes and of the PCS.

### Line rate and SFP cage

An XFI port is a 10G MAC, a PCS and a serdes. The driver runs it at 10GBASE-R or 1000BASE-X and leaves the choice to phylink:

- with `sfp = <&...>` in the port node (`f-mdonu05a-uni.dts`), the kernel reads the module in the cage and asks for the rate it needs; modules can be swapped while the system runs. The cage is described by an `sff,sfp` node: I2C through channel 2 of the multiplexer, module presence on GPIO 9, transmit disable on GPIO 4. Its supply (GPIO 2) is switched on by a GPIO hog. The loss-of-signal and transmit-fault pins are not known to reach a GPIO; the link state comes from the PCS;
- without it (`f-mdonu05a-uni-10g.dts`), the port stays at the `phy-mode` of its node, 10GBASE-R, whatever the module or cable announces, and the carrier follows the PCS. This is the way to force 10G with a cable whose EEPROM says 1G. The transmitter of the cage is then enabled by a GPIO hog.

Changing the rate holds the MAC stopped, resets the PCS, selects its mode, writes the analog settings of the serdes, recalibrates, pulses the PCS reset and latches the speed code.

### Serdes analog settings

The serdes needs a list of register writes for each line rate (transmit amplitude and emphasis, receive equalisation, clocking). They are tuning data of the board and are **not** part of this repository. The driver takes them, for each port and rate, from the first of:

1. a property of the port node, `cortina,serdes-10gbase-r` or `cortina,serdes-1000base-x`: pairs of cells, offset in the serdes register page of the port and value;
2. a firmware file, `cortina/ca8271a-xfi<n>-10gbase-r.bin` or `cortina/ca8271a-xfi<n>-1000base-x.bin` (`<n>` is 0 for port 5): the same pairs as little-endian 32-bit words.

The writes are applied in order, one millisecond apart. Two registers are special: a write to offset `0x104` never sets the lane enable bit (the driver sets it at the end) and is followed by 30 ms, a write to `0x134` by 20 ms at 10G and 10 ms at 1G. The registers a list may contain are described in [`regs/ca8271a/xfi.json`](../regs/ca8271a/xfi.json) (block `xfi_serdes`): lane rate, transmit amplitude, pre- and post-emphasis and their enables, receive equaliser selection and filter value, and others whose role is not established.

Without a list the driver says so and leaves the serdes as it finds it. One way to obtain a list is to read the serdes page back on a unit whose link is up at the wanted rate, then feed it to the driver in ascending order:

```sh
# on the unit, link up; one "offset value" pair per line, both in hexadecimal
for o in $(seq 0 4 316); do
    printf '0x%03x %s\n' $o $(devmem $((0x1400c000 + o)))
done > xfi0.txt
# anywhere: the firmware file
while read o v; do
    for w in $o $v; do
        printf "$(printf '\\x%02x\\x%02x\\x%02x\\x%02x' \
            $((w & 255)) $((w >> 8 & 255)) $((w >> 16 & 255)) $((w >> 24 & 255)))"
    done
done < xfi0.txt > ca8271a-xfi0-10gbase-r.bin
```

Whether a read-back list, written in ascending order, is as good as the order a vendor driver uses is not known.

## PON port

A PON is shared with other subscribers: an ONU that transmits outside the windows its OLT grants disturbs all of them. On this board no GPIO drives the transmit-disable pin of the PON optical module, and no switch independent of the SoC is known to hold its laser off. The restraint is made of registers, so the driver is organised around one rule: the port comes up dark, stays dark and falls back to dark.

### What "dark" is

A table of transmit gates, in three levels. Each level is enough on its own to keep the fibre silent, and each gate is written to its closed value and read back.

| Level | Gates |
| --- | --- |
| Laser and MAC | Laser control register: transmission forbidden, optical transmitter power cut, burst mode off. Continuous laser off. Burst enable of the PON serdes off. 1G and 10G MAC transmitters disabled, no loopback of the receiver into the transmitter. Ethernet mode of the PON serdes off |
| MPCP | Registration start never written. Registration not permitted, grants refused. Every LLID index offline. An ONU that is not registered is never granted a window |
| Module pin | `tx-disable-gpios` of the port node, where a board routes the pin to a GPIO: held asserted. This board has none |

Around them:

- the supply of the optical module (`module-power-gpios`) is only switched on once the first two levels are closed and read back, and it is cut if a gate is ever found open without cause;
- the serdes stays in reset until the MAC is dark, and the polarity of its burst-enable output is the one of the device tree (`cortina,burst-polarity`, required), whatever the analog settings say: a wrong polarity would hold the laser on;
- the logical PON ports of the forwarding engine are routed to its sink, and are only paired with a CPU port in the receive direction;
- the network devices of the PON drop what the stack sends (`tx_dropped_gated` in `ethtool -S`) unless their LLID index is registered with the transmitter released;
- the port is closed when the driver is unbound and when the machine restarts, halts or powers off;
- every 100 ms the driver reads the gates back, the registration map and a transmit counter of the MAC. A gate that is open without cause, a registration nobody asked for or a transmit counter that moves while gated *trips* the port: gates closed, module supply cut, port down, transmission locked until the next boot.

If the probe gives up on the PON for any reason (a missing property, a malformed list of serdes settings, an indirect access that does not complete, clocks that do not come), the gates are closed first and the module has no supply. A MAC that was never taken out of reset is left in reset.

### Receiving

The MAC runs in 10G down / 1G up mode (`cortina,pon-mode`), with only its 10G receiver enabled, the downstream FEC decoder on and no decryption. The downstream controller gives each LLID index its own logical port in the forwarding engine, `0x20` + index. Two network devices exist: `pon`, the link (LLID index 0, which receives nothing until the ONU is registered), and `pon-bc`, the broadcast channel (the index the broadcast LLIDs are attached to, `cortina,broadcast-llid-index`). The carrier of both follows the synchronisation of the receiver. A listener on `pon-bc` sees what the OLT broadcasts, such as an operator's OAM.

The serdes needs analog settings, as for the user port: `cortina,serdes-epon` in the port node, or the firmware file `cortina/ca8271a-pon-epon-10g-1g.bin`, as pairs of offset (below `0x200` in the register page of the PON serdes) and value. The calibration a vendor driver runs after loading its settings is not reproduced: a list read back from a unit whose PON link is up contains its results.

### Control interface

The generic netlink family `saturn-epon` (`include/uapi/linux/saturn_epon.h`):

- status and counters, for anyone: link, signal, the gates open now, the gates that tripped the port, the session, registration and LLID;
- everything else needs `CAP_NET_ADMIN` and a *session*. A session belongs to the netlink socket that opened it, and its owner must send a command, the keep-alive if nothing else, within the timeout it chose (0.5 to 10 s). When it does not, or when its socket is released, the port goes dark and what the session had set up is undone: registration, keys, user traffic. This is the dead man's switch for the daemon that drives the port;
- commands: arm or take back the MPCP registration of LLID index 0, hold the transmitter off or let it burst, load a downstream decryption key in slot 0 or 1 of an LLID index, enable or disable its decryption, open or close its user traffic in the forwarding engine;
- every command is logged with the netlink port of its sender and its outcome; those that can lead to a transmission are logged at warning level whether granted or refused. Keys are never logged.

### Transmitting

Without `CONFIG_CORTINA_SATURN_EPON_TX` (off in the defconfig, and only offered under `CONFIG_EXPERT`), the functions that open a gate are not compiled: arming registration, releasing the transmitter, opening user traffic and unlocking a session all fail with "operation not supported".

With it, they still need, all at once:

1. `cortina,pon-tx-allowed` in the PON port node, with the station address of the unit in `local-mac-address`. No device tree of this repository has it;
2. a live session that was opened with that station address as its unlock. A session whose unlock cannot be granted is not opened at all;
3. a port that never tripped since boot;
4. for arming, a synchronised receiver.

The transmit side is there to exercise these rules. It writes no transmit parameter of the MAC beyond the gates, and the upstream path (queues, report thresholds, FEC) is not programmed: it is not enough to hold a registration on a line.

### Host tests

The gates, the receive-only bring-up and the control state machine are in `drivers/net/ethernet/cortina/saturn_ne/epon_core.rs`, which depends on nothing but `core`. Its tests run on the build machine against a simulated register file:

```sh
cd drivers/net/ethernet/cortina/saturn_ne
rustc --edition 2021 --test -A dead_code -A unexpected_cfgs epon_core.rs -o /tmp/epon && /tmp/epon
rustc --edition 2021 --test -A dead_code -A unexpected_cfgs --cfg CONFIG_CORTINA_SATURN_EPON_TX \
    epon_core.rs -o /tmp/epon-tx && /tmp/epon-tx
```

The simulation judges on its own, after every single write, whether the laser could fire. It can come out of reset with the gates open, hang any indirect access and hold any gate open. The tests hang each access of the bring-up and of a session in turn, try every command in random order from several callers, and check that light is only ever possible under a live, unlocked and armed session, and that every way out of one ends dark.

### Before a fibre

None of this has run on hardware, and what the gates do to the optical module is inferred from the vendor software, not measured. Before the unit is connected to a PON, measure with an optical power meter on the transmit side of the module that no light leaves it: with the vendor boot loader alone, during the boot of this kernel, with the port listening, and after each failure this driver can be made to take. Only then connect it, with the default kernel and `f-mdonu05a-pon`, to listen.

### Device trees

| File | Network |
| --- | --- |
| `f-mdonu05a.dts` | Management port only (gigabit port 3 through the CPU packet memory). The default built-in one: it touches the least hardware |
| `f-mdonu05a-uni.dts` | Network engine with the user port, `uni`; line rate from the module in the SFP cage |
| `f-mdonu05a-uni-10g.dts` | Network engine with the user port forced to 10GBASE-R; cage not managed |
| `f-mdonu05a-pon.dts` | Network engine with the user port and the PON port, listening |

The management port and the network engine use the same network interface block and reset it: a device tree enables one of the two.

The device trees are linked into the kernel, and the one named by `CONFIG_CORTINA_SATURN_BUILTIN_DTB_NAME` is used when the bootloader passes none, which is the case with `go`. To use another one, pass it to the kernel (UHI), or build with it as the built-in:

```sh
docker run --rm -e BUILTIN_DTB=f-mdonu05a-uni-10g -v <kernel tree>:/linux -v <output>:/out \
    -v "$PWD":/saturn saturn-sfu/kernel-build /saturn/build-images.sh /linux /out [initramfs.cpio.gz]
```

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

The user port needs a QEMU that models the CPU queue manager and the CPU transmit DMA; pass `-dtb f-mdonu05a-uni-10g.dtb`. Where the model has no XFI PCS (the link bit never rises), a device tree with a `fixed-link` in the port node in place of `managed` exercises the CPU path alone.

## Status

Runs under emulation: the kernel boots to the shell with every driver above probed, reads the flash, finds the vendor bad block table, reads the EEPROMs behind the multiplexer and exchanges traffic on `eth0`. With the user port device trees it exchanges traffic on `uni` through the queue manager and the transmit DMA, interrupt driven; against a model of the XFI PCS and of an SFP module it follows the module (10GBASE-R, 1000BASE-X), keeps the carrier down with an empty cage or a far end at another rate, and holds 10GBASE-R when forced to. With `f-mdonu05a-pon` and a model of the EPON MAC it brings the PON up as a receiver, delivers broadcast frames on `pon-bc`, refuses every command that would open a transmit gate, and ends dark with the module supply cut in each failure the model can inject. Nothing has been run on hardware yet. To check on a board first:

- the acknowledge polarity of the I2C controller and the interrupt semantics of the network interface block (the driver has a polling mode);
- the encoding of a flash access without address (first identification attempt of the serial NAND layer) and of the block erase;
- whether the core implements `wait` (the kernel does not use it for idle) and `sync`;
- the `rdhwr` behaviour and the CCTL cache semantics, which follow the analysis of the vendor kernel;
- for the user port, everything the emulation cannot tell: that the tables of the forwarding engine read zero after reset, that a port pair isolated by the member maps floods to its CPU port with learning off, that the traffic manager forwards with its policers and thresholds left off, whether the path from the traffic manager to the CPU queue manager needs the layer-3 engine configured, whether the receive length counts the FCS, the byte order of the station address registers of the 10G MAC, whether the 1.25 GBd mode of the PCS is 1000BASE-X with clause 37 negotiation, and the serdes settings themselves. The counters of `ethtool -S` are there to tell these apart;
- for the PON port, before any fibre: that no light leaves the module with the gates closed, which pin of the module the burst-enable output of the serdes drives and with which polarity, that the block resets leave the laser off, and that every gate reads back as written (a gate that does not keeps the port down, and the log names it).
