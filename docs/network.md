# Network engine

The network engine of the CA8271A switches frames between the PON MAC, the Ethernet ports and the CPU in hardware. This page describes it as the vendor drivers use it. The PON protocols are in [pon.md](pon.md).

Everything here is **found by static analysis of the vendor kernel modules and scripts, and from the boot console; not exercised on hardware** unless marked otherwise. Register-level detail belongs in [`regs/`](../regs/README.md) and is not repeated here.

## Relation to other Cortina Access chips

The NI block of this SoC is the one of the ARM-based Cortina Access chips (the "Presidio" board supported by upstream U-Boot), at other addresses. The per-port GE registers, the MDIO controller and the XRAM path to the CPU have the layout of the upstream U-Boot `cortina_ni.h`, checked field by field on three registers. The upstream U-Boot `cortina_ni` driver is therefore a direct model for a first link on the GE port.

## Blocks

Offsets from the network engine base (physical `0x14000000`, vendor SDK bus address `0xd0000000`):

| Offset | Block | Role |
| --- | --- | --- |
| `0x01000` | L2FE | Layer 2 forwarding: FDB, VLAN, classifier, special packets, mirroring |
| `0x02000` | L2TM | Layer 2 traffic management: scheduler, policers, shapers |
| `0x03000` | L3FE | Layer 3 engine: flows, tunnels |
| `0x04000` | NI | Network interfaces: global, receive demultiplexer, GE MACs, XGE MACs, XRAM |
| `0x05000` | XFI PCS | Two instances, `0x800` apart |
| `0x06000` | L3TE | Layer 3 policers and shapers |
| `0x07000` | L3QM | Buffer pools, CPU queues, virtual output queues |
| `0x0a000` | DMA LSO | CPU transmit rings, segmentation offload |
| `0x0b000` | Integrated gigabit PHY | Memory-mapped MDIO window |
| `0x0c000` | XFI SerDes | Two instances, `0x1000` apart |
| `0x0e000` | PTP | |
| `0x30000` | EPON global, 1G EPON MAC | |
| `0x31000` | 10G EPON MAC | XMAC, 10G PCS and FEC, 10G encryption |
| `0x32000` | MPCP | Multi-point control protocol state machine |
| `0x34000`, `0x36000` | XG-PON and GPON MACs | Not used on this board |
| `0x38000` | PUC | Upstream PON controller: queues and reports |
| `0x39000` | PDC | Downstream PON controller |
| `0x3a000` | PON SerDes | |

## Ports

| Port | Nature | Attachment | Use on the F-MDONU05A |
| --- | --- | --- | --- |
| 3 | GE | Integrated PHY, MDIO address 1, GMII | No socket on the board; see [measurements.md](measurements.md#test-point-row-next-to-the-soc) |
| 4 | GE | External PHY at MDIO address 5, RGMII | Absent on this board (inferred) |
| 5 | XGE, XFI0 | PCS and SerDes instance 0 | User port SFP+ cage |
| 6 | XGE, XFI1 | PCS and SerDes instance 1 | Wiring not determined |
| 7 | PON | EPON MAC and PON SerDes | PON cage |
| `0x10` to `0x17` | CPU ports 0 to 7 | One CPU queue each | Linux network interfaces |

Port numbers 0 to 2 are unused slots of the GE MAC array.

The vendor kernel creates `eth0` on CPU port 0. Bank 0 also creates `eth1` on CPU port 1, with no physical port. The integrated PHY is initialised at boot even though no script uses it. **console**

## Paths to the CPU

Two paths exist. They are described in [`regs/ca8271a/ne.json`](../regs/ca8271a/ne.json) (blocks `ni_xram_ctrl`, `ni_xram`, `l3qm`, `dma_lso_*`).

| Path | Mechanism | Used by |
| --- | --- | --- |
| XRAM | An 8 KiB memory of the NI block, copied word by word by the CPU, no DMA. A 4-bit field of the NI static configuration (`port_to_cpu`) selects the port whose frames go there | The vendor U-Boot (ports 3 and 4 only) and upstream U-Boot `cortina_ni`; the Ethernet driver of this repository. Present but never called in the vendor Linux driver |
| QM | Receive: buffers from pools in DDR, 4-byte descriptors pushed into a FIFO per CPU port and queue, an interrupt per CPU port, NAPI. Transmit: DMA LSO rings of 8-byte descriptors, two virtual ports of eight queues, each packet starting with a 16 or 24-byte header block | The vendor Linux driver |

### XRAM path

**static**, from the vendor U-Boot driver; the same mechanism runs in the Linux driver of [`linux/`](../linux/README.md) under emulation, not yet on hardware.

- The memory sits at offset `0x40000` of the network engine (physical `0x14040000`). The address in the `reg` property of the vendor device tree is a bus address of the ARM-based family; no live code uses it.
- It is addressed in 8-byte units with 10-bit pointers: units `0x000` to `0x2ff` receive, `0x300` to `0x3ff` transmit. Each region wraps at its top.
- A frame starts on a unit. The second word of its first unit is a header: next frame link, valid bytes of the last unit, ownership. On receive the next unit holds a status word (size with FCS, valid, drop, runt, oversize, jumbo, jabber, CRC error, broadcast, multicast and others), then the frame. On transmit the next unit holds an 8-byte CPU tag left at zero, then the frame and its FCS.
- Software owns a read pointer on receive and a write pointer on transmit; hardware publishes the other one. Writing the software pointer frees the space or starts the transmission. The vendor U-Boot sends one frame at a time and computes the FCS itself; whether the MAC recomputes it is not known.
- This path works with the NI block alone: the vendor U-Boot releases only the NI reset and touches neither the forwarding engine, nor the QM, nor the DMA engine.
- **Inferred:** `port_to_cpu` selects one of the GE MACs only. The vendor drivers accept only 3 and 4, the upstream driver says that only one GMAC can connect to the CPU, the receive status carries GE MAC flags, and the XGE and PON MACs have no slot in the per-port GE register array. Whether 5, 6 or 7 work there is not tested; it is a one-register experiment.
- The NI interrupt register has `cpuxram_rxpkt` and `cpuxram_txpkt` sources. The vendor Linux driver enables them without a handler; U-Boot polls. Their behaviour is not confirmed.

### QM path

**static**, from the vendor Linux driver; the formats are known to a few bits. On receive the 8-byte CPU tag is stored big-endian at the start of the buffer, followed by an optional 8-byte CPU header; on transmit the header block is written in little-endian words. The vendor driver uses two buffer pools of 768 buffers of 2048 bytes for the CPU ports. A new driver needs the forwarding engine configured to deliver frames to a CPU port (below), the QM, and the DMA LSO block.

### CPU tag ("header A")

Every frame exchanged with the CPU on the QM path carries an 8-byte tag, two big-endian words:

| Word | Bits | Field |
| --- | --- | --- |
| 1 (bytes 4-7) | 2:0 | Class of service |
| | 8:3 | Destination logical port, or multicast index |
| | 14:9 | Source logical port |
| | 28:15 | Packet size |
| | 29 | Bypass of the forwarding engine |
| | 31:30 | Header type (3: PTP, 2: learning or redirection information) |
| 0 (bytes 0-3) | 7:0 | Multicast group |
| | 10:8 | Drop code |
| | 12:11 | Receive packet type |
| | 13, 14, 15 | No-drop, mirror, mark |
| | 16 | Policer enable (position inferred) |
| | 26:18, 29:27 | Policer, policer group |
| | 30 | Deep queue |
| | 31 | An 8-byte CPU header follows |

- Logical ports: 3 to 6 are the Ethernet ports, `0x10` to `0x17` the CPU ports, and the PON appears as `0x20` plus the LLID index, not as 7. A table of the arbiter maps logical to physical ports.
- On receive the tag gives the source port. On transmit, with the bypass bit set, the destination field sends the frame straight to a port; without it, the frame enters the forwarding engine as coming from the CPU port and the engine decides.
- The vendor transmit path leaves the bypass bit clear for ordinary traffic and sets it for frames whose source address is mapped to an LLID (OAM), and for the raw transmit API, where the caller sets ports and bypass. The operator's configuration sets the destination field to all ones for every interface.
- For PON frames sent through the raw API, word 0 also carries the upstream flow (LLID × 8 + queue) in the policer fields.

The tag is usable as a DSA tag. The same format is used inside the SoC: the forwarding engine exposes it at its input and output, and the downstream PON controller attaches a complete one to each frame it receives.

## Forwarding engine

Layer 2 forwarding (L2FE), layer 2 traffic management (L2TM) and the demultiplexer of the NI. The format of every indirect table (port tables, VLAN, FDB, multicast, classifier, arbiter) comes from a descriptor table that the vendor diagnostic module carries for its debug commands, checked bit for bit against the driver code. Register detail: [`regs/ca8271a/ne.json`](../regs/ca8271a/ne.json) (`l2fe`, `l2tm`).

- **After reset, inferred strong:** the tables are zero, so the engine drops everything at the first stage (a port with spanning tree state zero is blocked) and does not flood (flooding needs a multicast entry, arbiter entries and a group identifier, all programmed explicitly). The care the driver takes to set these fields on all 64 logical ports supports it. No reset value is visible in the firmware: reading the registers right after the resets are released is the first measurement to make.
- **Common base**, always needed: WAN port of the receive multiplexer, the L3FE demultiplexer at its defaults, the multicast replication table cleared, the L2TM queues and output scheduler enabled, the logical-to-physical port map of the arbiter, the arbiter control, and an identity physical-to-logical port table.
- **CPU to a chosen port**: with the bypass bit, the base above and the transmit side of the MAC are presumably enough; only the port map and the L2TM are consulted. Not tested.
- **Learning bridge** (the vendor default, used between the user port and the PON, the CPU being optional): per logical port ingress and egress settings (spanning tree state, WAN flag, membership), one multicast forwarding entry per member, a replication vector, a default VLAN whose member mask lists the ports, and the FDB settings. About a dozen steps, all taken from the vendor driver.
- **Routing between the user port and the PON** (measured, with the driver of [`linux/`](../linux/README.md#routing-in-hardware)): the layer-3 engine routes flows between the user port and the logical port of LLID index 0, IPv4 through NAT and an IPv4-in-IPv6 tunnel included, with no bridge between the two ports. The frames of the PON reach it with the WAN profile; towards the PON it names a destination of its own that the layer-2 engine guards ([EPON MAC](#what-the-hardware-does)).
- Shorter routes, not tested: the downstream PON controller can attach a tag with the bypass bit to the frames of an LLID, which would send them straight to the user port; a GE port has a receive bypass that sets its destination in the NI; the special packet rules and the redirection of dropped frames can send a whole port to the CPU.
- The operator's OAM configures the classifier with rules on VLANs 835 and 836 once the line is provisioned ([pon.md](pon.md#dpoe-extended-oam)).

## Integrated gigabit PHY

- A Realtek-style block of four PHYs at MDIO addresses 1 to 4, identifier `0x001cc900`. Register 31 selects the page.
- The PHYs are reached through a memory-mapped window of the network engine, one 32-bit word per register; other addresses go through the MDIO controller of the peripheral block. The vendor U-Boot places address `a` at `0x80 × a` in the window; the vendor Linux driver uses offset 0 for address 1, which presumably is MDIO address 0, which Realtek PHYs answer as a broadcast. A new driver uses the U-Boot layout, which designates a single PHY.
- **Reset, static:** the vendor U-Boot takes the PHY block out of reset by setting bit 0 of a GLOBAL register (`0x1c100068`), then writes one register of a vendor page, with waits of tens of milliseconds. The vendor Linux driver never does this: it assumes the bootloader did. A kernel started without the vendor network initialisation has to do it; the driver in [`linux/`](../linux/README.md) does it through a reset controller.
- The vendor Linux driver then applies a short page-register sequence close to the one of the upstream U-Boot `ca_phy.c` driver, and calibration values read from the eFuse. The vendor U-Boot applies its own sequence only when it scans for the active port, which the default environment does not do. Neither the upstream U-Boot nor the Linux Realtek PHY driver lists this identifier, and the generic driver's software reset is to be avoided.

## XFI and the user port

Port 5 is the SFP+ cage of the user port; port 6 is the second XFI instance. Register detail: [`regs/ca8271a/xfi.json`](../regs/ca8271a/xfi.json).

### Blocks and bring-up

- Each XFI port has a 10G MAC (XGE), a PCS (SXGMII/XFI) and an analogue SerDes; the PCS reset bits are in the NI interface reset register. There is no separate clock or reset in GLOBAL for XFI; where the SerDes reference clock comes from is not determined.
- Speed codes: 10M, 100M and 1G at 1.25 GBd, 10G at 10.3125 GBd (10GBASE-R), 2.5G at 3.125 GBd, 5G, 2G. The analogue settings for each speed are tables of about 74 register writes built into the vendor driver; the two SerDes share resources, hence variants for mixed speeds.
- The speed change sequence of the vendor driver: release the PCS reset, set up the MAC, hold the SerDes lane, reset the PCS internally, set the mode registers, write the analogue table, trigger a recalibration, release the lane, pulse the PCS reset, write the speed code, enable the MAC, then wait up to 30 ms for the 10G or 1G link bit. The lock indication of the SerDes is a clock-ready bit of its status register.
- The vendor U-Boot does not touch XFI: it accepts ports 3 and 4 only. The user port stays silent until the Linux driver is loaded.
- The driver also knows USXGMII and an automatic mode that cycles through speeds; the operator's configuration uses neither. Whether the 1G mode is 1000BASE-X or SGMII (the operator's configuration comments call it SGMII) is not established.

### Speed selection

The speed is a static choice at boot, read once when the module loads. There is no negotiation at 10G and no hot-plug.

1. The init script fills an interface mode for port 5 in the network configuration file.
2. The driver maps the interface type to a speed code (type 8, commented "10G", gives 10GBASE-R; type 9, commented "1G", gives 1G; unknown types give 1G).
3. It runs the speed change sequence for both XFI instances, even when no port is opened.

What the init scripts put in step 1 depends on the bank and the mode:

| Case | User port speed |
| --- | --- |
| Bank 0, normal | 10GBASE-R from the default configuration (console: `init XFI 0 OK, speed 3`); the cage is unpowered anyway |
| Factory mode | 10GBASE-R, forced by the factory configuration whatever the module |
| Bank 1 | From byte 12 of the module EEPROM (nominal bit rate, units of 100 MBd): 103 or 105 selects 10GBASE-R; 13, any other value, or an unreadable EEPROM selects 1G |

What forces 10G on the user port: a module or cable whose byte 12 is 103 or 105 (10GBASE-SR/LR modules and 10G direct-attach cables), the factory mode, or, with root access, running the speed change sequence again at the 10G code. The bundled direct-attach cable is a 1G one: its byte 12 is 13. It still links at 10GBASE-R when the speed is forced on both sides (**measured** with the driver of [`linux/`](../linux/README.md), against an Intel 82599 and a switch).

### Cage

- Power, TX_DISABLE and presence of the user port module are GPIOs handled by the init scripts, not by the kernel. Its loss of signal and transmit fault pins are not on GPIOs.
- Its EEPROM is on channel 1 of the I2C multiplexer. The vendor kernel reads only the PON module EEPROM; the init scripts read byte 12 of the user port one.
- The XFI section of the SerDes configuration files shipped in the initramfs is not used by the driver.

## EPON MAC

### Modes

| Mode | Downstream / upstream | Use |
| --- | --- | --- |
| 0 | 1G / 1G | |
| 1 | 10G / 1G (`EPON-D10G`, SerDes `XGEPON_ASYM`) | Default, and the bundled module |
| 2 | 10G / 10G | Selected for another operator module |
| 3 to 6 | GPON, XG-PON, XGS-PON, NG-PON2 | Not used; see [pon.md](pon.md#other-pon-standards-and-other-modules) |
| 7 | Active Ethernet on the PON SerDes | Not used |

The init scripts select the mode from the vendor field of the PON module EEPROM. **static**; mode 1 seen on the console.

### Bring-up

1. PON SerDes: reset, then a register/value profile loaded from a CSV file of the initramfs (one column per line rate), then a few built-in writes, wait for the clocks, calibration.
2. EPON MAC reset and configuration, FEC, burst mode, PUC, PDC, MPCP, encryption.
3. Receive at 10G and transmit at 1G opened in mode 1, transmission allowed in the laser control register, interrupts, link supervision every second. From then on only the MPCP block, not yet armed, keeps the laser dark ([pon.md](pon.md#laser-and-safety-on-a-shared-pon)).

Without a fibre the SerDes reports a loss of signal and no synchronisation (`Failed to do psds_sync`), but its clocks are ready and the MAC initialisation completes; the boot continues. **console, static**

Measured on a 10G/1G-EPON line with the driver of this repository:

- **The receiver of the SerDes has to be restarted once light is there.** A receiver enabled before the signal arrives locks on nothing: the SerDes status word changes with the signal, but the 10G PCS never synchronises and counts no code word. Once the receiver enable (bit 15 of the SerDes receiver control, page offset `0x208`) has been dropped and raised again with the signal present, the PCS synchronises.
- **The SerDes status word follows the loss-of-signal input, not the lock.** It reads the value the vendor driver waits for as soon as light arrives, synchronised or not. The polarity of that input is a bit of the global block.
- **Registers that stop the bus.** While the receiver enable is low, a read of the SerDes page or of the EPON global status does not complete and the system hangs. A read past offset `0x13d8` of the EPON block ends in a bus error.

Register detail: [`regs/ca8271a/epon.json`](../regs/ca8271a/epon.json).

### What the hardware does

- **MPCP**: the MPCP block receives the discovery GATE, sends the REGISTER_REQ in the discovery window, receives the REGISTER, sends the REGISTER_ACK and writes the assigned LLID into the LLID table, with no software action between arming and the interrupt (**inferred**: no driver function builds or parses these frames). It also handles normal GATEs, the MPCP clock, drift control and its watchdogs (GATE, MPCP), which deregister on their own. Registration is armed per LLID index by a "start" bit; software sets the timings, the MAC address and the permits, arms the index, then reads the LLID from the table on the "registration changed" interrupt. See [pon.md](pon.md#registration) for who decides to arm.
- **REPORT**: built by the PUC from its virtual output queues (eight per LLID, sixteen LLIDs).
- **Upstream bursts**: the MAC opens the burst enable output of the PON SerDes within the grants; that output presumably drives the burst enable of the optical module (wiring not checked).
- **Downstream decryption**: a MACsec-type core in the 10G MAC, set to AES-CTR. One security association per LLID index, two key slots each, written through an indirect table; the key number in use is a field of the association. See [pon.md](pon.md#downstream-encryption).
- **Downstream**: the PDC gives each received frame a complete CPU tag taken from a per-LLID table, with the logical source port `0x20` plus the LLID index. Opening or closing the user traffic of an LLID is a change of the arbiter port map for that logical port, not a MAC setting.
- **Downstream, towards the CPU** (measured): the frames of every logical PON port are delivered to CPU port 0, whatever CPU port their logical port is paired with, with the 8-byte CPU header and their logical source port in it. A control frame (OAM) also carries a 16-byte internal header in front of its destination address: `00 13 25 00 00 01`, `00 13 25 00 00 <LLID index>`, `FF F1`, two zero bytes. Data frames carry none.
- **Upstream, from the CPU** (measured): a frame sent to logical port `0x20` + index only reaches the PON MAC if the arbiter port map routes that port to it. Routed to the sink, the frame is not transmitted and does not leak to another port; this holds for OAM as well, so the route has to open when the index registers, before any user traffic. OAM and data frames leave with the same internal header and the same flow.
- **Downstream, to a CPU port** (measured): every frame from the PON crosses the layer-3 engine first, OAM included, whether or not anything is routed in hardware. As it is at reset the engine lets none of them out, and no counter tells. It needs its port profiles, the default result of its classifier and default action 0 of its exact match table, which sends what no entry matches to a CPU port.
- **Upstream, routed by the layer-3 engine** (measured): the layer-3 engine does not name the logical PON port of a frame it routes to the PON, but destination `0x1c`, which is no port. The NI hands such a frame back to the L2FE, where the table of behaviours by destination (DPB, eight entries for that destination, one per class of service) gives it a logical destination port and one of the upstream queues of that port, with the bypass of the forwarding decision. Its entry decides alone: closed, the frame is dropped and counted as sent to the black hole; logical port `0x20` + index with the route to the sink, it vanishes without a drop cause and leaks nowhere; logical port `0x20` with the route to the MAC, it leaves in the grants of LLID index 0, and the OLT serves it on upstream queue 0. The driver treats these eight entries, with the egress entry (ELPB) of the logical port, as a switch opened only while user traffic is open, the route of the logical port staying the second lock. Frames sent by the CPU go through neither.
- **Transmit counters** (measured): the burst counter of the upstream controller and the frame counter of the MPCP state machine restart from zero when read. A registered, idle link builds about a thousand bursts per second.

### Kernel and userspace boundary

| Function | Where |
| --- | --- |
| SerDes, MAC, FEC, LLID table, MPCP, GATE, REPORT, decryption | Hardware, configured by the kernel module |
| Arming the registration | Userspace through an ioctl, and the kernel module itself, which re-arms a deregistered LLID under the operator's configuration |
| Registration and link events | Kernel to userspace, netlink: LLID index, LLID, state, deregistration cause |
| OAM frames received | Classified by the kernel driver after reception (EtherType `0x8809`, slow-protocol group address, subtype 3), then delivered over netlink to the process registered for the OAM packet type, with the LLID index. Not through a capture on `eth0` |
| OAM frames sent | Userspace, through an ioctl that sends with the LLID index; the driver prepends a 16-byte internal header and queues the frame in the highest upstream queue of the LLID |
| DPoE OAM, operator OAM, key choice | Userspace |

### Frames between CPU ports

A frame sent by the transmit DMA with the bypass bit and a CPU port as destination comes back in the receive queue of that port, without leaving the chip. No front port has to be up. **Measured** with a program on each core, each with its own CPU port (0 and 6), buffer pool and transmit ring (virtual ports 0 and 1), alone and both at once: 7640 frames of 64 to 1513 bytes, none lost, none wrong. The source in the received tag is the number of the transmit ring (virtual port) the frame was sent from, whatever source the sender wrote in its own tag: `0x10` plus that number once the forwarding engine is set up, `8` plus that number with nothing but the queues set up. The receive interrupt of a port shows in the aggregators of both cores.

**A queue nobody empties does not hold back the others** (measured): of 1000 frames sent to it, 248 wait, one for each buffer of its pool, 752 are counted in `QM_NO_BUF_DROP_CNT`, and the other port receives all of its own meanwhile. Emptied, the queue works again.

## Packet engine

The SoC has a second core of the same family, used by the vendor software as a packet engine. It boots from a 40-byte loader written into the on-chip SRAM, where an address translation unit sends its reset vector, then runs a firmware loaded into DDR at `0x02000000` through the same unit; the reset bits are in GLOBAL. The firmware images in the initramfs are built on Zephyr and offload SRv6 tunnels or software FDB learning. A shared-memory mailbox with doorbell registers and a hardware semaphore links it to Linux.

**On the F-MDONU05A the packet engine is never started**: the loading script requires the service bank and another board type, and the software learning mode is not selected. The console shows no packet engine activity, and the switching between the user port and the PON is done by the network engine alone. A port can ignore it, and give its reserved memory areas back to Linux if it does not start it. This port keeps the 2 MiB at `0x02000000` for the second core, which a remoteproc driver loads and starts with a program of its own ([second-core](../tools/payloads/second-core/README.md#from-linux)); the caches of the two cores do not agree and `ll`/`sc` is not atomic between them, so the second core cannot share the kernel.

The core itself starts on this board with a program of one's own, and is identical to the first one as far as it has been measured: the sequence and the results are in [tools/payloads/second-core](../tools/payloads/second-core/README.md).

## Open questions

- Whether the XRAM path can serve ports 5, 6 or 7.
- Reset values of the forwarding engine tables and registers.
- The last unknown bits of the receive descriptors and of the transmit ring descriptors; whether the receive buffer length counts the FCS.
- Whether the MAC recomputes the FCS on the XRAM transmit path, and how the NI interrupts behave.
- Whether the 1G mode of the XFI PCS is 1000BASE-X or SGMII, and where the SerDes reference clock comes from.
- Which pins the test-point row carries; see [hardware.md](hardware.md).
