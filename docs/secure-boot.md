# Chain of trust

What each boot stage of the vendor firmware verifies, with which key, and where the trust is anchored. The boot flow itself is in [boot.md](boot.md), the structures in [flash-format.md](flash-format.md).

> [!CAUTION]
> **Irreversible operations**
>
> - **One-time programmable memory.** BL2 programs OTP fuses when it accepts a root certificate whose non-volatile counter is higher than the value held in the OTP. Fuses cannot be cleared: once a counter is raised, every image signed with a lower counter, the factory one included, is rejected for good. Never boot a certificate chain whose counters are not zero.
> - **Flash.** Keep a verified dump (two reads with identical hashes) before any write. Make experiments on a cloned flash chip, not on the original.
> - **Fibre.** Do not connect a unit running the vendor firmware to a live fibre before its flash is backed up: the OLT pushes firmware updates (see [pon.md](pon.md#firmware-updates-pushed-by-the-olt)). A unit running modified firmware must not transmit on a shared PON (see [pon.md](pon.md#laser-and-safety-on-a-shared-pon)).

Unless stated otherwise, everything on this page is **found by static analysis, not exercised on hardware**. Signatures marked "recomputed" were checked by recomputing them over the factory data with the embedded public keys.

## Overview

| Step | What is verified | Key | Anchor | Evidence |
| --- | --- | --- | --- | --- |
| Boot ROM (BL1) → BL2 | Presumably `tb-fw-cert` and the digest of BL2 | Root key, RSA 2048 | Presumably the same OTP digest as BL2 uses | Not determined: the ROM has not been read |
| BL2 → U-Boot | `trusted-key-cert`, `nt-fw-key-cert`, `nt-fw-cert`, digest of U-Boot | Root key, then the keys carried by the certificates, RSA 2048 | SHA-256 digest of the root key in the OTP | Static; OTP content inferred |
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

`tb-fw-cert` (BL2 itself) is signed by the same root key but is not read by BL2. The SoC firmware descriptors are present and unused: the package has no BL31.

The package as a whole has no digest: BL2 only checks the package name (`0xaa640001`) and a non-zero serial number. The MBR and the GPT are not signed.

### Root of trust

- BL2 reads a 256-bit field of the OTP (bytes `0x30` to `0x4f`). If every bit is zero, it prints `NOTICE:  ROTPK undeployed` and accepts any self-consistent chain. Otherwise it compares the field with the SHA-256 digest of the `SubjectPublicKeyInfo` of the root certificate.
- No RSA key is built into BL2: the OTP digest is the only anchor.
- The check runs at every boot. `ROTPK undeployed` never appears on the console of the reference unit, which prints the other notices of BL2. **Inferred, strong:** the OTP of this unit holds the digest of the operator's root key, and a package re-signed with other keys is rejected. Reading the OTP from a running system, or booting a re-signed package on a clone, would settle it.
- On a rejection BL2 prints `Multiboot: Auth failure detected`, tries the boot tuples of the OTP, then stops without resetting (see [boot.md](boot.md#medium-selection-and-fallback)).

### OTP layout used by BL2

The OTP controller is at physical `0x1a000000`. The fuse array reads directly at its base; a command register at `+0x800` and a status register at `+0x804` program it. BL2 copies the array to SRAM at start. The eFuse block that the vendor device tree declares in GLOBAL is not touched by BL2.

| Bytes | Content |
| --- | --- |
| `0x30`-`0x4f` | SHA-256 digest of the root public key; all zero means not deployed |
| `0x89`, bit 2 | Reduced boot pattern flag |
| `0x89`-`0x92` | Serial NAND settings |
| `0x8c`-`0x8f` | Eight 4-bit boot tuples (`OTP Boot Index`): bit 0 active or standby partition, bits 1-3 medium, `7` skip, `0` empty |
| `0x3a0`-`0x3cf` | Non-trusted non-volatile counter: number of bits set, 384 at most |
| `0x3d0`-`0x3df` | Trusted non-volatile counter: number of bits set, 128 at most |

### Non-volatile counters

- A certificate whose counter is lower than the OTP value is rejected with `Invalid NV-counter`.
- A root certificate whose signature checks and whose counter is higher than the OTP value makes BL2 program the corresponding OTP bits. In BL2 this concerns `trusted-key-cert` only. This is the only OTP write path in BL2.
- The six factory certificates carry a counter of zero and are accepted, so the OTP counters are presumably zero as well.
- Consequence: on a unit whose root digest is blank, or whenever the authentication is bypassed, a certificate with a non-zero counter burns fuses. `tools/sfu-flash fip-resign` always writes zero counters and refuses an input certificate whose counter is not zero.

### Size constraint on U-Boot

U-Boot is loaded and entered at `0x84000000`; BL2 accepts load addresses in `[0x80000000, 0x90000000)`. The `fip0` partition of the GPT is `0x67e00` bytes long and the factory package `0x67b4f`: a replacement package has about `0x2b0` bytes of margin, unless the unsigned GPT is changed. Whether BL2 bounds its read to the partition size is not determined.

## BL2 serial monitor

BL2 contains a debug monitor on UART0 (115200 8N1). The trigger condition and the command loop were run in emulation on the vendor binary; nothing here has been exercised on hardware.

### Entry

Two conditions start it:

1. **Missing MBR signature.** While selecting the boot medium, BL2 reads sector 0. If the read succeeds but the last two bytes of the sector are not `55 AA`, BL2 prints `WARNING: Can't find MBR protection information` and enters the monitor. All-`0xFF` and all-`0x00` sectors both qualify. A failed read only prints a warning.
2. **Built-in self-test failure** reported by GLOBAL. Not under external control.

Both happen **before the DDR is initialised and before any authentication**. Only the on-chip SRAM is usable at that point.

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

There is no file transfer, no flash write and no instruction cache invalidation.

### Consequences

- With `w` and `j`, code runs in SRAM with the privileges of BL2, before the root of trust is consulted. Whoever reaches the prompt controls what BL2 does next, including what it authenticates and whether it programs the OTP. The first precaution in any such experiment is to make sure the counter-programming path cannot run.
- On the missing-MBR path, BL2 skips the GPT walk. Resuming with `c` alone leaves BL2 without a partition table: it cannot find the firmware package and stops. The medium selection has to be run again, with a readable sector 0, before resuming.
- BL1 has no such monitor. A flash made unreadable from power-on makes BL1 stop on an exception (**bench**). Whether BL1 itself checks the MBR signature is not determined; erasing it in the flash may stop BL1 before BL2 is ever loaded.
- The external watchdog is not handled by BL2. A boot without any reset across the BL1, BL2 and U-Boot stages suggests that it is inactive until Linux drives it, but a long stay at the prompt has not been observed.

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

- If the root filesystem size field of the tag is not zero, the bank loader returns success without reading the body, checking the CRC or the signature, and without booting. What the caller does with this result is not determined; no unsigned code runs on this path.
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
| U-Boot | Standard autoboot with a countdown, interruptible to the `Oscar# ` prompt (emulated); bank 0 booted with every partition writable from Linux; image signature still required |
| Linux | User port SFP+ cage powered and its laser enabled; factory network configuration; DHCP client on `eth0` with vendor class `Saturn`; a command service on TCP 4242 run as root without authentication, limited to the scripts of a test directory, one of which runs an arbitrary command; an extra SSH key for root; an invalid serial data partition no longer causes a reboot |

The factory mode does not lower any signature check. It gives control over the signed system, from which the flash, the kernel modules (not signed) and the physical memory (`/dev/mem`, unrestricted) are reachable. See [firmware.md](firmware.md#factory-mode).

GPIO7 read low forces bank 0 and keeps U-Boot from ever booting bank 1.

## Linux

- Module signing is disabled; only `vermagic` is checked.
- `/dev/mem` gives access to the whole physical address space.
- The read-only attribute of `ssb`, `uboot-env`, `image0` and `fbxserial` comes from the kernel command line only.
- There is no `kexec`.

## Other devices of the family

From public flash dumps and boot logs of other CA8271 ONUs:

- The boot ROM (BL1) is the same on devices of several vendors.
- The flash structure is the same: MBR, GPT, two identical firmware image packages, six certificates consistent with BL2 and U-Boot. Every BL2 seen contains the `ROTPK undeployed` path.
- The authentication code and the OTP handling of BL2 are identical between this unit and another vendor's BL2. Two devices of that vendor share a byte-identical BL2 but have different root keys: the anchoring is fixed per device by its OTP, not by the code.
- On a related Cortina Access SoC (CA8289-based), units with a blank root digest are known to accept a fully re-signed chain.
- On other vendors' CA8271 sticks, U-Boot does not check a signature over the kernel and the root filesystem. The signed image tag is specific to this operator.

## Open questions

- Content of the OTP of the reference unit: root digest, counters, boot tuples.
- What BL1 verifies, and whether it checks the MBR signature.
- Whether BL2 bounds the package read to the GPT entry.
- Whether the external watchdog bites during a long stay in the BL2 monitor or at the U-Boot prompt.
- Physical location and pull resistor of GPIO6 and GPIO7.
