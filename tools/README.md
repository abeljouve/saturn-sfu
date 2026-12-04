# Tools

A Cargo workspace. Build everything with `cargo build --release` from this directory.

## sfu-flash

Inspects and unpacks a full flash dump of a board running the vendor firmware. The structures it reads are described in [docs/flash-format.md](../docs/flash-format.md).

```
sfu-flash info    [options] <dump>            describe the content of a flash dump
sfu-flash extract [options] <dump> <out-dir>  describe and unpack a flash dump
sfu-flash dts     <blob>                      print a device tree blob as source
sfu-flash cpio    <archive> <out-dir>         unpack a cpio archive without privileges
```

Options of `info` and `extract`:

| Option | Effect |
| --- | --- |
| `--mtdparts <spec>` | Partition layout in the kernel `mtdparts` syntax. Defaults to the layout of the F-MDONU05A vendor firmware. |
| `--identity` | Print the serial number and the MAC address of the unit. They are hidden otherwise, so that a report can be shared. |

The dump is expected to hold the data area only, as read through the on-die ECC of the flash, without the out-of-band bytes.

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

The initramfs is unpacked without privileges. Ownership, set-uid bits and device nodes are not applied to the files: they are listed in the manifest, one tab-separated line per archive member (type, mode, uid, gid, size, device numbers, path, link target). Members whose name would lead outside of the output directory are skipped and reported.

The image tag signature is reported but not verified.
