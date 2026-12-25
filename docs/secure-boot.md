# Chain of trust

What each boot stage of the vendor firmware verifies, with which key, and where the trust is anchored. The boot flow itself is in [boot.md](boot.md), the structures in [flash-format.md](flash-format.md).

> [!CAUTION]
> **Irreversible operations**
>
> - **One-time programmable memory.** BL2 programs OTP fuses when it accepts a root certificate whose non-volatile counter is higher than the value held in the OTP. Fuses cannot be cleared: once a counter is raised, every image signed with a lower counter, the factory one included, is rejected for good. Never boot a certificate chain whose counters are not zero.
> - **Flash.** Keep a verified dump (two reads with identical hashes) before any write. Make experiments on a cloned flash chip, not on the original; what a clone has to reproduce is in [serial-nand.md](serial-nand.md). Never write the one-shot boot register (see [below](#one-shot-boot-register-and-flash-rewrite-by-u-boot)): it makes U-Boot rewrite the bootloader partition.
> - **Fibre.** Do not connect a unit running the vendor firmware to a live fibre before its flash is backed up: the OLT pushes firmware updates (see [pon.md](pon.md#firmware-updates-pushed-by-the-olt)). A unit running modified firmware must not transmit on a shared PON (see [pon.md](pon.md#laser-and-safety-on-a-shared-pon)).

Unless stated otherwise, everything on this page is **found by static analysis, not exercised on hardware**. Signatures marked "recomputed" were checked by recomputing them over the factory data with the embedded public keys.

## Overview

| Step | What is verified | Key | Anchor | Evidence |
| --- | --- | --- | --- | --- |
| Boot ROM (BL1) → BL2 | `tb-fw-cert` and the digest of BL2 | Root key, RSA 2048 | SHA-256 digest of the root key in the OTP, the field that BL2 uses | Static, on the ROM read back from the board; OTP content measured |
| BL2 → U-Boot | `trusted-key-cert`, `nt-fw-key-cert`, `nt-fw-cert`, digest of U-Boot | Root key, then the keys carried by the certificates, RSA 2048 | SHA-256 digest of the root key in the OTP | Static; OTP content measured |
| U-Boot → kernel | Whole image bank: tag, device tree, kernel, initramfs | RSA 4096 key built into U-Boot | U-Boot itself | Static, recomputed |
| U-Boot → serial data | Serial data structure | Second RSA 4096 key built into U-Boot | U-Boot itself | Static, recomputed; failure not fatal |
| Linux → bank 1 update | Image received from the OLT | Same key as the image tag, as a PEM file in the initramfs | Signed initramfs | Static, recomputed |

## BL2 and the OTP

### Certificate chain

BL2 is a Cortina Access port of Trusted Firmware-A with the TBBR chain of trust and the Arm object identifiers (`1.3.6.1.4.1.4128.2100.*`). It authenticates U-Boot through four descriptors, from the root down:

| Order | Image | Parent | Methods |
| --- | --- | --- | --- |
| 1 | `trusted-key-cert` | none: root | signature with the key carried by the certificate, digest of that key compared with the OTP; trusted non-volatile counter |
| 2 | `nt-fw-key-cert` | 1 | signature with the non-trusted world key of the parent; non-trusted counter |
| 3 | `nt-fw-cert` | 2 | signature with the key of the parent; non-trusted counter |
| 4 | U-Boot | 3 | SHA-256 digest compared with the one in `nt-fw-cert` |

`tb-fw-cert` (BL2 itself) is signed by the same root key but is not read by BL2: the boot ROM uses it. BL1 is a build of the same Trusted Firmware-A port. It loads `tb-fw-cert`, checks its signature with the key that the certificate carries, compares the digest of that key with the OTP, checks the non-volatile counter, then loads BL2 and compares its SHA-256 digest with the one in the certificate. **static**, on the ROM read back from the board ([boot.md](boot.md#bl1)). The SoC firmware descriptors are present and unused: the package has no BL31.

The package as a whole has no digest: BL2 only checks the package name (`0xaa640001`) and a non-zero serial number. The MBR and the GPT are not signed.

### Root of trust

- BL2 reads a 256-bit field of the OTP (bytes `0x30` to `0x4f`). If every bit is zero, it prints `NOTICE:  ROTPK undeployed` and accepts any self-consistent chain. Otherwise it compares the field with the SHA-256 digest of the `SubjectPublicKeyInfo` of the root certificate.
- No RSA key is built into BL2: the OTP digest is the only anchor.
- The check runs at every boot. On the reference unit the field is programmed and equals the SHA-256 digest of the root key of the factory certificates (**bench**, recomputed; see [below](#otp-layout-used-by-bl2)), and `ROTPK undeployed` never appears on its console. A package re-signed with other keys is rejected: shown in emulation, not tested on the board.
- BL1 applies the same rule to `tb-fw-cert`, with one more case: an authentication override flag of the OTP makes it treat the digest as not deployed (**static**). The flag is clear on the reference unit (**bench**).
- On a rejection BL2 prints `Multiboot: Auth failure detected`, tries the boot tuples of the OTP, then stops without resetting (see [boot.md](boot.md#medium-selection-and-fallback)).

### OTP layout used by BL2

The OTP controller is at physical `0x1a000000`. The fuse array reads directly at its base; a command register at `+0x800` and a status register at `+0x804` program it. BL1 and BL2 each copy the array to SRAM at start and read their fields from the copy. The eFuse block that the vendor device tree declares in GLOBAL is not touched by BL2.

- The controller is byte-addressed: a 32-bit read returns the addressed byte repeated on its four byte lanes. The array has to be read one byte at a time (`md.b` at the U-Boot prompt, not `md.l`). **bench**
- The array is `0x3e0` bytes long (**static**). The SRAM copy read through the BL2 monitor and the controller read byte by byte from U-Boot hold the same `0x3e0` bytes (**bench**).
- Treat any write into the array window as a fuse write: in the boot ROM, programming a bit is a plain byte store into that window. **static**

The table also lists the fields that only BL1 reads (**static**).

| Bytes | Content |
| --- | --- |
| `0x30`-`0x4f` | SHA-256 digest of the root public key; all zero means not deployed |
| `0x80`-`0x87` | JTAG password, loaded by BL1 into GLOBAL |
| `0x88`, bits 0-4 | Flags read by BL1: `programmed`, JTAG password inhibit, secure watchdog enable, counter writes by BL1 allowed, authentication override |
| `0x89`, bit 2 | Reduced boot pattern flag |
| `0x89`-`0x92` | Serial NAND settings |
| `0x8a`, bit 1 | Manufacturing flag: opens the BL1 monitor on a programmed unit |
| `0x8c`-`0x8f` | Eight 4-bit boot tuples (`OTP Boot Index`): bit 0 active or standby partition, bits 1-3 medium, `7` skip, `0` empty |
| `0x94`-`0x9f` | Boot ROM patch table: eight 12-bit entries, each a checkpoint number and an offset into the SRAM copy, where BL1 calls patch code at that checkpoint |
| `0x3a0`-`0x3cf` | Non-trusted non-volatile counter: number of bits set, 384 at most |
| `0x3d0`-`0x3df` | Trusted non-volatile counter: number of bits set, 128 at most |

On the reference unit only the root digest is programmed. Every other byte of the array reads zero: `programmed` flag clear, both counters at zero, no boot tuple, no JTAG password, empty patch table, authentication override clear, counter writes by BL1 not allowed. **bench**, assuming that no field is masked on read. With `programmed` clear, BL1 loads an all-zero JTAG password whatever the OTP holds (**static**); the JTAG port is not located on the board.

### Non-volatile counters

- A certificate whose counter is lower than the OTP value is rejected with `Invalid NV-counter`.
- A root certificate whose signature checks and whose counter is higher than the OTP value makes BL2 program the corresponding OTP bits. In BL2 this concerns `trusted-key-cert` only. This is the only OTP write path in BL2.
- BL1 makes the same comparison on `tb-fw-cert`, but programs the counter only when an OTP flag allows it (`0x88`, bit 3). This is the only fuse-programming path in BL1 (**static**). The flag is clear on the reference unit (**bench**): BL1 programs nothing there, as long as its SRAM copy of the OTP is intact.
- The six factory certificates carry a counter of zero and are accepted, and both OTP counters read zero on the reference unit (**bench**).
- Consequence: on a unit whose root digest is blank, or whenever the authentication is bypassed, a certificate with a non-zero counter burns fuses. `tools/sfu-flash fip-resign` always writes zero counters and refuses an input certificate whose counter is not zero.

### Size constraint on U-Boot

U-Boot is loaded and entered at `0x84000000`; BL2 accepts load addresses in `[0x80000000, 0x90000000)`. The `fip0` partition of the GPT is `0x67e00` bytes long and the factory package `0x67b4f`: a replacement package has about `0x2b0` bytes of margin, unless the unsigned GPT is changed. BL2 does not bound its reads to the partition size (see below).

## BL2 partition table parser

> [!CAUTION]
> A partition table written to the flash is read by the boot ROM before BL2 ever runs, and the boot ROM has the same defect with another memory layout: extra entries overwrite its own variables first, and can be sent to any address (see [below](#the-boot-rom-and-the-result-on-the-board)). There is no recovery on the board if neither stage finds `fip0` any more: the only way back is reprogramming the flash off board from a verified dump. Experiment on a cloned flash chip only.

Found by static analysis of the vendor BL2 and shown in emulation of the unmodified binary, with two independently written harnesses. Exercised on the board with a cloned flash chip, to the extent stated [below](#the-boot-rom-and-the-result-on-the-board).

### The defect

- The MBR and the GUID partition table are not signed. BL2 checks only the 8-byte `EFI PART` signature of the header: no CRC of the header or of the entry array is computed.
- The number of entry sectors to read is taken from a 32-bit field of the header, without any bound. The walk stops at the first entry whose first and last LBA are both zero.
- Each entry whose type GUID is the one of the firmware package partitions is appended to a fixed table in the data area of BL2. The table has room for three entries (the table partition, `fip0`, `fip1`); the entry counter is never compared with that capacity. The entry name is copied before the type is checked.
- Extra entries therefore overwrite the variables that follow the table, with bytes that are partly chosen: offset and length (multiples of 512), eight bytes of attributes, and the name (non-zero bytes, as BL2 keeps the low byte of each UTF-16 unit). The counter itself lies in a part of an entry that is never written, so the overflow goes on as long as the table does.
- Among the overwritten variables is the handle of the I/O device that serves the firmware image package. BL2 dereferences it at the first image load.

### What it allows, in emulation

- A table of eight entries makes the first image load of BL2 call the serial monitor of BL2 (below). No byte taken from the flash is executed: BL2 jumps into its own code, so cache coherency plays no part. The data area that the overflow reaches is zeroed by BL2 itself at start, so the result does not depend on the initial memory content of the emulator.
- Every OTP read made during authentication goes to a copy of the fuse array that BL2 makes in SRAM at start; the controller is not read again. From the monitor, before any certificate is read, the root digest can be made to look blank in that copy. In emulation, BL2 then prints `ROTPK undeployed`, accepts a package re-signed with other keys (all counters zero) and jumps to a modified U-Boot, without any OTP write. Without the crafted table, the same re-signed package is rejected, which confirms the OTP anchoring once more.
- A shorter variant disables the authentication function itself: no re-signing is needed, and the counter-programming path becomes unreachable whatever the counters of the certificates. It is the variant run on the board (below). Blanking the root digest leaves that path reachable, so it is only safe with zero counters.
- Overflowing much further sets the "heap initialised" flag of the cryptographic library, after which every authentication fails: the overflow alone cannot reach the OTP copy.
- The BL2 of every other CA8271 device examined, from several vendors and builds several years apart, contains the same function, instruction for instruction.

### The boot ROM and the result on the board

Every **bench** result here was obtained with a cloned flash chip; the original chip was not written.

- BL1 runs the same parser, with the same missing bound and no CRC check. Its data layout differs: the entry counter directly follows the three-entry table, so the offset field of the first extra entry lands on the counter. **static**, on the ROM read back from the board.
- An extra entry whose offset is zero clears the counter. BL1 does not find `fip0`: it prints `failed to find Active partition` and stops on `Failed to load BL2 firmware.` **bench**
- An extra entry with a non-zero offset sets the counter to that offset plus one. BL1 still finds `fip0` and boots BL2, and it stores each further entry at `table + counter × 0x58`, modulo 2^32, away from its own variables. **bench**: the counter read back from the data area of BL1 holds the computed value.
- That destination is chosen by the table. It can be any address that is a multiple of 8, the peripheral registers and the OTP window included (**static**). Both stages read the OTP from their SRAM copy, which such a table can reach as well (not exercised). Compute where every entry lands, in BL1 and in BL2, before writing a table.
- With a table whose further entries fall in the SRAM area where BL1 loads BL2 afterwards, BL1 boots BL2 and BL2 enters its serial monitor at the first image load: its serial NAND lines, then `Total 8 command provided` and the prompt. **bench**
- From the prompt, the boot is resumed with three word writes into the SRAM (two make the authentication function of BL2 return success at once, one restores the device handle), a call to each of the two cache functions and a call to the main function of BL2. BL2 loads U-Boot and the unit starts as usual, up to the login prompt. **bench**
- The same sequence starts a U-Boot that BL2 rejects otherwise: a copy of the factory U-Boot with one byte changed, stored in place of the original under the unchanged certificates, runs on the board and gives its command prompt (**bench**). Without the two writes BL2 refuses it with `Multiboot: Auth failure detected` (shown in emulation).
- The table can carry that whole sequence, so that nothing has to be typed. BL1 stores the entries that follow the first extra one through an address of the uncached segment, in a part of the secure SRAM that neither stage uses or clears: there they form a device structure, a function table and a few instructions, spread over the names and attributes of the entries. In BL2 the name of one entry replaces the device handle with the address of that structure, so the first image load calls the instructions. They run uncached, make the three writes, call the two cache functions and jump to the main function of BL2. A name that contains zero bytes is written by several entries on the same slot: an entry of another type stores its name without advancing the counter. **bench**: with such a table and a U-Boot whose boot command starts a kernel from the flash, the board goes from power-on to the shell of that kernel with the console only listened to; BL2 prints its banner twice. Seen on six consecutive cold starts, with as little as 2 s without power, and after a warm reset. Not tested with the serial adapter unplugged.
- The same table walk in BL1, with an entry that sets the authentication override flag in the SRAM copy of the OTP, makes BL1 print `ROTPK undeployed` and accept a certificate and a BL2 signed with any key; the digest of BL2 is still checked. The second stage of [`bl2/`](../bl2/README.md) starts this way: seven cold starts out of seven up to U-Boot, with no vendor stage left in the boot chain after the ROM (**bench**). The certificates carry counters of zero.
- Nothing is written to the OTP on this path: the array read afterwards holds the root digest and nothing else (**bench**). In both stages the only fuse-programming path needs an accepted root certificate with a higher counter, and in BL1 an OTP flag that is clear on the reference unit.
- A crafted table fits in the first erase block of the flash; the packages and the image banks stay untouched.

### Image sizes

The sizes in the table of the firmware image package are not bounded by the partition or by the flash. In BL2 every image, certificates included, is loaded into DDR from `0x84000000`, so a large size is harmless up to the end of the DDR; a size that wraps around 32 bits sweeps the DDR and then the peripheral register space. This is dangerous and gives nothing: never try it. In BL1, which loads BL2 into the SRAM at `0x98055000`, the check of the load window adds base and size on 32 bits, with no overflow guard: any size of `0x67fab001` or more passes it (**static**, `0x9fc0ff1c` to `0x9fc0ff44`). BL1 then copies the flash into the SRAM before any authentication, past the load window and over its own stack. On the serial NAND the saved frame of the page read function is overwritten during the copy; a package whose data place a frame there returns into the end of the BL1 main function, which cleans the caches and jumps to an address taken from the package, so a stage that carries no signature and no vendor code runs (shown in emulation of the whole ROM, not tested on the board).

### Audited without finding

The ASN.1 and X.509 parsers, the bad block table (bounded to 16 entries), the package table, and the order of reads (each certificate and U-Boot are read once, then checked in memory: no window between check and use). A structure-aware fuzzing campaign of about 22 000 runs of the vendor BL2, mutating the certificates, the package table and the partition table, found no other defect, and no package whose signed content had been modified was accepted.

## BL2 serial monitor

BL2 contains a debug monitor on UART0 (115200 8N1). The command loop was run in emulation on the vendor binary. On the board it was reached through the partition table defect ([above](#the-boot-rom-and-the-result-on-the-board)), where `r`, `w` and `j` behave as described (**bench**); the two callers below and the other commands have not been exercised on hardware.

### Entry

The monitor has two callers in BL2:

1. **Missing MBR signature.** While selecting the boot medium, BL2 checks that the 512-byte sector 0 ends with `55 AA`, prints `WARNING: Can't find MBR protection information` and calls the monitor otherwise. **On the serial NAND this check never fails**: the NAND device driver of BL2 answers a 512-byte read at offset 0 itself, without reading the flash, and writes the signature into the buffer. Neither an altered sector 0 nor a flash held silent during BL2 reaches the monitor; a silent flash makes BL2 report that it cannot find the partition table, then fail to load. Static, and shown in emulation; the other vendors' BL2 have the same special case. On the other boot media, whose drivers read sector 0, the check is presumably effective; not examined.
2. **Built-in self-test failure** reported by GLOBAL. Not under external control.

Both run **before the DDR is initialised and before any authentication**. Only the on-chip SRAM is usable at that point. The partition table defect above is a third way in, at the first image load, after the DDR is initialised and still before any authentication.

### Commands

The monitor prints `Total 8 command provided`, then a `>` prompt. Lines are echoed, at most 64 bytes, at most 8 tokens; `;` separates commands. Numbers are hexadecimal, `0x` optional.

| Command | Effect |
| --- | --- |
| `h` | Help |
| `r addr` | Read a 32-bit word |
| `w addr value` | Write a 32-bit word |
| `j addr` | Call the code at `addr`; the monitor prompt comes back when it returns |
| `c` | Leave the monitor and resume the boot |
| `i`, `d` | No operation; memory barrier |
| `l` | Endless loop: never use it |

There is no file transfer and no flash write command. BL2 has its own functions that write back the data cache and invalidate the instruction cache; `j` can call them.

### Parser pitfalls

**static**

- `w` and `j` do not check their argument count: a missing argument is parsed from a null pointer, which presumably raises an exception.
- After `;`, a command reuses the arguments of the previous one. One command per line is the only safe use.
- Numbers have no length limit: a ninth digit shifts the address, fewer than eight digits can give an unaligned or user-segment address. Use exactly eight digits.
- A line of 63 characters runs at once, without Enter.
- In the uncached view, the SRAM (`0xb8…`) and the OTP controller (`0xba…`) differ by one digit. BL2 programs fuses with a plain byte store into the OTP data window once the command register is set: never write anywhere in `0xba…`.

### Consequences

- With `w` and `j`, code runs in SRAM with the privileges of BL2, before the root of trust is consulted. Whoever reaches the prompt controls what BL2 does next, including what it authenticates and whether it programs the OTP. The first precaution in any such experiment is to make sure the counter-programming path cannot run.
- `c` returns to the caller. When the monitor was reached through the partition table defect, resuming needs the real device handle back first; the medium selection must not be run again, since it is the function that writes the one-shot register (below).
- BL1 contains the same monitor, with the same commands (**static**). Its only caller runs before the flash is read. With the `programmed` flag of the OTP clear, the straps select it: bits 5:4 of `GLOBAL_STRAP` both set, or bits 30 and 31 both set. With the flag set, only the manufacturing flag of the OTP opens it.
- Nothing else leads to the BL1 monitor: no character received on the UART, no missing MBR signature, no load failure, no exception (**static**). A flash made unreadable from power-on makes BL1 stop on an exception (**bench**).
- The reference unit has `programmed` clear and straps that read `0x8888`: the monitor is not selected, and BL1 does not enter it (**bench**). Whether forcing those straps opens it is not tested: their pins are not located on the board, and the ROM code moves its console to UART1 in that case (**static**).
- The external watchdog is not handled by BL2, which leaves GPIO3 configured as an input: the watchdog input floats (**static**). A boot without any reset across the BL1, BL2 and U-Boot stages suggests that the watchdog is inactive until Linux drives it. The BL2 monitor prompt was held for about ten minutes, and the U-Boot prompt for five, without a reset (**bench**); longer stays are not tested.

## One-shot boot register and flash rewrite by U-Boot

> [!WARNING]
> Never write the GLOBAL register at physical `0x1c1000fc`, from the BL2 monitor, from the U-Boot prompt or through `/dev/mem`. A mark in it makes U-Boot erase and rewrite the bootloader partition at the next start. Any console line starting with `OSB:` means that this path is running.

**static**; the entry into the U-Boot path and the clearing of the register are shown in emulation of the full vendor U-Boot.

- BL2 reads the register while selecting the boot medium. When its low 24 bits hold a first mark, BL2 boots once from the medium and partition encoded in the top byte, and replaces the mark with a second one. Otherwise it does not write the register.
- At every start, before reading GPIO6, U-Boot compares the low 24 bits with the second mark. On a match it probes the serial NAND, reads the partition table, changes the attributes of the two package entries, erases and programs blocks of `ssb` to move the package (`OSB:Move overlayed fip`), then clears the register.
- This is presumably the commit step of a bootloader update: boot the new package once from the standby partition, then make it the active one. The register presumably keeps its value across a warm reset.
- No program of the bank 0 system writes the mark. The path is only reached if something writes the register.

## U-Boot and the image tag

### Coverage

The signature at offset `0x8c` of the tag is RSA 4096, PKCS #1 v1.5, SHA-256. The digest covers, in this order:

1. four zero bytes in place of the CRC;
2. the tag from offset `0x04` to `0x8c` (total size, section offsets and sizes, name, build user, build date);
3. 512 bytes of `0xFF` in place of the signature;
4. the whole body, from `0x28c` to the total size.

Nothing in the bank escapes the digest except the CRC and the signature fields. The device tree, the kernel and the initramfs cannot be changed without the private key. **Recomputed** on the factory bank 0.

### Checks and their order

Parse (magic `0x8d7c90bc`, version `0xffff0001`, total size between `0x28c` and the bank size `0x2f00000`, every section inside the image), then read the body, then CRC, then signature, then boot. The signature is required in every mode: normal boot, factory mode and `fbxboot memory`.

### Public key

The modulus is stored in the read-only data of U-Boot as a 512-byte little-endian number, followed by `R² mod N` for Montgomery multiplication; the exponent is 65537. The key is not in the OTP. `tools/sfu-flash uboot-keys` finds both keys of U-Boot by their structure and prints them as PEM.

The Linux update script verifies bank 1 images with the same key, shipped as a PEM file in the initramfs. The six certificates of the firmware image package use different keys (RSA 2048).

### Defects

- If the root filesystem size field of the tag is not zero, the bank loader returns without reading the body, checking the CRC or the signature, and without booting. `fbxboot auto` ignores the result and moves to the next bank, so such a bank is skipped like an invalid one; `fbxboot memory` returns to the prompt. No unsigned code runs on this path.
- Section bounds are computed as `offset + size` on 32 bits without an overflow check. The digest still covers the image up to the total size, so this does not let unsigned data in.

### Unsigned variant

The binary holds messages for an unsigned tag variant protected by a CRC only. No code in this U-Boot accepts it. The same tag format, version 1 without the 512-byte signature (`0x8c` bytes), is used by the operator's published U-Boot code for another product.

## Serial data

The `fbxserial` partition carries its own RSA 4096 signature, PKCS #1 v1.5, SHA-256, verified with a second key built into U-Boot. Layout and coverage are in [flash-format.md](flash-format.md#serial-data-fbxserial). **Recomputed.**

- In U-Boot a failure is not fatal: `Failed to read fbxserial` is printed and the boot continues without the MAC address and the derived variables.
- In Linux, the init script checks it again with the same key; on failure it reboots after ten seconds, except in factory mode.

## Factory mode

GPIO6 of bank 0 read low at boot selects a factory test mode, announced by U-Boot as `Freebox Testbed mode is ON`. Its physical location on the board is not determined. Nothing below has been tested on hardware.

| Side | Effect |
| --- | --- |
| U-Boot | Standard autoboot with a 3-second countdown, interrupted by any key, without password, to the `Oscar# ` prompt; without a key, bank 0 booted with every partition writable from Linux; if bank 0 fails, the prompt instead of a reset; image signature still required. Shown in emulation of the full vendor U-Boot with its flash, see [boot.md](boot.md#main-loop) |
| Linux | User port SFP+ cage powered and its laser enabled; factory network configuration; DHCP client on `eth0` with vendor class `Saturn`; a command service on TCP 4242 run as root without authentication, limited to the scripts of a test directory, one of which runs an arbitrary command; an extra SSH key for root; an invalid serial data partition no longer causes a reboot |

The factory mode does not lower any signature check. It gives control over the signed system, from which the flash, the kernel modules (not signed) and the physical memory (`/dev/mem`, unrestricted) are reachable. It does not switch the PON off. See [firmware.md](firmware.md#factory-mode).

U-Boot reads GPIO6 without configuring the pin multiplexer, while Linux selects the GPIO function before reading it. Whether the input register follows the pin at the U-Boot stage depends on the reset value of the multiplexer and is not determined. If it does not, Linux enters factory mode and U-Boot does not: no countdown, and read-only partitions.

GPIO7 read low forces bank 0 and keeps U-Boot from ever booting bank 1.

## Linux

- Module signing is disabled; only `vermagic` is checked.
- `/dev/mem` gives access to the whole physical address space.
- The read-only attribute of `ssb`, `uboot-env`, `image0` and `fbxserial` comes from the kernel command line only.
- There is no `kexec`.

## Other devices of the family

From public flash dumps and boot logs of other CA8271 ONUs:

- The boot ROM (BL1) is the same on devices of several vendors; a later revision of the chip has a newer one ([boot.md](boot.md#bl1)).
- The flash structure is the same: MBR, GPT, two identical firmware image packages, six certificates consistent with BL2 and U-Boot. Every BL2 seen contains the `ROTPK undeployed` path.
- The authentication code and the OTP handling of BL2 are identical between this unit and another vendor's BL2. Two devices of that vendor share a byte-identical BL2 but have different root keys: the anchoring is fixed per device by its OTP, not by the code.
- On a related Cortina Access SoC (CA8289-based), units with a blank root digest are known to accept a fully re-signed chain.
- On other vendors' CA8271 sticks, U-Boot does not check a signature over the kernel and the root filesystem. The signed image tag is specific to this operator.

## Open questions

- Whether any field of the OTP is masked on read.
- Whether the BL1 monitor opens when its straps are forced, and where those straps and UART1 come out on the board.
- Where the JTAG port is, and whether it opens with the all-zero password that BL1 loads on the reference unit.
- Whether the external watchdog bites during a longer stay in the BL2 monitor or at the U-Boot prompt.
- Physical location and pull resistor of GPIO6 and GPIO7, and the reset state of the multiplexer of GPIO6.
