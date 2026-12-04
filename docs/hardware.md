# Free F-MDONU05A

External EPON ONU with two SFP cages: one holds the PON optical transceiver, the other carries the link to the gateway (UNI).

Parts are identified from their markings, functions from measurements and from the vendor firmware console. Anything not yet confirmed is flagged as such.

## Board

PCB marking: `E010510-0`.

| Ref | Part | Function |
| --- | --- | --- |
| U1 | Cortina Access CA8271A | PON SFU SoC |
| U1700 | Nanya NT5CB128M16JR-FL | DDR3 SDRAM, 2 Gbit (256 MB) |
| U1800 | Winbond W25N01GVZEIR | SPI NAND flash, 1 Gbit (128 MB), WSON-8 |
| U700 | Texas Instruments, marking `PW544A` | 4-channel I2C multiplexer, PCA9544 compatible, address 0x70 |
| U500 | SGMICRO SGM706, SOIC-8 | Supply supervisor and watchdog, generates the SoC reset |

## Connectors and test points

- Two SFP cages.
- Two DC barrel jacks. The role of the second one is not determined yet.
- One push button (`SW800`).
- One unpopulated 5-pin header (`TP64` to `TP68`) next to the flash: the serial console, see below.
- A row of six test points next to the SoC, see below.

## Test point row

Physical order: `TP74`, `TP71`, `TP72`, `TP69`, `TP70`, `TP73`.

| Test point | Finding |
| --- | --- |
| TP74, TP73 | Ground |
| TP71, TP72 | Routed together to the SoC, no pull resistor, mid-rail level |
| TP69, TP70 | Routed together to the SoC, no pull resistor, mid-rail level |

The four signal pads are not a JTAG port. They look like two differential pairs. Their function is not confirmed yet.

## Serial console

3.3 V UART, 115200 8N1, on the unpopulated 5-pin header. Pin 1 is marked with a triangle.

| Pin | Test point | Signal |
| --- | --- | --- |
| 1 | TP64 | GND |
| 2 | TP65 | Not connected to any active part |
| 3 | TP66 | Not connected to any active part |
| 4 | TP67 | RX (board input) |
| 5 | TP68 | TX (board output) |

The header is not connected to the flash.

## Holding the SoC in reset

Pin 1 of U500 is the manual reset input (`/MR`). It is the pin next to the silkscreen triangle. Tying it to ground keeps the SoC in reset for as long as the link stays in place. The neighbouring pin 2 is the 3.3 V supply.

## Reading the flash

- The flash supply pin sits directly on the 3.3 V plane: a programmer that powers the chip in circuit powers the whole rail.
- The pads of the WSON-8 footprint barely extend beyond the package. A pogo-pin probe does not make reliable contact, and in-circuit identification was never obtained on this board.
- Read off board, the chip needs a decoupling capacitor right at its pins and short wires. Without them the identification is intermittent.
- The exposed centre pad does not need to be connected for reading.

## Bundled modules

| Label | Manufacturer part | Description |
| --- | --- | --- |
| F-SFPONU1A | WTD RTXM166-401-C13 | EPON ONU optical transceiver, Tx 1310 nm. The RTXM166-401 datasheet describes a 10G/1G asymmetric SFP+ module with a 1577 nm receiver. |
| F-SFPDAC1G | TLE Tung-Li OF001-003C | SFP direct-attach cable, 1G |
