# Register descriptions

Machine-readable description of the CA8271A address map and registers, and of the reference board wiring. Headers, device trees and register documentation are derived from these files; nothing else in the repository restates register addresses.

## Layout

| Path | Content |
| --- | --- |
| `ca8271a/address-map.json` | Address views, bus-to-KSEG1 windows, top-level regions (DRAM, PER, GLOBAL, network engine, SRAMs) |
| `ca8271a/global.json` | SoC control: chip ID, straps, resets, pin multiplexing, clocks, eFuse, thermal sensor |
| `ca8271a/interrupts.json` | CPU interrupt lines, vectored interrupts, interrupt aggregators |
| `ca8271a/per.json` | Peripheral block: flash controllers, watchdog, timer, SPI, MDIO, I2C, UART, GPIO |
| `ca8271a/pe.json` | Packet engine interface: hardware semaphores, IPC |
| `ca8271a/ne.json` | Network engine: port MACs, MDIO, CPU paths, forwarding tables |
| `ca8271a/xfi.json` | XFI port: 10G MAC, flow control, PCS, SerDes |
| `ca8271a/epon.json` | 10G-EPON ONU: EPON MAC (1G and 10G), MPCP engine, 10G encryption core, upstream and downstream PON controllers, PON SerDes |
| `boards/f-mdonu05a.json` | Reference board: GPIO lines and I2C devices |
| `schema.json` | JSON Schema of a single file |
| `check/` | Validator (Rust) |

SoC files describe the chip only. Anything that depends on how a board is wired goes in `boards/`.

## Address views

The CPU is a MIPS core, so the same register can be written three ways:

| View | Example (UART0) | Where it appears |
| --- | --- | --- |
| Physical (`phys`) | `0x12224148` | Canonical form in these files. Use it in device trees and with `ioremap`. |
| KSEG1 (`kseg1`) | `0xb2224148` | `phys + 0xa0000000`: the uncached, unmapped alias of the low 512 MiB. The vendor device tree and bootloaders use these virtual addresses directly. |
| Bus (`bus`) | `0x52224148` | Addresses used by the vendor SDK, shared with the ARM-based members of the family. The SDK translates them to KSEG1 through the windows listed in `address-map.json`, first match wins, then `0xa0000000 | (bus & 0x1fffffff)` as a fallback. |

The vendor kernel also maps some bus addresses directly through the TLB (hardware semaphores at `0x44110000`, XRAM at `0xf4500000`) and those accesses work. Whether every bus address is a real physical alias, or only some ranges are decoded, is not established. When only the bus address is known to work, `phys` is omitted.

The validator checks that `kseg1 = phys + 0xa0000000`, that `phys` lies below 512 MiB, and that `bus` translates through the windows to the same location.

## Files

Every file has a `meta` object (`soc`, `title`, `format_version` = 1; board files add `board`). A SoC file then has any of:

- `windows`: bus-to-KSEG1 translation windows (`bus`, `size`, `kseg1`).
- `regions`: named address ranges without register detail (`name`, `title`, addresses, `size`, optional `parent`).
- `blocks`: register blocks.

A board file has `gpios` and `i2c` lists instead.

### Blocks

| Key | Meaning |
| --- | --- |
| `id` | Unique integer. Ranges by file: 100 GLOBAL, 300 interrupts, 400 PER, 600 packet engine. |
| `name`, `title` | `lower_snake_case` identifier and a short description. Names are unique across all files: regions, blocks and instances share one namespace. |
| `subsystem` | Free grouping label (`gpio`, `uart`, `flash`...). |
| `access_type` | `mmio` (byte offsets from the base) or `cp0` (coprocessor 0 register numbers). |
| `parent` | Enclosing region or block. The validator checks containment. |
| `compatible` | Compatible strings of the vendor device tree, kept to ease reading vendor sources. |
| `phys`, `kseg1`, `bus`, `size` | Base and size, hex strings in lower case (`"0x1c"`). |
| `instances` | For identical blocks at several addresses: a list of `name`, addresses, `irq`, `parent`, `notes`. Addresses then belong to each instance. |
| `stride` | For a block made of repeated units: `var` (unit name), `bytes` (spacing), `count`. Register offsets are relative to the unit. |
| `irq` | Interrupt outputs: `controller` (name of a controller block or instance), `line`, optional `instance` (which unit raises it). |
| `interrupt_controller`, `lines` | Marks a block as an interrupt controller with that many input lines. |
| `clock` | Input clock name. |
| `registers` | Register list, possibly empty when only the block location is known. |
| `notes` | Free text. |

### Registers and fields

Registers: `offset`, `name` (`UPPER_SNAKE_CASE`), `width` (8, 16 or 32), `access`, optional `count` (array of identical consecutive registers), `description`, `fields`.

Fields: `name`, `hi`, `lo` (inclusive bit positions), optional `access`, `description`, and `values` (decimal value to meaning).

| `access` | Meaning |
| --- | --- |
| `R` | Read only |
| `W` | Write only |
| `RW` | Read and write |
| `RMW` | Written by read-modify-write, other bits must be preserved |
| `W1C` | Write 1 to clear |
| `UNK` | Accessed by existing software, direction not determined |

Registers whose role is unknown are still listed when their offset is known, named `REG_xxx` after their offset. Nothing is guessed: a field is only described when its position is known.

### Confidence and sources

Blocks, regions, windows, GPIO and I2C entries must carry `confidence` and `sources`. Registers and fields may override them; otherwise they inherit from the block.

| `confidence` | Meaning |
| --- | --- |
| `confirmed` | Two or more independent sources agree |
| `observed` | Seen in one source: code that accesses the register this way, or a value printed at boot |
| `inferred` | Deduced: naming, symmetry, or the same block on a related SoC |

| `sources` | Meaning |
| --- | --- |
| `vendor-device-tree` | Device tree shipped with the vendor firmware |
| `vendor-kernel` | Vendor Linux kernel and its modules, as shipped |
| `vendor-u-boot` | Vendor U-Boot, as shipped |
| `vendor-userspace` | Vendor init scripts and userspace programs |
| `boot-firmware` | Boot ROM and second boot stage |
| `console` | Boot log of the vendor firmware |
| `related-soc-u-boot` | Upstream U-Boot drivers for the ARM-based Cortina Access CA77xx family, whose peripheral block shares offsets with this chip |
| `related-soc-linux` | Linux drivers posted for the same family |
| `published-vendor-header` | Register header of this chip, generated from the vendor register database and published in a vendor GPL source release |

## Validation

```sh
cargo run --release --manifest-path regs/check/Cargo.toml -- regs
```

Errors fail the run: malformed hex, bad names, unknown keys, inconsistent address views, registers past the block size or overlapping, fields outside the register or overlapping, unknown interrupt controllers, GPIO numbers that do not match bank and bit. Overlapping blocks or regions under the same parent are reported as warnings, since some come from the hardware description itself.

```sh
cargo run --release --manifest-path regs/check/Cargo.toml -- --map regs
```

prints the memory map as a Markdown table, sorted by physical address.
