# CA8271A as seen by the vendor kernel

Everything below is taken from the vendor kernel console. Addresses are given as printed and still have to be cross-checked against the device tree.

## CPU

| Item | Value |
| --- | --- |
| Core | Realtek "Taroko", MIPS |
| Processor ID | 0x0000dc02 |
| Clock | 666 MHz |
| Instruction cache | 64 kB, 32-byte lines |
| Data cache | 32 kB, 32-byte lines |
| Chip revision | D |

The kernel first identifies the machine as `Sheipa Platform`, then as `Cortina Access Saturn SFU`.

## Clocks

| Clock | Frequency |
| --- | --- |
| CPLL | 2000 MHz |
| CPU | 666.66 MHz |
| Core | 333.33 MHz |
| EAXI | 200 MHz |
| Fabric | 250 MHz |
| Ethernet reference 2 | 250 MHz |
| Peripheral | 125 MHz |
| I/O | 100 MHz |
| OTP | 62 MHz |

The UART base baud rate is 7812500, which is the peripheral clock divided by 16.

## Peripherals

| Block | Address | IRQ | Vendor driver |
| --- | --- | --- | --- |
| SoC control | 0xbc100000 |  | `ca_soc` |
| Reset controllers | 0xbc100028, 0xbc100048 |  | `ca77xx-reset` |
| Thermal sensor | 0xbc10017c |  | `cortina_thermal` |
| Serial NAND controller | 0xb2223000 |  | `ca_spi_nand` |
| SPI | 0xb2224098 | 28 | `spi-ca77xx` |
| I2C | 0xb2224120 | 41 | `ca77xx-i2c` |
| UART0 (console) | 0xb2224148 | 24 |  |
| UART1 | 0xb2224178 | 25 |  |
| GPIO, 4 banks | 0xb2224280 |  | `ca77xx-gpio` |
| Network engine | 0xd0000000 to 0xd0009fff |  | `ca_ne` |
| DMA LSO | 0xd000a000 |  | `ca_ne` |
| Integrated gigabit PHY | 0xd000b000 |  | `ca_ne` |
| XFI | 0xd000c000 |  | `ca_ne` |
| PTP | 0xd000e000 |  | `ca_ne` |
| PON MAC |  | 10 | `ca-pon` |
| Hardware timer |  | 26 |  |
| Inter-processor communication |  | 29 |  |

## Packet engine

The kernel talks to a separate packet engine processor through shared memory. The forwarding database and the tunnel code register on this channel. Where its firmware comes from is not determined yet.

## PON

The vendor driver brings the PON MAC up in 10G EPON mode, with the SerDes in asymmetric 10G/1G mode and downstream encryption enabled. It configures 16 LLIDs with 8 queues each.
