# Free F-MDONU05A

External 10G-EPON ONU with two SFP cages: one holds the PON optical transceiver, the other carries the link to the gateway (UNI, the user port).

Parts are identified from their markings, functions from measurements ([measurements.md](measurements.md)) and from the vendor firmware. Anything not yet confirmed is flagged as such.

## Board

PCB marking: `E010510-0`.

| Ref | Part | Function |
| --- | --- | --- |
| U1 | Cortina Access CA8271A | PON SFU SoC, see [soc.md](soc.md) |
| U1700 | Nanya NT5CB128M16JR-FL | DDR3 SDRAM, 2 Gbit (256 MB) |
| U1800 | Winbond W25N01GVZEIR | SPI NAND flash, 1 Gbit (128 MB), WSON-8 8x6 mm; the `R` suffix matters for a replacement, see [serial-nand.md](serial-nand.md#read-modes-and-the-package-variants) |
| U700 | Texas Instruments, marking `PW544A` | 4-channel I2C multiplexer, PCA9544 compatible, address `0x70` |
| U500 | SGMICRO SGM706, SOIC-8 | Supply supervisor and watchdog, generates the SoC reset |
| U2100 | Marking not read, QFN | Power stage, presumably the main regulator |
| U1900 | Marking `CHT`, SOIC-8 | Not identified, next to one SFP cage |
| U800, U801 | Markings not read | Not identified, next to the right-hand SFP cage |
| Q301, Q302, Q303 | SOT-23 | Transistors of the power input stage |
| C300, C301 | About 470 µF | Bulk capacitors next to the barrel jacks |

A square metal part south-west of the SoC is presumably its crystal or oscillator; not checked.

## I2C devices

Behind the U700 multiplexer. The LED controller is **measured**: address `0x59` answers on channel 2 and on no other; the two module EEPROMs follow from the vendor scripts and need a module in place to be seen:

| Channel | Address | Device |
| --- | --- | --- |
| 0 | `0x50`, `0x51` | PON module EEPROM, identification and diagnostics |
| 1 | `0x50`, `0x51` | User port module EEPROM |
| 2 | `0x59` | LED controller, ST LED1202: user port red and green, PON red and green, an RJ45 green channel. A second address, `0x5c`, answers on the same channel |
| 3 | | Nothing answers |

The machine-readable list is [`regs/boards/f-mdonu05a.json`](../regs/boards/f-mdonu05a.json).

## GPIO

The roles of the GPIO lines of bank 0 come from the vendor device tree and init scripts; the full list is in [`regs/boards/f-mdonu05a.json`](../regs/boards/f-mdonu05a.json). In short:

| GPIO | Role | Direction |
| --- | --- | --- |
| 1 | Dying gasp | Input |
| 2, 4, 9 | User port module power, TX_DISABLE, presence | Output, output, input |
| 3 | External watchdog input (WDI of U500) | Output |
| 6 | Boot mode: low selects the factory test mode | Input |
| 7 | Low forces image bank 0 | Input |
| 10, 12, 13 | PON module power, presence, loss of signal | Output, input, input |
| 11 | Named `watchDog_enable` by the vendor software; effect on this board not determined | Output |

GPIO 1 reads high while the supply holds and goes low when it fails. **Measured** with the 19 V input switched off at the bench supply, the input register of bank 0 read in a loop about every 14 ms and printed on the console: the line was low in the last sample the board printed, and the board printed nothing after it. The time left between the fall of the line and the loss of the console is therefore of the order of 15 ms or less on this bench: enough for an interrupt handler to queue a frame, not for user space to react.

No pull resistor is configured by software on GPIO6 and GPIO7. GPIO7 is the push button `SW800`, pulled up on the board (10 kΩ to 3.3 V) and grounded while the button is held: the line reads 0 at the boot loader prompt with the button held and 1 with it released. The pin of GPIO6 on the board is not determined.

No GPIO drives the TX_DISABLE pin of the PON module, and the loss of signal and transmit fault pins of the user port module are not wired to GPIOs either (**static**: vendor device tree and scripts). How the laser of the PON module is held off is described in [pon.md](pon.md#laser-and-safety-on-a-shared-pon).

## Connectors and test points

- Two SFP cages. Which one is the PON cage is not determined from the board alone.
- Two DC barrel jacks (`J3` and a second one). The role of the second one is not determined.
- One push button, `SW800`, labelled reset on the enclosure. It is the rescue input, GPIO7, and has no link to the reset input of the supervisor. **Measured**
- Supply: 12 to 19 V DC. The board starts and runs at both ends of this range. Under OpenWrt at 19 V it draws 220 to 280 mA, with peaks near 800 mA. **Measured**
- One unpopulated 5-pin header (`TP64` to `TP68`) next to the flash: the serial console.
- A row of six test points next to the SoC.
- Isolated test pads, among them `TP6`, `TP7`, `TP20` and `TP35` on the top side, and a group of four, `TP31` to `TP34`, on the bottom side.

| Test point | State | Source |
| --- | --- | --- |
| TP64 | Ground | Measured |
| TP65, TP66 | Not connected to any active part | Measured |
| TP67, TP68 | Console RX, TX | Measured |
| TP74, TP73 | Ground | Measured |
| TP71, TP72, TP69, TP70 | Two pairs routed to the SoC, no pull resistor, 0.9 to 1.6 V fluctuating while running | Measured |
| TP31 to TP34 | 0.66 V while running | Measured |
| TP35 | 0 V while running | Measured |
| TP6, TP7, TP20 | Not measured | |

## Serial console

3.3 V UART, 115200 8N1, on the unpopulated 5-pin header. Pin 1 is marked with a triangle.

| Pin | Test point | Signal |
| --- | --- | --- |
| 1 | TP64 | GND |
| 2 | TP65 | Not connected to any active part |
| 3 | TP66 | Not connected to any active part |
| 4 | TP67 | RX (board input) |
| 5 | TP68 | TX (board output) |

The header is not connected to the flash. The second UART of the SoC is not known to reach the board edge.

## Test point row

Physical order: `TP74`, `TP71`, `TP72`, `TP69`, `TP70`, `TP73`. The two outer pads are ground; the four inner pads form two pairs that run to the SoC, carry no pull resistor and sit at mid-rail. They are not a JTAG port.

**Hypothesis, not confirmed:** they are two of the four MDI pairs of the integrated gigabit PHY (network engine port 3, see [network.md](network.md#ports)), which would give a 100BASE-TX link for a factory test fixture. Indications: the board has no RJ45 socket while the vendor firmware initialises this PHY, U-Boot defaults to port 3, and the factory test mode enables port 3. Whether `TP31` to `TP34` belong to the same port is not determined. Checking it needs a 10/100 link through magnetics, with the board in factory mode.

## Reset and watchdog

- Pin 1 of U500 is the manual reset input (`/MR`), the pin next to the silkscreen triangle. Tying it to ground keeps the SoC in reset for as long as the link stays in place; the neighbouring pin 2 is the 3.3 V supply. **Measured**
- The vendor device tree connects GPIO3 to the watchdog input as a toggled GPIO watchdog with a 100 ms margin, driven by Linux from early boot and impossible to stop.
- Nothing toggles GPIO3 before Linux: BL2 selects the GPIO function for the pin and leaves it an input (output latch high), U-Boot never touches it (**static**). The unmodified board boots through BL1, BL2 and U-Boot to the login prompt without any reset. **Inferred:** the watchdog is inactive while its input floats, as the SGM706 family allows. **Measured:** a kernel that toggles GPIO3 as the vendor one does, then freezes with the pin still an output, is not reset within four minutes; whether the watchdog output of U500 reaches its reset input, and whether GPIO3 reaches its watchdog input, is not determined. Until it is, a kernel that drives GPIO3 must keep toggling it.
- The peripheral watchdog of the SoC (`0x1222401c`) resets the whole chip when it expires, with the scope set in the configuration word of the SoC control block (`0x1c100048`, bits 4, 6, 7 and 8), and the board boots again. **Measured**

## Reading the flash

The chip itself, its read modes, what the boot stages expect from it and what a clone has to reproduce are described in [serial-nand.md](serial-nand.md). On the board:

- The flash supply pin sits directly on the 3.3 V plane: a programmer that powers the chip in circuit powers the whole rail.
- The pads of the WSON-8 footprint barely extend beyond the package. A pogo-pin probe does not make reliable contact, and in-circuit identification was never obtained on this board, with or without the SoC held in reset.
- Read off board, the chip needs a decoupling capacitor right at its pins and short wires. Without them the identification is intermittent.
- The exposed centre pad does not need to be connected for reading.
- Holding a flash line faulty makes the boot stages fail in a way that depends on the moment: see [boot.md](boot.md#bl1) and [measurements.md](measurements.md#boot-behaviour-under-a-flash-read-fault).

## Bundled modules

| Label | Manufacturer part | Description |
| --- | --- | --- |
| F-SFPONU1A | WTD RTXM166-401-C13 | EPON ONU optical transceiver, Tx 1310 nm. The RTXM166-401 datasheet describes a 10G/1G asymmetric SFP+ module with a 1577 nm receiver. |
| F-SFPDAC1G | TLE Tung-Li OF001-003C | SFP direct-attach cable, 1G |

The user port speed follows the module EEPROM, see [network.md](network.md#xfi-and-the-user-port).

## Open questions

- Pin of GPIO6. A pad at 3.3 V through a pull-up is expected.
- Which cage is the PON cage.
- Function of the test-point row and of `TP31` to `TP34`.
- Role of the second barrel jack.
