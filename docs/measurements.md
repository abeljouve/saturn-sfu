# Bench measurements on the Free F-MDONU05A

Raw electrical measurements taken on the reference board. Interpretation is kept to a minimum here: see [hardware.md](hardware.md) for the conclusions and [boot.md](boot.md) for the boot stages.

## Conventions

- Voltages are DC, measured with a multimeter against board ground.
- "Running" means the board is on its own power supply and the vendor firmware has reached the login prompt.
- Diode tests are done with the board unpowered, red probe on ground, black probe on the point under test.
- "Resistance to 3.3 V" is measured with the board unpowered, against pin 8 of the flash, which sits on the 3.3 V plane.
- `OL` means out of range.
- Anything read from a photograph and not measured is listed separately at the end.

## Serial header, TP64 to TP68

Unpopulated 5-pin header next to the flash. Pin 1 is `TP64`, marked with a triangle.

| Test point | Voltage, running | Resistance to ground | Diode test | Result |
| --- | --- | --- | --- | --- |
| TP64 | 0 V | 0 Ω |  | Ground |
| TP65 | 0 V | open | OL | Not connected to any active part |
| TP66 | 0 V | open | OL | Not connected to any active part |
| TP67 | 2.9 V |  |  | Console RX, confirmed by echo at the login prompt |
| TP68 | 3.2 V |  |  | Console TX, confirmed by capture |

- Console settings: 115200 8N1, 3.3 V levels.
- Characters sent on `TP67` during the U-Boot stage do not stop the boot.
- At the login prompt, `root` is asked for a password. An empty password is refused.

## Test point row next to the SoC

Six pads in a row. Physical order along the row: `TP74`, `TP71`, `TP72`, `TP69`, `TP70`, `TP73`.

| Test point | Voltage, running | Diode test | Resistance to ground | Resistance to 3.3 V |
| --- | --- | --- | --- | --- |
| TP74 | 0 V | 0 V | 0 Ω | 15.85 kΩ |
| TP71 | 0.9 to 1.6 V, fluctuating | 0.366 V | 1.235 MΩ | 6.72 MΩ |
| TP72 | 0.9 to 1.6 V, fluctuating | 0.366 V | 7.19 MΩ | 6.72 MΩ |
| TP69 | 0.9 to 1.6 V, fluctuating | 0.366 V | 7.19 MΩ | 6.72 MΩ |
| TP70 | 0.9 to 1.6 V, fluctuating | 0.366 V | 7.19 MΩ | 6.72 MΩ |
| TP73 | 0 V | 0 V | 0 Ω | 15.87 kΩ |

- `TP74` and `TP73` are ground.
- The four signal pads carry no pull-up and no pull-down resistor.
- `TP71` reads a lower resistance to ground than the three others.

## Other test points

| Test point | Location | Voltage, running |
| --- | --- | --- |
| TP31 | Bottom side, group of four | 0.66 V |
| TP32 | Bottom side, group of four | 0.66 V |
| TP33 | Bottom side, group of four | 0.66 V |
| TP34 | Bottom side, group of four | 0.66 V |
| TP35 | Top side, next to the SoC | 0 V |

## 3.3 V rail

| Measurement | Value |
| --- | --- |
| Resistance between the 3.3 V plane and ground, board unpowered | about 15.9 kΩ |
| Rail voltage when fed by a CH341A programmer through the flash supply pin | 3.2 V |

- With the rail fed this way and the main supply unplugged, the power LED lights up and the serial console stays silent.
- The flash supply pin and its decoupling capacitors connect to the plane through vias. No component sits in series.

## Supervisor U500 (SGM706, SOIC-8)

Pinout taken from the manufacturer datasheet and consistent with the surrounding parts.

| Pin | Signal |
| --- | --- |
| 1 | `/MR`, next to the silkscreen triangle and the package dot |
| 2 | VCC |
| 3 | GND |
| 4 | PFI |
| 5 | `/PFO` |
| 6 | WDI |
| 7 | `/RESET` |
| 8 | `/WDO` |

- With pin 1 tied to ground and the board on its own supply, the console stays silent: the SoC is held in reset.
- Removing the link lets the board boot normally.

## Flash U1800 (W25N01GV, WSON-8 8x6 mm)

### On the board

- Pin 1 is at the corner marked by the package dot and by a silkscreen triangle. The yellow paint dot at the opposite corner is not the pin 1 mark.
- The pads extend very little beyond the package. Soldering a wire onto them was not possible.
- Not every bus signal has a resistor next to the flash. Some leave through vias under the package.

### In-circuit identification attempts

Programmer: CH341A, read with SNANDer. All attempts used a WSON-8 8x6 mm pogo-pin probe.

| Setup | Identification read |
| --- | --- |
| Programmer powers the board through the probe, main supply unplugged | `ff ff ff` |
| Board on its own supply, SoC held in reset through `/MR` | `ff ff ff` |
| Probe in the air, its DO pin tied to its ground pin | `00 00` |

- The third line shows that the programmer, its cable and the software do read the data line.
- Repeated probing damaged the solder fillets on the sides of the package. The board still booted afterwards, but the probe no longer made contact.

### Off-board read

The flash was removed with hot air and wired to the programmer with eight wires.

| Setup | Result |
| --- | --- |
| 20 cm wires, no decoupling | Identification correct about one time in two. When correct, both status registers read `ff`. |
| Decoupling capacitor added at the chip | Stable identification |

- Identification: manufacturer `ef`, device `aa 21`. Reported as 128 MB with a 64-byte OOB area.
- Read rate: about 93 kB/s, a little over 20 minutes for the whole device.
- Two full reads with the on-die ECC enabled gave identical files of 134217728 bytes.
- The exposed centre pad was left unconnected during the reads.
- During one unstable attempt the software wrote `ff` to status register 1 and `18` to status register 2. The datasheet lists these bits as volatile. They have not been read back after a power cycle.

## Boot behaviour under a flash read fault

A flash pin was pulled to ground through 100 Ω while U-Boot was validating the image banks. Which pin was used was not recorded.

- U-Boot found the image tag, then reported a CRC failure and a boot command error. The board restarted at once.
- With the fault still applied at the next start, BL1 read a null flash identification and null geometry, then stopped on an exception.

Values printed by BL1 in that state:

| Item | Value |
| --- | --- |
| EPC | 0x9fc0f028 |
| CAUSE | 0x00000024 |
| GLOBAL_STRAP | 0x00008888 |
| GLOBAL_SYSTEM_INTERRUPT | 0x00000044 |
| GLOBAL_JTAG_TAP_CONTROL | 0x00000002 |
| GLOBAL_SOFTWARE | 0x00000000 |
| GLOBAL_SOFTWARE2 | 0x00000000 |
| FLASH_STATUS | 0x00000000 |
| FLASH_FLASH_INTERRUPT | 0x00000001 |

A power cycle without the fault restores a normal boot.

## Component markings

| Ref | Marking | Notes |
| --- | --- | --- |
| U1 | `CORTINA CA8271A MC14UE5 GN01D TAIWAN` | SoC |
| U1700 | `NANYA 2251 NT5CB128M16JR-FL` | DDR3 |
| U1800 | `winbond 25N01GVZEIR 2302` | SPI NAND |
| U700 | `PW544A`, Texas Instruments logo | I2C multiplexer |
| U500 | `SGM706-SYS8 2221C` | Supervisor |
| Q301, Q302, Q303 | `1AM`, SOT-23 | Power input stage |
| C300, C301 | `Z2 470E UD` | Bulk capacitors |

PCB marking: `E010510-0`.

## Read from photographs, not measured

These come from close-up pictures of the top side. They are observations of the copper, not electrical checks.

- `TP67` and `TP68` each have a visible trace on the top layer. `R604`, `C602` and `C603` sit on these traces, which then join three traces running towards the SoC.
- `TP65` and `TP66` have no visible trace on the top layer.
- A trace runs along the bottom of the header to `R602`, next to the flash decoupling capacitors `C1800` and `C1801`.
- Around the flash: `R713`, `R1802` and `R715` on the pin 1 to 4 side, `R1801` on the pin 5 to 8 side, `R603` further out.
- A column of four resistors, `R845` to `R848`, sits on the bus between the SoC and the flash area.
- Pin 1 of U500 leads to a small capacitor and to `R505`.
- The traces from `TP71`/`TP72` and from `TP69`/`TP70` run to the SoC in two groups of three.
- `TP74` has no visible trace on the top layer.

## Not measured yet

- Logic level of the CH341A data lines, 3.3 V or 5 V.
- Idle level of the flash `/CS` line in circuit.
- Value of `R602` and where its two pads lead.
- Continuity between the flash pads and `R845` to `R848`.
- `TP20`, and the resistance of `TP35` to ground.
- Voltages of the core and DDR rails.
- Waveform on `TP69` to `TP72` and on `TP31` to `TP34`.
