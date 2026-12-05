# Tools

A Cargo workspace. Build everything with `cargo build --release` from this directory.

## sfu-flash

Inspects and unpacks a full flash dump of a board running the vendor firmware,
verifies its signatures, and rebuilds a re-signed firmware image package. The
structures it reads are described in [docs/flash-format.md](../docs/flash-format.md).

```
sfu-flash info       [options] <dump>            describe the content of a flash dump
sfu-flash extract    [options] <dump> <out-dir>  describe and unpack a flash dump
sfu-flash dts        <blob>                      print a device tree blob as source
sfu-flash cpio       <archive> <out-dir>         unpack a cpio archive without privileges
sfu-flash uboot-keys <bl33.bin>                  find the RSA public keys embedded in U-Boot
sfu-flash fip-resign <dump-or-fip> --out <fip> [options]
sfu-flash patch-dump <dump> --fip <fip> --out <dump>
```

Options of `info` and `extract`:

| Option | Effect |
| --- | --- |
| `--mtdparts <spec>` | Partition layout in the kernel `mtdparts` syntax. Defaults to the layout of the F-MDONU05A vendor firmware. |
| `--identity` | Print the serial number and the MAC address of the unit. They are hidden otherwise, so that a report can be shared. |
| `--tag-key <file>` | Public key, PEM or DER `SubjectPublicKeyInfo`, that verifies the image tag signature. Without it the signature is reported but not checked. |
| `--serial-key <file>` | Public key that verifies the serial-data signature. |

The dump is expected to hold the data area only, as read through the on-die ECC
of the flash, without the out-of-band bytes.

`extract` refuses to write into a directory that is not empty. It produces:

| Path | Content |
| --- | --- |
| `report.txt` | The text printed by `info` |
| `partitions/<name>.bin` | Each partition that is not blank |
| `ssb/<package>/` | Payloads of the firmware image package: `bl2.bin`, `bl33.bin` (U-Boot) and the certificates, DER encoded |
| `<bank>/tag.bin` | Image tag |
| `<bank>/devicetree.dtb`, `devicetree.dts` | Device tree, as stored and as source |
| `<bank>/kernel.uImage`, `kernel.bin` | Kernel, with and without its uImage header |
| `<bank>/kernel-config.txt` | Kernel build configuration |
| `<bank>/initramfs.cpio` | Initramfs archive |
| `<bank>/rootfs/`, `rootfs.manifest` | Unpacked initramfs and its manifest |

A package identical to an earlier one is reported and not written again.

The initramfs is unpacked without privileges. Ownership, set-uid bits and device
nodes are not applied to the files: they are listed in the manifest, one
tab-separated line per archive member (type, mode, uid, gid, size, device
numbers, path, link target). Members whose name would lead outside of the output
directory are skipped and reported.

### Verification

`info` and `extract` always verify the certificate chain of trust of each
firmware image package and report it as consistent or not. Every certificate is
self-issued and signed with its own subject key; the trust flows through public
keys carried in extensions, following the Trusted Firmware-A TBBR model:

- the trusted key certificate carries the trusted-world and non-trusted-world
  public keys;
- the SoC and non-trusted key certificates are signed by those world keys and
  carry the public key of their content certificate;
- the content certificates carry the SHA-256 digest of the image they
  authenticate, BL2 and BL33, which is checked against the payloads.

This is an internal-consistency check. A platform can additionally bind the root
key in one-time-programmable memory; where it does, a package signed with a
different root is rejected by the boot ROM regardless of what this reports.

The image tag and the serial data are each signed with RSA-4096, PKCS#1 v1.5,
SHA-256, under a key embedded in U-Boot (a different key for each). `uboot-keys`
finds those keys by their shape — a 512-byte little-endian modulus followed by
its Montgomery R-squared constant — and prints each as a PEM public key, with
the file offset and the `n0inv` Montgomery constant in a comment. Feed the
output back through `--tag-key` and `--serial-key`:

```
sfu-flash uboot-keys ssb/fip0/bl33.bin > keys.txt
sfu-flash info --tag-key tag.pem --serial-key serial.pem <dump>
```

### Re-signing a firmware image package

`fip-resign` rebuilds a package under a fresh root of trust. The whole
certificate chain is regenerated: a split root, with the original trusted boot
firmware certificate next to a new trusted key certificate, would leave two
roots in one package, so the trusted boot branch is regenerated too and simply
carries the SHA-256 digest of the BL2 that is in the package. The BL2 and BL33
payloads are preserved unless replaced.

| Option | Effect |
| --- | --- |
| `--out <fip>` | Where to write the rebuilt package (required). |
| `--bl33 <file>` | Replace the U-Boot payload. Default: keep the original. |
| `--bl2 <file>` | Replace the BL2 payload. Requires `--all`. |
| `--all` | Also re-sign the trusted boot branch (needed to change BL2). |
| `--keys <dir>` | Read the signing keys from this directory, generating and saving any that are missing. Default: generate ephemeral keys that are not saved. |

The input may be a bare package or a full flash dump whose bootloader area holds
a `fip0` entry. Each certificate is produced in the shape of the TF-A
`cert_create` tool: the same fields, extension object identifiers, critical
flags and ordering, with the common name and validity copied from the
certificate being replaced. The anti-rollback counters are forced to zero and a
non-zero counter in the input is refused: an accepted counter above the device
value can burn one-time-programmable bits.

`patch-dump` writes the package to both the `fip0` and `fip1` entries of a copy
of a dump, refusing to proceed if the package does not fit the partition-table
entry.

```
sfu-flash fip-resign dump.bin --out fip.bin --keys keys/
sfu-flash patch-dump dump.bin --fip fip.bin --out dump-resigned.bin
```
