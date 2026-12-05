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
| 3 | GE | Integrated PHY, MDIO address 1, GMII | No socket on the board; see [hardware.md](hardware.md#test-point-row) |
| 4 | GE | External PHY at MDIO address 5, RGMII | Absent on this board (inferred) |
| 5 | XGE, XFI0 | PCS and SerDes instance 0 | User port SFP+ cage |
| 6 | XGE, XFI1 | PCS and SerDes instance 1 | Wiring not determined |
| 7 | PON | EPON MAC and PON SerDes | PON cage |
| `0x10` to `0x17` | CPU ports 0 to 7 | One CPU queue each | Linux network interfaces |

Port numbers 0 to 2 are unused slots of the GE MAC array.

The vendor kernel creates `eth0` on CPU port 0. Bank 0 also creates `eth1` on CPU port 1, with no physical port. The integrated PHY is initialised at boot even though no script uses it. **console**

## Paths to the CPU

Two paths exist.

| Path | Mechanism | Used by |
| --- | --- | --- |
| XRAM | A management FIFO in an 8 KiB on-chip memory, no DMA. A 4-bit field of the NI global configuration selects the port whose frames go to the CPU | Upstream U-Boot `cortina_ni`; the vendor U-Boot accepts ports 3 and 4 only. Present but unused in the vendor Linux driver |
| QM | Receive: buffers from DDR pools, descriptors pushed into a per-CPU-port FIFO, interrupt per CPU port, NAPI. Transmit: DMA LSO rings, two virtual ports, eight queues each | Vendor Linux driver |

Whether the XRAM path accepts the XGE or PON ports is not determined. If it does, a first driver could avoid the forwarding engine entirely.

### CPU tag ("header A")

Every frame exchanged with the CPU on the QM path carries an 8-byte header, big-endian:

| Word | Bits | Field |
| --- | --- | --- |
| 1 (bytes 4-7) | 2:0 | Class of service |
| | 8:3 | Destination port, or multicast index |
| | 14:9 | Source port |
| | 28:15 | Packet size |
| | 29 | Bypass of the forwarding engine |
| | 31:30 | Header type (3: PTP, 2: learning or redirection information) |
| 0 (bytes 0-3) | 7:0 | Multicast group |
| | 10:8 | Drop code |
| | 12:11 | Receive packet type |
| | 13, 14, 15 | No-drop, mirror, mark |
| | 26:18, 29:27 | Policer, policer group |
| | 30 | Deep queue |
| | 31 | A second 8-byte CPU header follows |

On receive the header gives the source port; on transmit, with the bypass bit set, the destination port field sends the frame straight to a port. This is usable as a DSA tag. The receive descriptor and the transmit ring formats are only partly known.

## Integrated gigabit PHY

- A Realtek-style block of four PHYs at MDIO addresses 1 to 4, identifier `0x001cc900`. Register 31 selects the page.
- PHY address 1 is reached through a memory-mapped window, one 32-bit word per register, not through the MDIO controller. Addresses 2 to 4 go through the MDIO controller of the peripheral block.
- The vendor driver applies a short page-register initialisation sequence close to the one of the upstream U-Boot `ca_phy.c` driver, then calibration values read from the eFuse. Neither the upstream U-Boot nor the Linux Realtek PHY driver lists this identifier.

## XFI and the user port

- Each XFI port has a PCS and an analogue SerDes. Speed codes: 10M, 100M and 1G at 1.25 Gbit/s, 10G at 10.3125 Gbit/s (10GBASE-R), 2.5G at 3.125 Gbit/s, 5G, 2G. The analogue settings for each speed are tables built into the vendor driver; the two SerDes share resources, hence tables for mixed speeds.
- **The user port speed is chosen once at boot by the vendor init scripts, on the path they take when started from bank 1**, from byte 12 of the SFP EEPROM (nominal bit rate, units of 100 MBd): 103 or 105 selects 10GBASE-R, anything else, or an unreadable EEPROM, selects 1000BASE-X. There is no hot-plug and no negotiation. The bundled direct-attach cable is a 1G one. The value of its byte 12 has not been read.
- The driver also knows USXGMII and an automatic mode that cycles through speeds; the vendor configuration does not use them.
- Power, TX_DISABLE and presence of the user port module are handled by the init scripts through GPIOs, not by the kernel. The kernel reads only the PON module EEPROM.
- The XFI section of the SerDes configuration files shipped in the initramfs is not used by the driver.

## EPON MAC

### Modes

| Mode | Downstream / upstream | Use |
| --- | --- | --- |
| 0 | 1G / 1G | |
| 1 | 10G / 1G (`EPON-D10G`, SerDes `XGEPON_ASYM`) | Default, and the bundled module |
| 2 | 10G / 10G | Selected for another operator module |
| 3 to 6 | GPON, XG-PON, XGS-PON, NG-PON2 | Not used |
| 7 | Active Ethernet on the PON SerDes | Not used |

The init scripts select the mode from the vendor field of the PON module EEPROM. **static**; mode 1 seen on the console.

### Bring-up

1. PON SerDes: reset, then a register/value profile loaded from a CSV file of the initramfs (one column per line rate), then a few built-in writes, wait for the clocks, calibration.
2. EPON MAC reset and configuration, FEC, burst mode, PUC, PDC, MPCP, encryption.
3. Receive at 10G, transmit at 1G in mode 1; laser enabled; interrupts; link supervision every second.

Without a fibre the receive clock of the PON SerDes does not lock and the MAC initialisation stops there; the boot continues. **console**

### What the hardware does

- **MPCP** discovery, registration request, registration acknowledgement, GATE and REPORT are handled by the MPCP block and the PUC. Software sets timings and the MAC address, arms the registration, then reads the assigned LLID on an interrupt.
- **Upstream bursts**: the MAC drives the burst enable of the optical module itself, within the grants.
- **Downstream decryption** (AES-CTR): done by the 10G encryption block. Keys are written by software into a table of security associations, and the active key index is switched by software.
- Sixteen LLIDs with eight queues each.

### Kernel and userspace boundary

| Function | Where |
| --- | --- |
| SerDes, MAC, FEC, LLID table, MPCP, GATE, REPORT, decryption | Hardware, configured by the kernel module |
| Registration decision, reaction to a deregistration | Userspace, through an ioctl device and netlink events |
| OAM frames received | Trapped by "special packet" rules, delivered to userspace on `eth0` and through netlink |
| OAM frames sent | Userspace, through an ioctl that sends with the LLID |
| DPoE OAM, operator OAM, key choice | Userspace |

## Packet engine

The SoC has a second core of the same family, used by the vendor software as a packet engine. It boots from a 40-byte loader written into the network engine SRAM, then runs a firmware loaded into DDR at `0x02000000` through an address translation unit; the reset bits are in GLOBAL. The firmware images in the initramfs are built on Zephyr and offload SRv6 tunnels or software FDB learning. A shared-memory mailbox with doorbell registers and a hardware semaphore links it to Linux.

**On the F-MDONU05A the packet engine is never started**: the loading script requires the service bank and another board type, and the software learning mode is not selected. The console shows no packet engine activity, and the switching between the user port and the PON is done by the network engine alone. A port can ignore it, and give its reserved memory areas back to Linux if it does not start it.

## Open questions

- Whether the XRAM path can serve ports 5, 6 or 7.
- State of the forwarding engine after reset, and the smallest configuration that brings port 5 to the CPU on the QM path.
- Full format of the receive descriptors and of the transmit rings.
- Field layout of the XGE MAC, PUC and PDC registers.
- Which pins the test-point row carries; see [hardware.md](hardware.md).
