# saturn-sfu

Open-source Linux support for the Cortina Access "Saturn SFU" PON SoC family (CA8271x), built from source only.

## Goals

- Boot a current Linux kernel on CA8271x hardware without vendor binaries.
- Provide an OpenWrt target.
- Bring up the 10G UNI and the 10G-EPON MAC with free drivers.
- Document the SoC: memory map, registers, boot flow.

## Status

Early work. Nothing here is usable yet.

## Target hardware

| Device | SoC | Notes |
| --- | --- | --- |
| Free F-MDONU05A | CA8271A | Reference board, see [docs/hardware.md](docs/hardware.md) |

## Layout

| Path | Content |
| --- | --- |
| `docs/` | Board, SoC, boot flow and PON documentation |
| `regs/` | Machine-readable register descriptions, the single source for headers and register documentation |
| `linux/` | Out-of-tree kernel drivers and device trees |
| `u-boot/` | Bootloader support |
| `openwrt/` | OpenWrt target |
| `oamd/` | Userspace OAM daemon |
| `tools/` | Dump, extraction and register tooling |

## Disclaimer

This is an independent project, not affiliated with or endorsed by any vendor or operator. All trademarks belong to their respective owners. No vendor firmware, binary or source code is distributed here.
