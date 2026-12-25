# Boot flow of the vendor firmware

How the Free F-MDONU05A starts, from the boot ROM to the Linux userspace. What each stage verifies is in [secure-boot.md](secure-boot.md); the on-flash structures are in [flash-format.md](flash-format.md).

Sources are marked as follows:

- **console**: seen on the serial console of an unmodified unit (115200 8N1);
- **bench**: measured on the board, see [measurements.md](measurements.md);
- **static**: found by static analysis of the flash dump, not exercised on hardware;
- **emulated**: an isolated code path run in an instruction-set emulator with the hardware inputs forced.

## Stages

| Stage | Runs from | Identification | Role |
| --- | --- | --- | --- |
| BL1 | Boot ROM, physical `0x1fc00000` | `Secure Boot Firmware - Cortina Access Inc.`, v1.3 (957a6b2) | Reads the straps, sets the clocks, probes the serial NAND, loads and authenticates BL2 |
| BL2 | On-chip SRAM, loaded and entered at `0x98055000` | v1.3 (1230a14), a Trusted Firmware-A port | Selects the boot medium, trains the DDR3, loads and authenticates U-Boot |
| U-Boot | DDR, loaded and entered at `0x84000000`, then relocated to the top of RAM | 2015.04, board `Saturn-ASIC`, prompt `Oscar# ` | Selects an image bank, checks its signed image tag, boots the kernel |
| Linux | DDR, loaded at `0x80010000`, entry `0x802a2050` | 4.4.198, `saturn-sfu` vendor tree | Runs from an initramfs built into the kernel image |

## BL1

- BL1 is not stored in the flash: its banner is on the console but not in the dump, and its exception program counter lies in the ROM range (`0x9fc0xxxx`). **console, bench**
- The ROM reads back from the board: 128 KiB at physical `0x1fc00000` from the U-Boot prompt, of which the image fills about the first 96 KiB; the rest reads zero, apart from the last word. The first 96 KiB read through the BL2 monitor are identical. **bench**
- It is a build of the Cortina Access port of Trusted Firmware-A, from the same tree as BL2, with the same serial monitor. It authenticates BL2 against the OTP ([secure-boot.md](secure-boot.md#certificate-chain)). **static**
- The same BL1 version string and build stamp appear on ONUs of other vendors built on the CA8271A. It is a mask ROM, common to several users, but not to the whole family: another vendor's CA8271A device (rev G) shows a BL1 build of 2020 (`035fe7c`). **public boot logs**
- BL1 does not recognise the W25N01GV and falls back to a default serial NAND profile (64-byte OOB, 2048-byte pages, 128 KiB blocks). **console**
- BL1 needs a readable flash. With a flash line held faulty from power-on, it reads a null identification and a null geometry, then stops on a breakpoint exception and prints `EPC`, `CAUSE`, `GLOBAL_STRAP`, `GLOBAL_SYSTEM_INTERRUPT`, `GLOBAL_JTAG_TAP_CONTROL`, `GLOBAL_SOFTWARE`, `GLOBAL_SOFTWARE2`, `FLASH_STATUS` and `FLASH_FLASH_INTERRUPT`. It has no recovery prompt. **bench** The exception is the trap of a division by the null page size, and BL1 loops forever after the report, without a reset. **static**
- The monitor of BL1 is not entered on the reference unit: neither its straps nor its OTP select it, and no failure leads to it ([secure-boot.md](secure-boot.md#consequences)). **static, bench**
- BL1 runs the same partition table parser as BL2, defect included; its effect in BL1 is in [secure-boot.md](secure-boot.md#the-boot-rom-and-the-result-on-the-board). **static, bench**
- When the package check or the authentication of BL2 fails, BL1 walks the eight boot tuples of the OTP, as BL2 does (**static**). They read zero on the reference unit (**bench**): BL1 does not try `fip1`. It prints `OTP Boot Index: No more devices to try 7`, then `Failed to load BL2 firmware.`, and loops forever. **console**, on a partition table in which BL1 does not find `fip0`.

## BL2

BL2 is the first stage stored in the flash, in the firmware image package of the `ssb` partition.

1. Initialises the UART, checks the built-in self-test result, prints `Reduce Power for SFU` and configures GPIO3, which it leaves as an input with its output latch high, then copies the OTP to SRAM. **console, static**
2. Selects the boot medium. It reads the straps and a one-shot boot register (see below), probes the serial NAND again, checks the MBR signature of sector 0, then walks the GUID partition table. On the serial NAND the driver answers the read of sector 0 itself and supplies the signature, so the check that would lead to the serial monitor never fails; the table walk itself has no bound on the number of entries ([secure-boot.md](secure-boot.md#bl2-partition-table-parser)). **static, emulated**
3. Trains and initialises the DDR3 (`DDR3 800MHz`, `DDR Size: 256MB`). **console**
4. Prints its banner, then loads U-Boot through the certificate chain `trusted-key-cert`, `nt-fw-key-cert`, `nt-fw-cert`, and the U-Boot image. **console, static**
5. Jumps to U-Boot at `0x84000000` with no arguments, in kernel mode, DDR and UART0 initialised. **static**

On a definitive failure (`Failed to load BL33`), BL2 loops forever: it does not reset the board. **static**

### Medium selection and fallback

**static**

- The partition is chosen by bit 48 of the GPT entry attributes: `fip0` is marked active, `fip1` standby. Both hold the same package.
- On an authentication failure, BL2 prints `Multiboot: Auth failure detected` and walks a list of eight 4-bit boot tuples stored in the OTP (active or standby partition, medium). With no tuple programmed it prints `No more devices to try` and stops. A fallback to `fip1` therefore only exists if the OTP provides it. On the reference unit the eight tuples read zero (**bench**, see [secure-boot.md](secure-boot.md#otp-layout-used-by-bl2)): there is no fallback.
- A one-shot boot register in GLOBAL (`0x1c1000fc`, physical) makes BL2 boot once from another medium and partition when its low 24 bits hold a magic value; BL2 then replaces the magic with a second one, which makes U-Boot rewrite the bootloader partition at its next start ([secure-boot.md](secure-boot.md#one-shot-boot-register-and-flash-rewrite-by-u-boot)). Never write this register. Medium codes seen in the code: 5 serial NAND (normal case), 6 serial NAND variant, 3 SD/eMMC, 2 serial NOR. The same authentication applies on every medium.
- Drivers for SD/eMMC and serial NOR are present in BL2. Nothing on this board is known to use them.

### Other facts

- BL2 reads version strings of BL1 from the ROM to deduce the chip sub-revision (`Chip Sub-Revision D`). **console, static** The ROM stays readable after BL1: it reads back from the BL2 monitor and from the U-Boot prompt. **bench**
- BL2 contains no watchdog handling. **static**

## U-Boot

U-Boot is the vendor's 2015.04 port, modified by the operator. It is position independent, loaded at `0x84000000` and relocated to the top of the 256 MiB.

### Environment

- The built-in environment is imported unconditionally at every boot (`Using default environment`). The `uboot-env` partition is never read; `saveenv` can still write it, at offset `0x400000`, `0x20000` bytes. **console, static**
- Notable built-in values: `bootcmd=fbxboot`, `bootdelay` (set twice, `1` then `3`; the countdown of factory mode starts at 3), `ipaddr=192.168.1.1`, `serverip=192.168.1.254`, `active_port=3`, `image_addr=0x85000000`, `bootargs=console=ttyS0,115200`. **static**
- U-Boot initialises Ethernet but sends nothing on its own: no network console, no `preboot`, no automatic TFTP. **static**

### Hardware initialisation

Every register write of the vendor U-Boot from its start to its prompt was logged in a full-system emulation of the platform (**emulated**: what the code does with the values the model returns). It writes 25 registers:

- the UART divider and sampling point;
- the serial flash controller: type, timing, then its accesses, the page reads being quad reads;
- the function enables of the pin multiplexer (`0x1c100050` = `0x03000004`), which route data lines 2 and 3 of the flash;
- for its Ethernet driver: the resets of the network interface block and of its transmit DMA, the pad drive of the gigabit port (`0x1c100054`, bits 8:0 = `0x89`), the reset of the built-in gigabit PHY (`0x1c100068` = 1) and one register of that PHY, the MDIO clock, the configuration of the network interface, its MAC address and port 3, and one register of the transmit DMA block (`0x1400ab94` = `0xff`, role not decoded);
- the direction word of GPIO bank 0, all inputs.

The disassembly gives the same list (**static**), and the order and the waits behind it:

- start-up code: `Cause` cleared, which lets the counter run, `Status` with interrupts off, counter and compare cleared; the caches are left as BL2 set them;
- UART: 3 ms before the configuration word is rewritten;
- flash, at every probe: type, bit 24 of the function enables, timing, then a chip reset followed by 1 ms, a wait on the busy bit of the chip (800 ms at most) and 2 ms, the identification, the block protection cleared, and the ECC bit set if it is not;
- network interface: its reset bit raised then lowered at once, then a wait on bit 1 of the register at offset `0x04` of the block (initialisation done). The interface reset word is then written from an uninitialised stack slot with only the bits of the port cleared; on the board it reads back zero;
- gigabit PHY: pad drive, reset released, 50 ms, page register, 50 ms, register 20, 100 ms;
- transmit DMA: its reset released, then the one register written at once;
- the memory size comes from a word BL2 leaves in RAM.

Branches that the built-in environment never takes handle other flash chips, other ports and external PHYs. The kernel of [`../linux/`](../linux/README.md) keeps the wait on the network interface and the delays of the PHY.

It sets no clock, no PLL and no watchdog, and drives no pin. On the board, the registers read at its prompt hold these values (**bench**). The kernel of [`../linux/`](../linux/README.md) writes all of them again itself, with the same values where they matter, except the transmit DMA register, which only the device trees of the user port use and initialise; a boot loader that replaces the vendor one has nothing to reproduce for it.

### Main loop

The standard main loop is modified. It first checks the one-shot boot register ([secure-boot.md](secure-boot.md#one-shot-boot-register-and-flash-rewrite-by-u-boot)), then reads two GPIO lines of bank 0, GPIO6 and GPIO7, both active low, once each, without configuring a pull resistor or the pin multiplexer. **static**

| GPIO6 | Path in `main_loop` | Evidence |
| --- | --- | --- |
| High (normal) | The handler of `bootcmd` is called directly: no countdown, no read of the serial line. If it returns, U-Boot prints `## Error: bootcmd returned` and resets the CPU. | static, emulated; consistent with the bench: characters sent during U-Boot have no effect, and a failed boot restarts the board at once |
| Low (factory mode) | The standard autoboot is used: countdown `Hit any key to stop autoboot` from 3 seconds, then `bootcmd`. Any key, with no password, or a failed boot, leads to the command prompt `Oscar# `. | static, emulated; not tested on hardware |

Both rows were run on the unmodified U-Boot in a full-system emulation of the platform, with a model of the serial NAND controller backed by a flash dump (**emulated**). With GPIO6 high, U-Boot finds bank 1 blank, accepts the tag, CRC and signature of bank 0 and starts the kernel, printing the same lines as the console of the real unit. With GPIO6 low, it counts down from 3, prints `Freebox Testbed mode is ON`, tries bank 0 only and starts the kernel; a key during the countdown gives `Oscar# `. The emulation reads GPIO6 regardless of the pin multiplexer, so it cannot settle the multiplexer question raised in [secure-boot.md](secure-boot.md#factory-mode). Whether the pin is also sampled as a strap at reset is not known: a level forced on it is safer applied after the BL1 banner.

### Bank selection: `fbxboot`

`fbxboot [auto|bank0|bank1|memory]`, `mem` being an alias of `memory`. **static, console**

| Case | Behaviour |
| --- | --- |
| `auto`, GPIO6 low | Prints `Freebox Testbed mode is ON` and boots bank 0 with all partitions writable from Linux (`mtdparts` without `ro`) |
| `auto`, GPIO6 high, GPIO7 low | Boots bank 0 only |
| `auto`, both high | Tries bank 1, then bank 0; partitions `ssb`, `uboot-env`, `image0` and `fbxserial` read-only |
| `memory` | Boots an image already in RAM at `image_addr`, after the same checks |

For each bank: read the tag, check magic, version and section bounds, read the whole image, check the CRC, then the RSA signature, then boot. A failure prints `## <bank> boot failed` and moves to the next bank. There is no boot counter and no rollback: a signed bank 1 that crashes is booted at every start unless GPIO7 is held low. **static, console**

The kernel is booted with the device tree in place (`Booting using the fdt blob at 0x85001000`). U-Boot replaces the `bootargs` of the device tree with its own, followed by `mtdparts=...`, `freebox.bank=<bank>` and `freebox.image_name=<name of the image tag>`. **console, static**

The serial data partition is read and checked against its own signature. A failure only prints `Failed to read fbxserial` and skips the settings derived from it (MAC address, bank and image name variables). **static**

### Commands

The command table has 48 entries. Reachable only from the `Oscar# ` prompt. **static**

| Group | Commands |
| --- | --- |
| Memory | `md`, `mw`, `mm`, `nm`, `cp`, `cmp`, `crc32`, `base`, `mtest`, `loop` |
| Load and run | `loadb`, `loadx`, `loady`, `loads`, `tftpboot`, `go`, `fbxboot` |
| Flash | `spi_nand` (probe, read, write, erase, update, markbad, scrub), `saveenv` |
| Environment and scripting | `env`, `printenv`, `setenv`, `editenv`, `run`, `source`, `test`, `true`, `false`, `exit`, `echo`, `showvar`, `itest` |
| Other | `fbxserial`, `fdt`, `gpio`, `mii`, `ping`, `imxtract`, `ldmatest`, `bdinfo`, `coninfo`, `sleep`, `msleep`, `timer`, `version`, `reset`, `help` |

The table has no `bootm` entry: the legacy image boot code is linked in, but only `fbxboot` reaches it, after the signature check. There is no upload command either (`tftpboot` only receives, there is no `tftpput`): U-Boot alone cannot send data out of the board. `spi_nand` needs `spi_nand probe` first.

`go <addr>` calls the code at `addr` with `argc - 1` and `argv + 1` as arguments, without any cache maintenance, and prints the return value. It passes no device tree. U-Boot keeps its global data pointer in `k0`, so code that returns to the prompt must preserve it. A kernel started this way has to carry its own device tree; see [porting.md](porting.md#bootloader).

## Linux

- The initramfs is built into the kernel image. The kernel runs the default `/init`, a short script that mounts `devtmpfs` and starts BusyBox `init`. The `rd_start` and `rdinit` values of the device tree are left over from the SDK and are not used. **console, static**
- The device tree is read from the address passed by U-Boot (UHI convention, `a0 = -2`, `a1` = blob). The kernel has no built-in device tree. **static**
- The userspace ends on a login prompt, `oscar login:`. The system started from bank 0 is described in [firmware.md](firmware.md).

## Flash layout

Serial NAND, 128 MiB, partitions passed on the kernel command line:

| Partition | Offset | Size | Linux access, normal boot | Content of a factory-fresh unit |
| --- | --- | --- | --- | --- |
| `ssb` | 0x0000000 | 4 MiB | read-only | Bootloaders: MBR, GPT, two copies of the firmware image package |
| `uboot-env` | 0x0400000 | 1 MiB | read-only | Blank, never read |
| `image0` | 0x0500000 | 47 MiB | read-only | Signed bank 0 image |
| `image1` | 0x3400000 | 47 MiB | read-write | Blank, written by the update pushed by the OLT |
| `userdata` | 0x6300000 | 20 MiB | read-write | Blank, unused by the bank 0 system |
| `fbxserial` | 0x7700000 | 1 MiB | read-only | Signed serial data |

The bad block table sits in the last blocks of the device. The vendor firmware uses the on-die ECC of the flash. Nothing on the flash is encrypted.
