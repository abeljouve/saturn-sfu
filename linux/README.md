# Linux on the Cortina Access Saturn SFU (CA8271x)

A port of a current mainline Linux kernel to the Realtek RLX528x "Taroko" core and the Cortina Access "Saturn SFU" platform: console, interrupts, pin multiplexing, serial NAND, I2C, GPIO watchdog, Ethernet on the built-in gigabit PHY and on the 10G user port behind the forwarding engine, the 10G-EPON port, whose transmitter stays gated unless the kernel is built to transmit, routing in hardware between the user port and the PON, with a shell on an initramfs. The code is built from source only; no vendor binary is used or redistributed.

## What this is

The Taroko core (processor ID `0x0000dc02`) keeps the R3000 exception model and a 64-entry R3000-style TLB, but adds MIPS II `ll/sc` and `movn/movz`, a cache controlled through coprocessor 0 register 20 (CCTL) and the Hit cache operations, and a Lexra extended coprocessor 0 register file that also holds eight vectored interrupts. Its TLB has a Wired register (coprocessor 0 register 6) where an R3000 has eight entries its Random register never points to; Wired reads 0 when the kernel starts, so the refill handler writes entries 0 to 7 like the others and every flush has to include them. Mainline does not recognise it; these patches add the CPU, the platform and its drivers.

## Layout

| Path | Content |
| --- | --- |
| `patches/` | The series, as `git format-patch` against Linux 7.4 |
| `dts/` | Device tree sources (also in the patches) |
| `configs/` | `cortina_saturn_defconfig` (also in the patches) |
| `initramfs/` | Recipe for an initramfs: a static busybox, the OAM daemon and the service of the PON line with its settings |
| `Dockerfile` | Kernel build image: the [toolchain image](../toolchain) plus `bindgen` and the image tools |
| `build-images.sh` | Builds the kernel and packages the boot images; [`../build-all.sh`](../build-all.sh) prepares the tree and calls it |
| `build-fit.sh` | Wraps the kernel and the device trees of an output directory in one FIT image; called by `build-images.sh` |

## The series

Apply `patches/*.patch` in order onto Linux 7.4, the `v7.4` tag of mainline (`git am patches/*.patch`); they also apply with `patch -p1` to the `linux-7.4.tar.xz` release archive.

| Patch | Content |
| --- | --- |
| MIPS: Taroko CPU | Processor ID in `cpu-r3k-probe.c`, `CPU_TAROKO`, `CPU_R3K_EXC` for the R3000 exception return path, R3000 TLB settings keyed on `CPU_R3K_TLB` (ASID field, page sizes), cache driver (`mm/c-taroko.c`), Lexra register accessors (`asm/lexra.h`), thread pointer in the Lexra TLPTR register and `rdhwr` emulation in the page fault path, no `sync` (`CPU_TAROKO_SYNC`), `break` for `BUG_ON` |
| MIPS: Saturn SFU platform | `MACH_CORTINA_SATURN`: device tree boot (UHI or built-in), CP0 timer on IP7 at the CPU clock, early console, restart, write buffer drain, CPU feature overrides |
| UART | `cortina,saturn-uart`, with earlycon |
| Interrupt aggregator | `cortina,per-ictl`: status and mask words, chained |
| Lexra vectored interrupts | `lexra,vectored-intc`: IP8 to IP15 through ESTATUS, ECAUSE and INTVEC |
| Pin multiplexing | `cortina,ca8271a-pinctrl`: the words that hand pins to the GPIO controller and the function enables of the SoC control block (see [Pin multiplexing](#pin-multiplexing)) |
| GPIO | Four banks of 32 lines, handed over by the pin controller when requested; interrupts on a level or an edge, one parent line per bank |
| Rust for MIPS | `HAVE_RUST` for 32-bit little-endian MIPS, generated target specification, and what a MIPS build of the `kernel` crate needs |
| SoC identification | Minimal platform driver, in C and in Rust |
| Die temperature | The temperature sensor of the SoC control block, started by the Rust version of that driver and shown as a hardware monitoring device (`ca8271_soc`, `temp1_input`) |
| Resets | Block resets and built-in PHY reset through `reset-simple` |
| Serial flash controller | `cortina,ca8271a-sflash`, spi-mem; quad accesses when a pin state routes data lines 2 and 3 |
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
| Device trees | `ca8271a.dtsi` and the `f-mdonu05a` board in three variants (see [Device trees](#device-trees)), every used pin given its function |
| defconfig | `cortina_saturn_defconfig` |
| Rust generic netlink commands | A generic netlink family that receives commands: attribute policy, handlers, replies, and a notifier of released sockets |
| Rust GPIO output line, reboot notifier | The consumer side of one output line described in a firmware node; a callback when the machine goes down |
| Rust network device abstractions, third part | A station address set by the driver; reads and writes of a system controller register |
| PON port | The EPON MAC, its controllers and its serdes in the network engine driver, receive only until a control session may transmit, with the control interface `saturn-epon` (see [PON port](#pon-port)) |
| Device trees, PON | The register range of the EPON MAC, and the `f-mdonu05a-pon` board variant |
| SFP: a passive cable | A one metre passive cable whose EEPROM declares 1.3 GBd is also known for 10GBASE-R |
| User port: rate search | Asked for 10GBASE-R and without a link, the user port tries 1000BASE-X, and alternates until one of the two links |
| Rust: cached DMA buffers | A second kind of DMA buffer, cached memory handed over explicitly, beside the coherent one |
| Network engine: cached frame data | The buffer pools of the CPU ports and the transmit bounce area in cached memory |
| Rust: flow table offload | What a driver needs to take the flows of a netfilter flow table: the block, the rule and its actions |
| Layer-3 engine: table formats | Keys, hash, actions, classifier results, egress interfaces and tunnels of the layer-3 engine, with tests that run on the build host |
| Network engine: forwarding pool | A hardware-managed buffer pool for the frames forwarded between front ports |
| Layer-3 engine: routing | The engine programmed at probe, the user port directed to it on request, flows and tunnels through debugfs |
| Layer-3 engine: flow table | The flows of a netfilter flow table with `flags offload` taken in hardware |
| IPv6 tunnel devices: forward path | The forward path of an IPv6 tunnel device also describes the IPv4 it carries |
| Flow table: IPv4 in IPv6 | Both directions of an IPv4 flow that leaves through an IPv6 tunnel device, in the software fast path |
| Flow table: stations below a tunnel | The Ethernet addresses given to a driver for a direction that enters a tunnel |
| Flow table: VLAN keys | The VLAN keys of the rule given to a driver are listed as used |
| Flow table: tunnels to the hardware | Flows through an IP tunnel device are offered to the driver, the tunnel described in both rules |
| Rust: flow table offload, second part | Outer addresses, tunnel actions, the binding of a table and the use of a flow |
| Layer-3 engine: tunnel flows | IPv4 flows of an IPv4-in-IPv6 tunnel device taken in hardware, the tunnel brought by its flows |
| Layer-3 engine: path | The frames of the port go through the engine while a flow table holds the port |
| Layer-3 engine: use of a flow | Entries that age, and the answer to the statistics request of a flow table |
| PON port: bring-up order | The serdes first, the MAC once its clocks run, no access to a register that would not answer; serdes power sequence and control settings |
| PON serdes: receiver offsets | The offsets the equaliser found are held once the lane is out of reset |
| PON port: upstream path | Arming resets and sets up the upstream controller, its queues and REPORT frames, and the framing of the transmitter; only in a kernel built to transmit |
| PON port: FEC and REPORT thresholds | Two commands of `saturn-epon` for what an OLT provisions through OAM |
| PON serdes: receiver restart | The receiver enable is cycled when a signal shows up and the 10G PCS does not synchronise; delays of the power-up sequence |
| PON port: receive path | The frames of the logical PON ports come out of CPU port 0: they are handed to the network device of their source port, internal header removed |
| PON port: OAM before user traffic | A registered LLID index is routed to the PON MAC at once; until user traffic is opened its network device only sends slow-protocol frames |
| PON port: transmit counters | Totals of the counters that restart when read; a bounded rest of the watch after a registration ends |
| Network engine: receive-only ports | A port paired with its CPU port in the receive direction only, as the logical PON ports are, brings no CPU port to the flooding group and no longer keeps the layer-3 engine from serving the front port |
| PON port: switch of the routed frames | A switch of the layer-2 engine for what the layer-3 engine routes to the PON, open only while user traffic is; every write to it and to the routes of the logical PON ports covers every entry and is read back, and an audit reads them all at every tick; `saturn_ne/pon_tables` in debugfs, with injected faults for a bench kernel; host tests that judge the switches at every access (see [Switches towards the PON](#switches-towards-the-pon)) |
| Layer-3 engine: user port and PON | Flows and tunnels between the user port and the first LLID index of the PON, from a flow table or by hand; the PON named only through its switch, the upstream queue of the CPU refused to routed frames, flows from the PON back to it refused |
| PON port: laser watch | A sampler of the transmit-detect line of the optical module that trips the port when the line stays high, and without which nothing is armed; `saturn_ne/pon_laser` in debugfs; a trip cuts the module supply before it closes the tables (see [Laser watch](#laser-watch)) |
| MIPS: Taroko TLB flush | The TLB is flushed from the Wired register on, entries 0 to 7 included, and Wired is cleared when the TLB is set up |
| Rust: MTU of a network device | The range of MTUs a device accepts, its current MTU, and a change of MTU handed to the driver |
| Network engine: MTU above 1500 | An MTU of 68 to 1946 on the user port and on the PON, changed with the port up: the frame length bounds of the driver follow it, and the packet editor of the layer-3 engine takes the largest MTU of the ports; `tx_too_long` counts what is dropped for its length; `saturn_ne.max_mtu` raises the bound to frames spread over several buffers, which no path of the engine has been seen to carry |
| Layer-3 engine: flows written back | The action of every flow writes the addresses and ports its packets leave with, so that a frame that meets the signature of an entry leaves as a packet of its flow |
| Layer-3 engine: flags and port of a flow | The key masks of flows compare the FIN, SYN and RST flags, so that a segment that opens or ends a TCP connection goes to the stack, and, for a flow that comes in through the front port, the port |
| Flow tables that share a device | A device may be held by several flow tables at a time, as when a firewall replaces its rule set or tries a table before it uses one; each flow goes with the table that gave it |
| Layer-3 engine: both ends of a tunnel | The classifier rule of a tunnel compares the source of the outer packet as well as its destination: a full key, two entries of the table |
| Layer-3 engine: port of a flow of the PON | A flow that comes in through the PON is told by its port as well: the logical port of its LLID index |
| PON port: limit of the laser watch | The laser watch trips on a transmit-detect line that stays high for 3 s, the mark of a laser held on: a busy link shows runs of more than a hundred samples all high |
| Rust: hardware monitoring | A monitoring device with one temperature, for a driver that gives a sensor |
| Die temperature of the SoC | The Rust driver of the SoC control block starts its temperature sensor and registers the monitoring device |
| Rust: read-only nvmem | A read-only nvmem device, readable by root only, for a driver that gives words of four bytes |
| Fuses of the SoC | The Rust driver of the SoC control block shows the fuse bank of the block as the nvmem device `ca8271-efuse`, and only ever writes a read command to its controller |
| Rust: watchdog | A watchdog device registered with the watchdog core, which can take over a watchdog that already runs |
| Watchdog of the SoC | `saturn_wdt`, in Rust: the peripheral watchdog of the SoC, with the scope of its reset; it keeps a watchdog that the boot loader started running, under its own timeout |
| GPIO interrupts | The interrupt registers of each bank: EDGE selects an edge or a level, LVL the polarity, BOTHEDGE both edges; every line masked at start, its latched status cleared when its trigger is set |
| Rust: interrupt line of a network device | A network device that requests several lines learns which one fired |
| PON port: dying gasp | A netlink command stores, for the session, an OAMPDU of at most 64 bytes; on the interrupt named `dying-gasp`, the PON link port queues three copies of it, only while its LLID index may transmit |
| Dying gasp line of the board | GPIO 1, falling when the supply fails, is the `dying-gasp` interrupt of the engine in `f-mdonu05a-pon.dts` |
| Second core | A remoteproc driver that loads an ELF program into a reserved region of 2 MiB, maps it at address 0 of the second core and its reset vector to the start of the region through the address translation unit of that core, releases the core, and holds it again when stopped and at shutdown |
| Second core held at restart | The restart code sets the reset bits of the second core, which survive the restart while its address translation does not |
| Memory of the second core | 2 MiB at `0x02000000` reserved for the second core in the board device tree; remoteproc and its driver in the defconfig |
| LEDs of the board | The ST LED1202 behind the multiplexer and its four LEDs, for the upstream `leds-st1202` driver, each limited to the average current of the vendor settings; the LED class and the timer and netdev triggers in the defconfig |
| Layer-3 engine: end of an interface | A flow is removed even when its egress interface cannot be cleared; the error is reported |
| Layer-3 engine: counters by station | With the parameter `flow_accounting`, each station of the local network has egress interfaces of its own, whose counters give what it receives and sends (see [Traffic counters of the stations](#traffic-counters-of-the-stations)) |
| Counters for user space | The generic netlink family `saturn-flow`, read-only, described in `include/uapi/linux/saturn_flow.h` |
| Layer-3 engine: counters of a flow | With the accounting on, a flow alone on its interface reports its bytes and packets to its flow table |
| Flow table: last report | A table that counts reads a flow once more before it removes it from the hardware |
| Layer-3 engine: counters into a tunnel | With the parameter `tunnel_accounting`, a copy of the tunnel for each station that sends into it |
| Station address of a device | A driver that cannot take a new address keeps the one it had |
| PON port: station address | The link registers with the address of its network device, which can be set until a session may transmit; the one of the device tree is its first value |
| Defconfig for a line | The transmit side of the PON port and its fault injection, VLAN devices, IPv6 and its tunnels, UBIFS, the monitoring class |
| Layer-3 engine: whole tunnels | A tunnel whose writes did not all succeed is written again before a flow uses it |
| Layer-3 engine: untagged networks | A flow between a VLAN and an untagged network is taken in hardware: its egress interface gives its frames one tag, or none, whether they came with one or not (see [Routing in hardware](#routing-in-hardware)) |
| PON port: what a line showed | Totals of the receive counters that restart when read, the causes of a lost registration, the MPCP frames nobody knows (see [Control interface](#control-interface)) |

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
| `image.fit` | The kernel, gzip-compressed, and the four device trees in one FIT image, each with a CRC32 and a SHA-256, one configuration per device tree, the default one being the built-in device tree. Padded to a flash page. About 4 MiB |
| `f-mdonu05a.dtb` | Device tree, management port (the default built-in one) |
| `f-mdonu05a-uni.dtb` | Device tree, 10G user port following the module in its SFP cage |
| `f-mdonu05a-uni-10g.dtb` | Device tree, user port forced to 10GBASE-R |
| `f-mdonu05a-pon.dtb` | Device tree, user port and listening PON port |
| `isacheck.txt` | Instruction set report of the kernel |
| `isacheck-vdso.txt` | Instruction set report of the vDSO |

`CONFIG_FRAGMENT=<file>` in the environment of `build-images.sh` merges a configuration fragment over the defconfig.

### Instruction set

The kernel stays within the instructions the vendor software runs on this core: MIPS I, `ll/sc`, `movn/movz`, the `cache` operations, `wait`, `rfe`, the TLB instructions and the Lexra coprocessor 0 registers. It contains no `sync`: barriers drain the write buffer with an uncached read, as the vendor kernel does (`CONFIG_CPU_TAROKO_SYNC` brings `sync` back). It contains no `eret` or `deret`, no multiply-to-register, count-leading-zeros, bit-field, byte-swap, branch-likely or trap-on-condition instruction, and no FPU instruction (`CONFIG_MIPS_FP_SUPPORT` is off: the platform has no FPU and its user space is soft-float). What `isacheck` still reports is `wait`, which the vendor kernel also contains and which is not used for idle, and coprocessor 0 accesses in code that is never reached on this core: `mfc0`/`mtc0` with a non-zero select (watch and memory attribute registers), one `mftr` and two MSA control register moves in exception handlers that are never installed.

### Rust

`CONFIG_RUST=y` is part of the defconfig. Written in Rust: the SoC identification driver (which also exists in C, and in Rust also reads the die temperature and the fuses), the built-in PHY driver, the management Ethernet driver and the network engine driver. The Ethernet drivers come with a set of network device abstractions: network device allocation and registration, the `ndo_*` operations, NAPI receive, socket buffers, a poll timer, an interrupt handler that is a method of the driver, coherent DMA buffers, phylib attachment from the MAC side and phylink for a MAC with a built-in PCS, plus a consumer-side reset control and a syscon register-map handle. The C and Rust management drivers sit side by side; a Kconfig choice selects which is built, and the defconfig selects the Rust one, which runs the receive side with NAPI driven by a periodic timer. The network engine driver only exists in Rust and is interrupt driven.

The interrupt controllers, pin multiplexing, GPIO, the flash controller, the I2C master and the MDIO bus are in C: the kernel has no Rust abstraction yet for interrupt chips, pin controllers, `gpio_chip`, spi-mem controllers, I2C adapters or MDIO buses.

## Drivers

**Interrupts.** The CP0 lines carry the timer (IP7) and three aggregators (IP2, IP3, and IP4 for the CPU queue manager). The interrupts of the network interface block arrive on Lexra vector 4, through an aggregator of the SoC control block, then one inside the block.

**Serial NAND.** The flash is handled by the generic serial NAND layer with the on-die ECC of the chip. The partitions of the vendor layout are all read-only in the board device tree; remove `read-only` from `image1` or `userdata` to write there, never from `ssb`, `image0` or `fbxserial`. The vendor firmware keeps a bad block table in the last four blocks and trusts it over the block markers: with `nand-on-flash-bbt` the kernel reads that table, skips the blocks it lists and reserves the blocks that hold it. The table is never written, so a block that Linux marks bad later is only known to Linux.

The flash controller driver sends single, dual and quad accesses. Data lines 2 and 3 are not routed to the flash when the SoC leaves reset: quad accesses are only offered when the controller node has a pin state, which selects the `sflash-quad` function of the pin controller, as the board files do. Without one the flash is driven on one or two lines. Bare opcodes, register accesses, page reads, quad reads, page program and its quad data phase use the access encodings the vendor bootloader uses; block erase goes through the generic encoding, which is the one of the page read and program execute commands.

**Ethernet.** `eth0` is gigabit port 3, whose PHY is built into the SoC. Frames go through the CPU packet memory of the network interface block: no forwarding engine, queue manager or DMA engine is involved, every frame is copied through uncached memory and one frame is transmitted at a time. It is a management interface. The driver takes the block out of reset, routes the port to the CPU and lets phylib manage the link; the PHY driver releases the PHY from reset and runs its bring-up sequence, so nothing depends on the bootloader having used the network. With `interrupts` in the device tree the driver is interrupt driven and a slow timer counts what the interrupts miss (`ethtool -S`, `irq_missed`); without, it polls.

**User port (10G).** The XFI ports and the PON MAC have no path to the CPU packet memory: their frames go through the forwarding engine, a traffic manager and a queue manager that stores them in memory buffers of a CPU port, and the CPU transmits through a DMA engine with an 8-byte tag naming the egress port. The network engine driver (`saturn_ne`) brings all of this up from reset and gives each front port of the device tree a network device. See [User port](#user-port) below.

**PON port.** The 10G-EPON MAC is brought up as a receiver. Its transmitter is gated at several independent levels and the driver contains no code that opens a gate unless it is built for it. Built to transmit and driven by the OAM daemon, the port registers with an OLT, is provisioned by it and carries user traffic, through the CPU or routed in hardware by the layer-3 engine between the user port and the PON. See [PON port](#pon-port) below.

**I2C.** One bus with a PCA9544 multiplexer: channel 0 carries the EEPROM of the PON optical module, channel 1 the SFP+ cage of the user port, channel 2 the LED controller, an ST LED1202, driven by the upstream `leds-st1202`: `red:lan` and `green:lan` on the cage of the user port, `red:wan` and `green:wan` on the PON cage. Its brightness is the current of the channel at full duty cycle; `max-brightness` in the device tree caps each LED at the average current the vendor settings give (a third of the duty cycle at 120 and 200 steps).

**Watchdog.** The external watchdog is kicked through GPIO 3 by `gpio_wdt`, from an early initcall and without waiting for user space. The pin controller and the GPIO controller are registered before the devices of the device tree are created, so the line is handed to the GPIO controller and toggled as soon as the watchdog device exists.

The watchdog of the SoC is the one that resets the board, and `/dev/watchdog` (alias `watchdog0`; the external one is `watchdog1`). The boot loader may start the kernel with it running: `saturn_wdt` then keeps it running, at 30 seconds, and the watchdog core feeds it until user space opens the device. Measured on the board: with user space feeding it and then told to stop, the board restarts by itself 34 seconds later and comes back with the watchdog running again.

**MDIO.** The built-in PHY is reached through a register window; other addresses go through the MDIO master, whose clock prescaler the driver sets as a field (MDC at 1.5 MHz from the 125 MHz peripheral clock).

## Pin multiplexing

The SoC control block holds one word of function enables and one word per bank of 32 GPIO-capable pins ([`regs/ca8271a/global.json`](../regs/ca8271a/global.json), block `pinctrl`). The bank words are clear at reset and the GPIO controller leaves reset with every line an input: until software says otherwise **no pin is a GPIO**, not even the line that feeds the external watchdog or the one that switches the supply of the PON optical module. Their level is then whatever the other function of the pin and the board make of it.

The pin controller driver (`cortina,ca8271a-pinctrl`) makes the kernel independent of what a boot chain left there:

- each GPIO-capable pin, `gpio0` to `gpio127`, is a group of its own with two functions, `gpio` and `alt` (the other function, whatever it is: no pin table of the SoC is known);
- the function enables whose role is known are functions without pins: `sflash-quad` (data lines 2 and 3 of the serial flash) and `optical-power-down` (a dedicated power-down output for an optical module, which no board file selects);
- a line requested through gpiolib is handed to the GPIO controller at that moment, and stays there when released;
- the words found at probe are logged, which is the cheapest way to learn what a boot chain leaves.

The board files give every pin they use its function, in a pin state of the device that uses it: GPIO 3 for the watchdog, GPIO 2, 4 and 9 for the cage of the user port, GPIO 10 for the supply of the PON optical module, and `sflash-quad` for the flash controller.

### Which value selects the GPIO controller

Not settled by a measurement. Three things say that a **set** bit hands the pin to the GPIO controller: the name of the words in the register list of the SoC ("GPIO enable"), the vendor kernel, which sets the bit of every line it requests as a GPIO, and a vendor boot stage, which sets the bit of the one line it drives. One thing reads the other way: a boot loader written for a related SoC sets two such bits where it enables a UART. The driver follows the first three. `cortina,gpio-select-low` in the pin controller node selects the other sense.

The test that settles it needs a running vendor firmware and a voltmeter, and no fibre: read the bank word (`devmem 0x1c100058`), note which bits are set, and check that a line the firmware visibly drives (the watchdog line toggles every 100 ms) has its bit set. Then, from the boot loader prompt, clear that bit and watch the line stop following the GPIO output register. With this kernel the same check is the boot log: if the watchdog resets the board a fraction of a second after the kernel starts, or the supply of the cage does not come up, the sense is the other one.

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

- with `sfp = <&...>` in the port node (`f-mdonu05a-uni.dts`), the kernel reads the module in the cage and asks for the rate it needs; modules can be swapped while the system runs. The cage is described by an `sff,sfp` node: I2C through channel 1 of the multiplexer, module presence on GPIO 9, transmit disable on GPIO 4. Its supply (GPIO 2) is switched on by a GPIO hog. The loss-of-signal and transmit-fault pins are not known to reach a GPIO; the link state comes from the PCS;
- without it (`f-mdonu05a-uni-10g.dts`), the port starts from the `phy-mode` of its node, 10GBASE-R, whatever the module or cable announces, and the carrier follows the PCS. The transmitter of the cage is then enabled by a GPIO hog.

Neither rate negotiates the other one, and the two ends of a link may read the same cable differently: an Intel 82599 runs every passive cable at 10G, other equipment follows the bit rate the EEPROM declares. So the port searches. Asked for 10GBASE-R, it gives that rate four seconds to find a link, then programs 1000BASE-X and gives it three, and alternates until one of the two links; it reports the speed it found and starts again when the link is lost. Asked for 1000BASE-X, by a module that can do nothing else or with `ethtool`, it stays there. The search only goes down: a cable that declares 1.3 GBd is taken at 1000BASE-X unless the kernel knows better, which it does for the one metre cable `TLE TUNG-LI OF001-003C`, declared 1G and good for 10GBASE-R.

Changing the rate holds the MAC in reset, takes the serdes lines of the PCS under register control, selects its mode with the 1G PCS held in reset for a while, writes the analog settings of the serdes with its receiver off, turns the equalisers and the receiver on, pulses the PCS reset and has the speed code taken.

### Serdes analog settings

The serdes needs a list of register writes for each line rate (transmit amplitude and emphasis, receive equalisation, clocking). The device trees of the [OpenWrt target](../openwrt/README.md#serdes-settings) carry them for this board; those of the kernel series do not. The driver takes them, for each port and rate, from the first of:

1. a property of the port node, `cortina,serdes-10gbase-r` or `cortina,serdes-1000base-x`: pairs of cells, offset in the serdes register page of the port and value;
2. a firmware file, `cortina/ca8271a-xfi<n>-10gbase-r.bin` or `cortina/ca8271a-xfi<n>-1000base-x.bin` (`<n>` is 0 for port 5): the same pairs as little-endian 32-bit words.

The writes are applied in order, one millisecond apart. Two registers are special: a write to offset `0x104` never sets the receiver enable bit (the driver sets it at the end) and is followed by 30 ms, a write to `0x134` by 20 ms at 10G and 10 ms at 1G. The registers a list may contain are described in [`regs/ca8271a/xfi.json`](../regs/ca8271a/xfi.json) (block `xfi_serdes`): lane rate, transmit amplitude, pre- and post-emphasis and their enables, receive equaliser selection and filter value, and others whose role is not established.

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

A PON is shared with other subscribers: an ONU that transmits outside the windows its OLT grants disturbs all of them. On this board no GPIO drives the transmit-disable pin of the PON optical module, and no switch independent of the SoC is known to hold its laser off. The restraint is made of registers, so the driver is organised around one rule: the port comes up dark, stays dark and falls back to dark. It is equally careful to say what registers cannot promise.

### What "dark" is

A table of sixteen transmit gates. A gate is a whole register field, never one bit of a field: the driver writes it in full, reads it back, and audits it every 100 ms. Each gate has one of three values:

| Kind | What closing it does | Counted as a restraint |
| --- | --- | --- |
| Logic | Stops the transmit path inside the SoC | Yes |
| Released output | Stops the SoC from driving a line of the optical module. The line then takes the level the board gives it | No |
| Pin | Asserts a dedicated power-down output of the SoC, which may not be routed to the module | No |

The twelve logic gates form two levels, each enough on its own to keep the SoC from asking for a burst:

| Level | Gates |
| --- | --- |
| Transmitters | Continuous laser and laser polarity of the MAC. 1G MAC transmitter and its burst polarity. 10G MAC transmitter, receive-to-transmit loopback and burst test modes. Test modes and laser polarity of the 10G PCS. Ethernet mode of the PON serdes. Continuous emission, pattern generator and loopbacks of the serdes gearbox. Pattern generator control. Test, override and forcing bits of the serdes transmitter. The whole stage of the serdes that drives the burst-enable line: drive strength, output type and polarity select |
| MPCP | Registration start never written. Registration not permitted, grants refused, no direct registration. Every LLID index offline. An ONU that is not registered is never granted a window |

The four gates that are **not counted**:

- the output enables of the burst-enable and transmit-disable signals of the MAC, and the output enable of the burst-enable signal in the serdes clock block. They are closed, which *releases* the lines. This is also their state when the SoC leaves reset;
- the optical transmitter power-down of the MAC (with its polarity bit) and the power-down output of the SoC control block. They are asserted, but the pin function that would carry them is not selected by any known board file.

So with every gate closed the SoC does not drive the burst-enable and transmit-disable lines of the optical module at all, and whether the module is dark then depends on pull resistors nobody has measured on this board. The driver does not pretend otherwise:

- it logs, at every start, how many gates hold the transmit path off inside the SoC and how many only release an output or drive a pin and are not counted, and reports the latter apart in its status (`ponctl status`);
- it switches the supply of the optical module (`module-power-gpios`) on **only** if the port node has `cortina,pon-dark-when-released`, the statement that the two lines rest at the level that keeps the laser off while the SoC does not drive them. `f-mdonu05a-pon.dts` does not have it: the port comes up with the module unpowered, registers can be read, nothing is received. Add the property once it has been measured (see [Before a fibre](#before-a-fibre));
- the supply is switched on last, after every gate has been closed and read back, the serdes brought up and the watches armed; it is cut if anything is ever found wrong;
- a board file without `module-power-gpios` gets a warning that the module may be powered whatever the driver does.

One caveat no driver can remove: between reset and the moment the kernel takes GPIO 10 over, the supply line of the module is not driven either (see [Pin multiplexing](#pin-multiplexing)). If the board pulls it on and the released lines light the laser, that happens before any software runs.

Around the gates:

- the polarity select of the burst-enable output is a two-bit field. Its value comes from the device tree (`cortina,burst-enable-select`, 0 to 3, required) and the driver writes the whole output stage with it; a wrong value could hold the laser on. The board file uses the value of the vendor configuration of this board, which is also the reset value;
- the serdes stays in reset until the MAC is dark, and its own gates are closed before any analog setting is written;
- a list of analog settings is checked as a whole, against a white list, before anything is touched. A pair passes only if its offset is a register of the analog page and its value sets nothing but bits that have a role in the register list of the SoC; it is refused if it sets a test, override or forcing bit, or a value of the burst-enable stage other than the one the driver programs. The gearbox, where continuous emission lives, cannot be reached by a list. A list read back from a unit may therefore need its undefined bits cleared;
- three transmit counters of different blocks are read every 100 ms: MPCP frames sent by the MAC, upstream bursts built by the upstream controller, frames sent by the MPCP engine. Any of them moving while gated trips the port, so a counter that never counts does not blind the watch. The clear bit of the first one is pulsed once and left clear;
- the stuck-laser detector of the SoC control block is armed as an observer (its automatic action is left off, and audited). It is qualified first: if it fires while the module has no supply, it is not watching the laser on this board, the log says so and it is not used. If it fires afterwards, the port trips. `cortina,pon-no-laser-detector` leaves it off;
- the logical PON ports of the forwarding engine are routed to its sink, and are only paired with a CPU port in the receive direction. The port of an LLID index is routed to the PON MAC while that index is registered, and back to the sink when the registration ends or the port goes dark. What the layer-3 engine routes to the PON passes a second switch, open only while user traffic is (see [Switches towards the PON](#switches-towards-the-pon));
- the transmit-detect line of the optical module is sampled about a thousand times a second, and a line that stays high trips the port (see [Laser watch](#laser-watch));
- the network devices of the PON drop what the stack sends (`tx_dropped_gated` in `ethtool -S`) unless their LLID index is registered with the transmitter released, and until user traffic is opened they only send frames of the slow protocols, the OAM of the link (`tx_dropped_user_traffic_closed`);
- the port is closed when the driver is unbound and when the machine restarts, halts or powers off;
- a gate open without cause, a registration nobody asked for, a transmit counter that moves while gated, the detector firing, a switch towards the PON that does not read back as the state set it, or the transmit-detect line held high *trips* the port (the counters count what the MAC builds behind the closed gates: after a registration ends they are given until they have been still for half a second, five seconds at most, before a move counts again; the gates, the registration map, the switches and the detector are watched without pause): gates closed, module supply cut, then the switches towards the PON closed, port down, transmission locked until the next boot. The supply is cut before the switches are closed because closing them takes many indirect accesses, each of which may time out. The log names the gate and its kind.

If the probe gives up on the PON for any reason (a missing or obsolete property, a refused list of serdes settings, an indirect access that does not complete, clocks that do not come), the gates are closed first and the module has no supply. A MAC that was never taken out of reset is left in reset.

### Switches towards the PON

Two switches of the forwarding engine stand between the user traffic and the PON MAC, behind the gates:

- the **route** of the logical port of an LLID index, `0x20` + index, in the port map of the arbiter: to the PON MAC while the index is registered, so that its OAM can leave, else to the sink;
- the **switch of the routed frames**. The layer-3 engine never names the PON as a port: a frame it routes there gets destination `0x1c`, which is no port and which the network interface block hands back to the layer-2 engine. There the table of behaviours by destination (eight entries, one per class of service) gives the frame the logical port of LLID index 0 and one of its upstream queues, or the sink, past the forwarding decision; the egress entry of the logical port is filled while the switch is open and emptied when it closes. The frames of the CPU go through neither.

The control state opens the switch last, when user traffic is opened on a registered index whose route is open, closes it when user traffic is closed, and closes it before the route whenever the port goes dark. Each write goes to every entry whatever happens to the others and is read back, under the lock of the layer-2 engine; closing also routes destination `0x1c` to the sink. A switch or a route that does not read back open is closed again. A switch that does not read back closed takes the whole port dark, each closing tried twice, and the port trips unless the engine then reads back closed. At every tick and in every state an audit reads back the routes of every logical PON port and of `0x1c` in the four sets of the map, the eight entries of the table and the egress entries, and compares them with the state: an entry opened outside the driver, or tables that still cannot be read when tried once more, trip a listening port, and a port that is down closes them again.

These tables are reached through indirect access registers, and a read with `devmem` that lands between the data and the command of a write of the driver makes that write put the old value back, which can undo a closing. The debugfs file `saturn_ne/pon_tables` reads every entry under the lock the writes and the audit take: the routes of each LLID index and of `0x1c`, the eight entries, the egress entries, what the control state last asked, and how the audit judges them. With `CONFIG_CORTINA_SATURN_NE_FAULTS` (on in the defconfig) it also takes `fault forward|egress|read` and `fault none`, which make the writes to the switch or to the routes, or every read back, fail, and `stray <class>`, which opens one entry behind the back of the control state for the audit to catch. Both are refused while the PON receiver may have light, or when that cannot be told.

### Laser watch

The optical module tells the SoC that it transmits on a line of its own, bit 1 of the status of the optical module lines. A unit in service lights its laser in bursts, inside its grants; one that holds it on jams the PON for every subscriber, whatever the registers of the MAC say, and the diagnostics of the module cannot tell (they keep the power of the last burst). The driver samples that line from a high resolution timer, about a thousand times a second at irregular intervals between 0.5 and 1.5 ms, so that the sampler cannot run in step with the cycle of an OLT. A run of samples all found high that lasts longer than `saturn_ne.laser_watch_ms` (3 s by default, at most 10 s) trips the port, armed or not, as soon as the sampler reports it and at the next tick in any case. The line is only believed while the module may have a supply.

The limit is long on purpose. The line does not come down between two grants that follow one another, and a sample every millisecond misses the short gaps of a busy link, so that a unit in order under full upstream load shows runs of more than a hundred samples all high. A laser held on shows a line that never comes down: seconds tell the two apart, a fraction of a second does not.

The watch is also a condition of transmission: nothing is armed, released or opened unless the line was sampled in the last 50 ms, and an armed port whose sampler stops goes dark (reason 5 of the dark event). The sampler starts before the control interface exists and counts as alive only after its first sample. With `laser_watch_ms=0` it never starts and transmission cannot be armed.

The debugfs file `saturn_ne/pon_laser` shows the state of the watch, its limit, the samples taken, how many were high, the longest run of high samples and the current one. It proves the watch without light: `inject high` takes the line as high, `inject stall` stops the sampling, `inject off` returns to the line, and `limit <ms>` changes the limit, 0 tripping on the first sample found high, which on a registered link proves the path from the line to the trip with a real burst.

### Receiving

The MAC runs in 10G down / 1G up mode (`cortina,pon-mode`), with only its 10G receiver enabled, the downstream FEC decoder on and no decryption. The downstream controller gives each LLID index its own logical port in the forwarding engine, `0x20` + index. Two network devices exist: `pon`, the link (LLID index 0, which receives nothing until the ONU is registered), and `pon-bc`, the broadcast channel (the index the broadcast LLIDs are attached to, `cortina,broadcast-llid-index`). The carrier of both follows the synchronisation of the receiver. A listener on `pon-bc` sees what the OLT broadcasts, such as an operator's OAM.

The serdes needs analog settings, as for the user port: `cortina,serdes-epon` in the port node, or the firmware file `cortina/ca8271a-pon-epon-10g-1g.bin`, as pairs of offset in the register page of the PON serdes (the analog registers below `0x200`, then the control registers up to `0x234`) and value, 16 bits wide. The list is filtered as described above; it has to hold the lane enables (`0x20c`) and the receiver control (`0x208`), without which the serdes gives no clock and the port does not come up. After the lane reset the driver stops the offset calibration of the receiver and holds what it found, read from the coefficient monitor of the serdes: the offset of the summer and those of the six samplers.

The receiver of the serdes looks for the data when its enable rises, and at no other time. The optical module gets its supply last, so the signal appears under an enable that is already up: the serdes then reports a signal and its clocks, which says nothing of a lock, and the 10G PCS counts no code word. When a signal shows up without a synchronised PCS the driver drops the receiver enable together with the power-down, raises it again and waits for the clocks, then every three seconds until the PCS synchronises; a good link is never restarted. While the enable is down, a read of the serdes page or of a register of the MAC that the serdes clocks stops the bus: the two writes follow each other with no read in between.

The frames of the logical PON ports do not come out of the FIFOs of the CPU port their network device is paired with, but out of those of CPU port 0, with an 8-byte CPU header and their source port in the tag. The port that polls CPU port 0 hands each of them to the network device of its source port, after removing the 16-byte internal header the PON controllers put in front of a control frame. A PON device therefore receives for as long as the port that owns CPU port 0 is up (`rx_handed_to_other_port` on that port).

### Control interface

The generic netlink family `saturn-epon` (`include/uapi/linux/saturn_epon.h`):

- status and counters, for anyone: link, signal, the gates open now, the gates that tripped the port, the gates that are not counted, the state of the module supply and of the laser detector, the session, registration and LLID; the three watched transmit counters and the pins of the optical module as the SoC sees them. The MAC counts received frames and FEC codewords from zero again at each read: the driver reads them every second and gives their totals since bring-up. It takes the frames in error, which the same block counts, to do the same: that one was never seen above zero. The grants the MPCP engine dropped are given as the registers hold them, eight counters of one byte;
- everything else needs `CAP_NET_ADMIN` and a *session*. A session belongs to the netlink socket that opened it, and its owner must send a command, the keep-alive if nothing else, within the timeout it chose (0.5 to 10 s). When it does not, or when its socket is released, the port goes dark and what the session had set up is undone: registration, keys, user traffic. This is the dead man's switch for the daemon that drives the port;
- commands: arm or take back the MPCP registration of LLID index 0, hold the transmitter off or let it burst, load a downstream decryption key in slot 0 or 1 of an LLID index, enable or disable its decryption, open or close its user traffic in the forwarding engine, which also opens or closes the switch of the frames the layer-3 engine routes to the PON;
- every command is logged with the netlink port of its sender and its outcome; those that can lead to a transmission are logged at warning level whether granted or refused. Keys are never logged.

The kernel log tells what the line did. A registration that ends is logged with the interrupt status of the MPCP engine since it began and its causes by name (`REGISTER`: such a frame came in, which is how an OLT takes a registration back; `GATE-timeout`, `MPCP-timeout`, `time-drift`: watchdogs of the engine), and whether a signal still comes in and is synchronised. It is put down to the OLT only when a REGISTER frame came in and the signal is still there. The MAC handles MPCP by itself and only counts the frames of the link whose opcode it does not know: the driver logs how many came in, at once, then once a minute at most.

### Transmitting

Without `CONFIG_CORTINA_SATURN_EPON_TX` (on in the defconfig, and only offered under `CONFIG_EXPERT`), the functions that open a gate are not compiled: arming registration, releasing the transmitter, opening user traffic and unlocking a session all fail with "operation not supported".

With it, they still need, all at once:

1. `cortina,pon-tx-allowed` in the PON port node: `f-mdonu05a-pon-line` of the [OpenWrt target](../openwrt/README.md#pon-line) has it, the board files of the series do not;
2. a station address, that of the network device of the link (`ip link set dev pon address`), whose first value is the `local-mac-address` of the PON port node when there is one. It does not change while a session may transmit;
3. a live session that was opened with that station address as its unlock. A session whose unlock cannot be granted is not opened at all;
4. a port that never tripped since boot;
5. a laser watch that sampled the transmit-detect line in the last 50 ms;
6. for arming, a synchronised receiver.

Releasing the transmitter then drives the burst-enable and transmit-disable lines, with the polarity fields the driver owns, and opens the gates of the mode in use; the test modes, the continuous modes and the pattern generators have no open value.

Arming also resets and sets up the upstream controller, its queues and its REPORT frames. A frame the stack sends on `pon` is given the internal header of the PON controllers and the flow of its LLID index, and leaves in a grant. The OAM daemon ([`oamd`](../oamd)) drives the session: it arms the registration, answers the OAM discovery and the provisioning of the OLT, loads the keys and opens user traffic when the OLT enables it.

### Routing in hardware

With the PON port present the layer-3 engine serves two ports: the user port and the logical port of LLID index 0. A netfilter flow table with `flags offload` may hold both `uni` and `pon`: each device takes the flows that come in through it, and a flow may leave through the other, IPv6 routed, IPv4 through a NAT and IPv4 through an IPv4-in-IPv6 tunnel device set over the PON alike. By hand, `saturn_ne/l3fe` takes `to pon` in a flow and `over pon` in a tunnel, and its report shows the state of the switch of the routed frames.

**A flow is recognised by a signature.** The engine recognises an entry by the signature and the bucket of its masked key, 38 bits in all, and holds nothing else of the key. Both are CRCs of the addresses, the protocol and the ports, so a sender who knows an offloaded flow can compute another source address and source port with the same 38 bits, and its frame is routed as the flow, past the stack and its firewall. The engine cannot be made to compare the key. The action of every flow therefore writes the addresses and the ports the packets of the flow leave with, changed by a NAT or not: both ports, both IPv4 addresses, the IPv6 source address and the last 32 bits of the IPv6 destination address, which is what the 384 bits of an action hold. Measured on the board with a TCP flow from a LAN host offloaded, over IPv6 and over IPv4 through the tunnel: a SYN from another source to another port of that host, built to collide, comes out of the user port with the addresses and the ports of the flow and a correct checksum, and so reaches nothing the far end of the flow could not reach by itself; the same frame with the source port changed by one is dropped by the firewall. Routed throughput is unchanged.

The key masks of flows also compare the FIN, SYN and RST flags of a TCP header, which an entry wants clear: a segment that opens or ends a connection matches no entry and goes to the stack, which sees the connection end and removes its flow at once. Measured on the board: the colliding frame reaches the host with ACK or PSH and not with FIN, SYN or RST, and the flows of closed connections leave the table within seconds. A flow that comes in through the front port is stored under a mask that compares the logical port of the frame as well (5 for the user port, measured: compared as 6, every flow goes back to the stack), so a frame of the PON does not match it.

A packet is taken out of a tunnel by a classifier rule that compares both addresses of its outer header and its next header, as the software path does: one that comes from elsewhere, or is for another address, keeps its header and goes to the stack. The short IPv6 key of the classifier holds a single address, with a bit that says whether it is the source or the destination; the rule uses the full key, which takes two entries of the table. Measured on the board with an offloaded TCP connection through the tunnel: a packet of that connection sent from another outer source reaches the host when the destination alone is compared and does not with both; one sent from the far end to another address of the unit reaches it when the source alone is compared and does not with both; the throughput out of the tunnel is unchanged.

The key of every flow of a flow table holds the port its frames come in through: the front port, or for the PON the logical port of the LLID index (0x20 for index 0), which is the number the engine gives a frame of the PON. A frame that comes in through another port with the signature of a flow is not taken for it. Measured on a registered line by setting the port of the key of the flows of the PON by hand: downloads through the unit run at 2.8 to 3.0 Gbit/s with 0x20, IPv6 and IPv4 out of the tunnel, and through the CPU at 0.3 Gbit/s with 0, 7, 0x1f, 0x21 and 0x30.

Frames from the PON already go through the layer-3 engine with the WAN profile. Towards the PON a flow, an egress interface or a tunnel names destination `0x1c` and never a port of the PON: the table formats refuse every other port of the PON, so that no entry reaches the PON MAC past the switch of the layer-2 engine (see [Switches towards the PON](#switches-towards-the-pon)). A flow can therefore be given at any time; it carries frames only while the PON has its user traffic open, and until then they are discarded at the closed switch. Routed frames take the lowest upstream queue of the index unless `pon-queue <n>` chooses another; queue 7 is refused, because the CPU sends every frame of the PON there, the OAM of the link among them, and a routed flow in it could hold the OAM back until the OLT takes the registration back.

A flow that comes in through the PON and is redirected back to it is refused and stays with the stack, whose firewall it would otherwise bypass.

**The tag of a frame.** An egress interface does not edit the tags a frame came with: it gives the number of tags the frame leaves with, zero to two, and each of them. A flow keeps its tag, has it replaced, is given one or loses it, so that a router with an untagged LAN on `uni` and its WAN on a VLAN device of `pon` has both directions of its connections taken, IPv4 through the tunnel included. By hand, `vlan <vid>` and `vlan none` do the same. All of it is measured on the board: replacing a tag between two VLANs; adding one and removing it on a line, with an untagged LAN and the WAN on VLAN 836 of the PON, for TCP and UDP, over IPv6 and over IPv4 through the tunnel. The 802.1p priority of a tag the engine adds is not measured. A flow that would enter a tunnel without a VLAN from a VLAN of the LAN stays with the stack: the interface of such a tunnel keeps the tag a frame came with.

### Traffic counters of the stations

The engine counts nothing for an entry of its exact match table, but it counts the frames and bytes of each egress interface. With the accounting on, the driver gives each station of the local network interfaces of its own instead of a shared one, and keeps 64-bit totals of the IP packets routed to and from it. Stations are told by the Ethernet address the flows are sent to; the first 128 are told apart, and a station that had to share an interface is marked incomplete. No flow is refused because of the accounting.

| Control | Effect |
| --- | --- |
| `saturn_ne.flow_accounting=1` | Accounting on from the start |
| `saturn_ne.tunnel_accounting=1` | With the first, a copy of the tunnel for each station that sends IPv4 into it; without, these flows count for no station |
| `echo "accounting on" > saturn_ne/l3fe` (debugfs) | The same at run time; `accounting tunnels on` for the second |
| `saturn_ne/l3fe_counters` (debugfs) | The totals |
| Generic netlink family `saturn-flow` | The totals for a program, with `CAP_NET_ADMIN` |

Both are off by default, and the engine is then written as without them. They pass host tests; they have not been tried on the board, where several interfaces, or two tunnels, that say the same thing are not known to work.

### Host tests

The gates, the receive-only bring-up and the control state machine are in `drivers/net/ethernet/cortina/saturn_ne/epon_core.rs`, which depends on nothing but `core`. Its tests run on the build machine against a simulated register file:

```sh
cd drivers/net/ethernet/cortina/saturn_ne
rustc --edition 2021 --test -A dead_code -A unexpected_cfgs epon_core.rs -o /tmp/epon && /tmp/epon
rustc --edition 2021 --test -A dead_code -A unexpected_cfgs --cfg CONFIG_CORTINA_SATURN_EPON_TX \
    epon_core.rs -o /tmp/epon-tx && /tmp/epon-tx
```

The simulation judges on its own, after every single write, whether the laser could fire, and it knows what a gate is worth: a released output leaves its line to the pull resistors of a simulated board, a power-down pin only matters on a board that routes it, and every continuous or test mode is taken to light the laser. It can come out of reset with the gates open, hang any indirect access, hold any bit of any gate open, keep a transmit counter at zero, and be a board whose pull resistors turn the laser on. The tests hang each access of the bring-up and of a session in turn, try every command in random order from several callers, and check that light is only ever possible under a live, unlocked and armed session, that every way out of one ends dark, that no sequence of commands powers a module the board did not vouch for, that each level alone keeps the fibre silent, and that a released output or a pin alone does not.

The simulated forwarding engine judges at every access that the switch of the routed frames is open only where user traffic is, that user traffic only opens on a registered index with its route, and that a route only opens to a registered index. It can refuse writes for good or once, be unreadable, hold a stray entry and be written from outside; the tests take each way out of a session with each switch stuck, fail every single write of a session in turn, and fail writes at random beside the random commands. The tests of the laser watch count runs of high samples, dense, unbroken and across the wrap of the counter (a busy link at 65 % of a cycle never reaches the default limit), and check that a line held high trips the port at the tick, between ticks and on a command, armed or not, never from a module without supply, that nothing is armed while the watch does not sample, and that an armed port goes dark when it stops. The formats of the layer-3 engine (`l3fe_core.rs`) have host tests of their own, built the same way, which go through every port as an exit to check that only the switch can name the PON.

### Before a fibre

On a board without a fibre, with the supply of the optical module released to the driver, the port comes up listening: twelve gates read back closed, the serdes reports its three clocks and no signal, the local MPCP time runs, no control frame is sent, and the diagnostics of the optical module show a bias current of zero and a transmit power at their floor. Most registers of the MAC are in the clock domains of the serdes and stop the bus when touched before it runs; the driver brings the serdes up first and never touches a register that would not answer. With a kernel built to transmit and a device tree that allows it, every request that could lead to a transmission is refused there as designed: an unlock that names another unit, a session that did not unlock, and arming while the receiver is not synchronised, which without a fibre is always. The upstream controller reports ready after its reset. The switches towards the PON read back closed from the first audit: every route to the sink in the four sets of the map, the eight entries of the table closed, the egress entries empty. The laser watch takes about a thousand samples a second, none of them high. With a bench kernel, an injected write or read failure and a stray entry each trip the port within about 100 ms, module supply cut; `inject high` trips it once the limit has passed, and under `inject stall` the watch reports that it is not sampling and arming is refused. What the gates do to the optical module is otherwise inferred from register descriptions and from the vendor software. Before the unit is connected to a PON:

1. with the unit powered and held in reset or stopped at the boot loader prompt, measure the level of the burst-enable and transmit-disable pins of the optical module and of its supply, and, with an optical power meter on the transmit side, that no light leaves it. This is the state the released outputs give, and the state the board is in before any software runs;
2. read `devmem 0x1c100050` and `0x1c100058` under the vendor firmware: the function enables and the GPIO bank word it leaves (see [Pin multiplexing](#pin-multiplexing));
3. boot this kernel with `f-mdonu05a-pon` as it is (module supply held off) and check the log: twelve gates closed, the state of the detector, no trip;
4. only if step 1 found the two lines inactive and no light, add `cortina,pon-dark-when-released` and measure again that no light leaves the module: during the boot, with the port listening, and after each failure this driver can be made to take;
5. only then connect it, with the default kernel, to listen.

### On a line

On a 10G/1G-EPON line, with a kernel built to transmit, a device tree that allows it and the OAM daemon:

- the receiver synchronises 0.4 s after the optical module gets its supply, and the FEC decoder corrects a few tens of code words per minute at -26 dBm, none left uncorrected;
- listening, `pon-bc` carries the broadcast OAM of the operator and the MAC learns the address of the OLT; nothing is transmitted;
- armed, the MAC registers within a second. The OAM discovery completes 1.6 s after the start of the daemon, and the OLT then reads the identity of the unit, sets up encryption and a first key, the queues, the classification rules and the REPORT thresholds, and enables user traffic, 5 s in all. A new key is exchanged when the expiry time the OLT set, ten minutes, runs out;
- user traffic goes through the CPU: router advertisements, DHCPv6 with a delegated prefix and an IPv4-in-IPv6 tunnel on a VLAN device of `pon`, 170 to 190 Mbit/s downstream to a host behind the user port, IPv4 through NAT and the tunnel as well as IPv6;
- the multicast of the operator for the VLAN of the WAN, such as its unsolicited router advertisements, comes down the broadcast channel: it is delivered on `pon-bc`, never on `pon`. A router that listens on a VLAN device of `pon` alone gets a single advertisement, the answer to its own solicitation, and loses its default route when the lifetime of that one runs out, four hours on this line, while the PON session stays up. Handing the tagged frames of that VLAN from `pon-bc` to `pon` keeps the route renewed, and the untagged OAM stays on `pon-bc`: `tc qdisc replace dev pon-bc clsact`, then `tc filter replace dev pon-bc ingress protocol 802.1Q pref 10 handle 1 flower vlan_id <vlan> action mirred ingress redirect dev pon` (the kernel needs `CONFIG_NET_SCH_INGRESS`, `CONFIG_NET_CLS_ACT`, `CONFIG_NET_CLS_FLOWER` and `CONFIG_NET_ACT_MIRRED`, which the defconfig does not set);
- with the flow table offloaded to the layer-3 engine (`flags offload`, holding `uni` and `pon`), the unit routes 3.1 Gbit/s downstream on one TCP connection and 4.6 Gbit/s on four, IPv6 routed and IPv4 through NAT and the IPv4-in-IPv6 tunnel alike, with no frame dropped by the engine; on the bench, without a fibre, the same path carries 6.6 Gbit/s. The frames the engine routes from the user port to the PON are served by the OLT on upstream queue 0. Upstream, the same path holds 200, 400, 500 and 600 Mbit/s on one TCP connection for 30 s each without a retransmission, IPv6 routed, and 600 Mbit/s of IPv4 through NAT and the tunnel; a speed test over several connections gives 4.6 Gbit/s down and 840 Mbit/s up, and with both directions saturated at once the unit carries 4.3 Gbit/s down and 820 Mbit/s up;
- when the session of the OAM daemon ends during a transfer routed in hardware, the switches towards the PON read back closed, the transmit counters of the LLID stop within a second and frames are dropped at the closed table. After a new registration the flows resume by themselves once the DHCPv6 client has renewed: the operator edge forwards nothing for the unit after a new registration until a DHCPv6 renewal;
- disarming and the end of a session leave the port dark and not tripped: it can be armed again without a restart;
- the unattended service `saturn-line` (mode `line`, see [Test initramfs](#test-initramfs)) brings the router up about 10 s after the kernel starts, and recovers after the OAM daemon is killed, after a stop and start, and after the fibre is pulled and put back: the transmitter is gated 7 ms after the deregistration, the port ends dark and not tripped, and the router is up again 6 s after the link returns; the downstream encryption key is renewed every 600 s without interruption;
- with the PON device and its VLAN device at an MTU of 1540, the IPv4-in-IPv6 tunnel keeps 1500: the first hop answers 1540-byte packets, a 1500-byte IPv4 packet crosses the tunnel without fragmentation, and the layer-3 engine routes these frames at the same rates as at 1500. The router advertisements of the line do not lower the MTU of the VLAN device.

The laser watch of the driver samples the transmit-detect line of the optical module (also bit 1 of the module pins in the status of `saturn-epon`). On a registered line, with its limit set to 0, the port trips at the next burst, about 50 ms later: port down, module supply cut, transmission locked until the next boot. A registered line under downstream load shows the line high in at most 5 % of the samples, in runs of at most 3 samples; under upstream load it shows it high in 32 % of the samples at 200 Mbit/s, 58 % at 400 and 74 % at 600, in runs of at most 32 samples, and at 840 Mbit/s in 93 % of the samples, in runs of up to 133, measured with a limit of 200 ms that the port did not reach; the default limit of 3 s is more than twenty times the longest of these runs; an idle registered link shows it high in well under 1 % of the samples, and a port that is dark again never. The diagnostics of this module do not help: they show the bias current and the power of its bursts, not an average, and keep the last values once it has stopped transmitting.

### Device trees

| File | Network |
| --- | --- |
| `f-mdonu05a.dts` | Management port only (gigabit port 3 through the CPU packet memory). The default built-in one: it touches the least hardware |
| `f-mdonu05a-uni.dts` | Network engine with the user port, `uni`; line rate from the module in the SFP cage |
| `f-mdonu05a-uni-10g.dts` | Network engine with the user port forced to 10GBASE-R; cage not managed |
| `f-mdonu05a-pon.dts` | Network engine with the user port and the PON port, listening, the optical module unpowered until the board is vouched for |

The [OpenWrt target](../openwrt/README.md#kernel) builds on them: its files of the same names add its flash layout and the serdes settings, and `f-mdonu05a-pon-listen` and `f-mdonu05a-pon-line` supply the optical module, the last one with the permission to transmit. `build-images.sh` takes them with `DTS_DIR=<directory>`, and `FIT_CONFIG` names the default configuration of the FIT image. The image of [`build-all.sh`](../build-all.sh) is made that way, with `f-mdonu05a-pon-line`.

The management port and the network engine use the same network interface block and reset it: a device tree enables one of the two.

The device trees are linked into the kernel, and the one named by `CONFIG_CORTINA_SATURN_BUILTIN_DTB_NAME` is used when the bootloader passes none, which is the case with `go`. To use another one, pass it to the kernel (UHI), or build with it as the built-in:

```sh
docker run --rm -e BUILTIN_DTB=f-mdonu05a-uni-10g -v <kernel tree>:/linux -v <output>:/out \
    -v "$PWD":/saturn saturn-sfu/kernel-build /saturn/build-images.sh /linux /out [initramfs.cpio.gz]
```

## Test initramfs

`initramfs/build-initramfs.sh` builds a static busybox with the toolchain of this repository (MIPS II, soft float, musl, thread pointer in TLPTR) and an init that opens a shell on the console. That init also confirms the start to [the U-Boot of this repository](../u-boot/README.md#starts-that-nobody-confirms): it stops the watchdog of the SoC, and clears the count of starts when the memory described to the kernel shows that the boot loader keeps one. Run it in the toolchain image; see the comments in the script.


The init reads the mode of the start: `saturn.mode=<mode>` on the kernel command line, else the string `saturn,mode` of `/chosen` in the device tree, else `line` when the device tree has a PON port and `shell` when it has none. In mode `shell` nothing more is started. In mode `line` it starts `saturn-line`, a service that takes the unit onto its PON line with nobody at the console: it waits for the downstream signal, starts the OAM daemon, waits for the registration and for the OLT to open user traffic, brings a router up through a hook, watches the port every second, and after a deregistration or a loss of signal takes everything down, checks that the port is dark and tries again after a delay that doubles from 30 s to 15 minutes. A port that tripped is left alone until the next start. `saturn-line start|stop|status|log` drive it by hand.

The service refuses to start, and says why, unless everything a line needs is there: the daemon and its control tool, the [settings of a line](#settings-of-a-line) in `/etc/saturn/line` with the address of the unit, a kernel and a device tree that allow transmission, and a laser watch of the driver that is sampling the transmit-detect line of the optical module (`saturn_ne/pon_laser` in debugfs). An image adds its own steps to the start with `/etc/saturn/rc`.

### Settings of a line

The service reads three files of `/etc/saturn/line`:

| File | Content |
| --- | --- |
| `oamd.toml` | The configuration of the daemon, from [`oamd.example.toml`](../oamd/oamd.example.toml), without an address. `[identity] mac` is the address the unit registers with, the one the line knows ([docs/free-line.md](../docs/free-line.md)); the attributes the OLT reads are placeholders |
| `router` | An executable called with `check`, `up`, `down` or `status`: it sets the addresses and the routes of the line, and undoes them. The one of the archive puts the WAN on a VLAN of the PON port, with IPv6 from the router advertisements and IPv4 from a DHCP server, and forwards between it and the user port; a delegated prefix, a tunnel or a filter is to be added |
| `line.conf` | Shell assignments: `WAN_VLAN`, `LAN_ADDR`, and the settings at the head of `saturn-line` (time limits, delays, `CPU_PORT`) |

Until the address is given the service refuses to start and says so:

```sh
vi /etc/saturn/line/oamd.toml       # [identity] mac = "..."
saturn-line start
```

The next starts of the unit need nothing more. `/etc/saturn` is a UBIFS volume, `saturn`, that the init creates in the `ubi` partition of the flash at the first start and fills with the files above; what is there is never written over. When the flash has no such partition, or no room for the volume, the files are in RAM: the banner of the start says which.

`PROGRAMS=<directory>` gives `oamd` and `ponctl` to `build-initramfs.sh`. In `oamd/`, the two programs, static, in `target/mipsel-taroko-linux-musl/release/` and its `examples/`:

```sh
../toolchain/run.sh cargo build --release -p oamd --bins --example ponctl \
    --target /opt/taroko/rust/targets/mipsel-taroko-linux-musl.json \
    -Zbuild-std=std,panic_abort -Zjson-target-spec
```

`OVERLAY=<directory>` copies a directory over the archive: other programs, or files of `/etc/saturn` for a unit, which then hold its identity.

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

From the flash, with the raw image stored at the start of a partition (here `image1`, at `0x3400000`):

```
spi_nand probe
spi_nand read 0x80010000 0x3400000 0xa00000
go 0x80010000
```

The same three commands, separated by `;`, make a `bootcmd`. The vendor bootloader never reads its environment from the flash: a `bootcmd` only takes effect in the default environment built into the bootloader itself. With a partition table that also takes BL2 past its image check (`docs/secure-boot.md`), the board reaches the shell from power-on without anything typed on the console. This start from the flash runs on the board: the bootloader reads 10 MiB and the kernel reaches its shell.

Over the console alone, `loadx 0x80010000 921600` takes the image with XMODEM and switches the line to 921600 baud for the transfer (the bootloader asks for a key at the new rate before, and for another at the end to come back): an 8 MiB image goes through in about 100 seconds. Compare `crc32 0x80010000 <size>` with the CRC-32 of the file before `go`.

### From a bootloader with `bootm`

[The U-Boot of this repository](../u-boot/README.md) reads `image.fit` from the flash, checks it and starts it:

```
bootm 0x81000000                      # default configuration
bootm 0x81000000#f-mdonu05a-uni-10g   # another device tree of the same image
```

The kernel then uses the device tree it is given and ignores its built-in one: one image serves every variant of the board. This is how the board starts from power-on: 1.9 seconds from the first read of the flash to the first line of the kernel. With the legacy image and a separate device tree:

```
bootm 0x85000000 - 0x84f00000
```

### Under QEMU

With [a QEMU that models the platform](../toolchain/patches/qemu-system/README.md) (machine `saturn-sfu`, CPU `rlx5281`):

```sh
qemu-system-mipsel -M saturn-sfu -display none -serial stdio -no-reboot \
    -kernel vmlinux -dtb f-mdonu05a.dtb \
    -global saturn-spinand.dump=<flash dump> -nic user
```

Add `-initrd initramfs.cpio.gz` when the initramfs is not built into the kernel.

The user port needs a QEMU that models the CPU queue manager and the CPU transmit DMA; pass `-dtb f-mdonu05a-uni-10g.dtb`. Where the model has no XFI PCS (the link bit never rises), a device tree with a `fixed-link` in the port node in place of `managed` exercises the CPU path alone.

## Status

Runs on the board, started with `go` from the vendor bootloader prompt, with the management and the user port device trees: the kernel boots to the shell of the test initramfs in about one second, with the console working in both directions and the timer and UART interrupts counting. The serial NAND is identified, the vendor bad block table is found and the partitions read back as they were written. The I2C master and its multiplexer answer and the cage of the user port is seen empty. The network engine comes up from reset: both buffer pools fill, the port registers, and opening it programs the MAC, the PCS and the serdes. Given the serdes settings, the user port links with an Intel 82599 over a one metre passive cable, at 10GBASE-R and at 1000BASE-X (with a far end that negotiates under clause 37 and with one that does not), and carries traffic both ways through the queue manager and the transmit DMA, interrupt driven: 20000 pings of 1472 bytes sent as fast as they are answered come back without a loss at either rate, 100 MB fetched over HTTP arrive with the right checksum at about 50 Mbit/s, which is the CPU, and the far end counts no receive error. Without the settings the serdes reports its clock ready and no signal, at either rate, and the far end sees nothing either. The cable used declares 1.3 GBd and is the one the kernel knows as good for 10GBASE-R: with the module-following device tree the port asks for 10GBASE-R and the link with the 82599 is up 0.3 s later. The fall-back to 1000BASE-X after four seconds without a link is seen under emulation, with a far end at either rate and each kind of module; on the board the far end was at 10G each time. The PON device trees run on the board, listening and, with a kernel built to transmit, on a 10G/1G-EPON line (see [On a line](#on-a-line)). The TLB flush covers every entry the refill handler writes: a test program that keeps its process ID in a page at the same address in many processes, while others fork without pause, sees pages of other processes within seconds without the Taroko TLB patch, and none in three minutes and over a hundred thousand forks with it.

Routing through the CPU, measured with the unit as an IPv4 router between two networks behind the user port (each frame crosses the port twice, in then out): 340 Mbit/s of 1400-byte UDP datagrams, 300 Mbit/s without a loss; 81000 packets per second of 64-byte datagrams; 196 Mbit/s of TCP on one stream. The frame data is copied once each way, through the cache; with the pools in coherent memory, uncached here, the same test gave 80 Mbit/s, 54000 packets per second and 68 Mbit/s. The driver also routes in hardware, with the layer-3 engine of the SoC. A netfilter flow table with `flags offload` on the user port is all it takes: the driver sends the frames of the port through the engine while a table holds it, and the kernel hands it each established TCP or UDP connection routed between two networks of the port. Between two VLANs, IPv6 runs at 6.6 Gbit/s of TCP in both directions from the first second. IPv4 behind a NAT and through an IPv4-in-IPv6 tunnel device runs at 6.6 Gbit/s up and 6.4 Gbit/s down, against 130 Mbit/s through the CPU: the driver takes a tunnel of the engine for the first such flow (source translation and encapsulation upstream; outer header removed by a rule of the layer-3 classifier, then destination translation, downstream) and gives it back with the last. A connection in use stays in hardware without a frame reaching the CPU, the age of its entries telling the table that it lives; an idle one leaves the table and the engine about thirty seconds later. A packet without an entry reaches the CPU as received. Without the offload flag the same IPv4 flows take the software fast path of the flow table, at 190 Mbit/s. The debugfs file `saturn_ne/l3fe` shows the tunnels and the flows, and takes them by hand. The frames the engine sends to a front port go through the queue manager, which needs a hardware-managed buffer pool for them: with the CPU pools alone the payload of forwarded frames is wrong as soon as frames queue, and with a pool of a few tens of buffers the IPv4 connection above stays at 3.6 and 2.5 Gbit/s; the driver gives it 1024 buffers. The 6.6 Gbit/s are a limit at the input of the user port, not of the routing: offered the line rate, the port passes 7.1 Gbit/s of line occupancy whatever the frame size (598000 frames per second of 1400-byte datagrams, 1.13 million of 700-byte ones), as much when every frame goes to the CPU port as when the layer-3 engine forwards them, and no drop counter of the engine or of the queue manager moves. Its cause is not established. Not done: the engine counts no frames or bytes for a flow by itself ([Traffic counters of the stations](#traffic-counters-of-the-stations) works around it, off by default); the engine does not signal a packet too large for the tunnel, so the MSS has to be clamped (the first frames of a connection go through the stack, where a rule can do it); a table that holds two front ports paired both ways with their CPU ports is refused. Between the user port and the PON the same offload runs on a line at 3.1 Gbit/s downstream on one connection and 4.6 Gbit/s on four, the PON guarded by a switch of its own that only opens with user traffic and is read back at every tick (see [Routing in hardware](#routing-in-hardware)); upstream through the PON the same path holds 840 Mbit/s over several connections ([On a line](#on-a-line)).

Runs under emulation: the kernel boots to the shell with every driver above probed, reads the flash, finds the vendor bad block table, reads the EEPROMs behind the multiplexer and exchanges traffic on `eth0`. With the user port device trees it exchanges traffic on `uni` through the queue manager and the transmit DMA, interrupt driven; against a model of the XFI PCS and of an SFP module it follows the module (10GBASE-R, 1000BASE-X), keeps the carrier down with an empty cage or a far end at another rate, and holds 10GBASE-R when forced to. With `f-mdonu05a-pon` and a model of the EPON MAC and of the board it brings the PON up with the module unpowered; with the board vouched for it receives, delivers broadcast frames on `pon-bc`, refuses every command that would open a transmit gate, and ends dark with the module supply cut in each failure the model can inject. With a flash model that corrupts quad reads while data lines 2 and 3 are not routed, and a GPIO model that only drives pins handed to it, the flash, the watchdog line, the cage and the module supply work from the reset values of the multiplexer. Still to check on a board:

- the interrupt semantics of the network interface block (the driver has a polling mode), and an I2C transfer with a device that answers data;
- flash erase and write from the kernel driver: the same accesses run on the board from the boot loader of [`../u-boot/`](../u-boot/README.md), not yet from Linux;
- whether the core implements `wait` (the kernel does not use it for idle);
- the CCTL cache semantics, which follow the analysis of the vendor kernel;
- for the user port: the rate search against a far end at 1G on the board, an optical module, insertion and removal with the port open, the byte order of the station address registers of the 10G MAC (pause frames), throughput beyond what the CPU path gives, and the few received frames the interface counts as dropped;
- which value of a GPIO bank bit hands a pin to the GPIO controller, and what the boot chain leaves in the multiplexer;
- for the layer-3 engine: the 802.1p priority of a VLAN tag it adds to a frame that came without one;
- for the PON port, before any fibre: the level of the burst-enable and transmit-disable lines of the module while the SoC does not drive them, that no light leaves the module then, which pin of the module the burst-enable output of the serdes drives and with which polarity select, whether the power-down outputs of the SoC reach the module, what the stuck-laser detector watches, that the block resets leave the laser off, and that every gate reads back as written (a gate that does not keeps the port down, and the log names it).
