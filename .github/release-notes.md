Images built entirely from the sources of this repository: boot loader, kernel, OpenWrt. No vendor binary is included.

## Which file

Each `flash-*.bin.gz` is a whole flash (128 MiB, data area, for a W25N01GV with its ECC enabled), to decompress before programming.

| File | What the unit runs |
| --- | --- |
| `flash-bl2.bin.gz` | BL2 alone: DDR bring-up, serial loader |
| `flash-bl2-uboot.bin.gz` | BL2 and U-Boot, to its prompt |
| `flash-bl2-uboot-linux.bin.gz` | BL2, U-Boot and a bare Linux: shell, OAM daemon, service of the PON line, settings kept in the flash |
| `flash-bl2-uboot-openwrt.bin.gz` | BL2, U-Boot and OpenWrt, installed: router, web interface, PON line, recovery system |
| `ssb-bl2-uboot.bin` | The bootloader area alone, 4 MiB |
| `openwrt-*-sysupgrade.bin` | OpenWrt, to update with |
| `openwrt-*-initramfs-fit.itb` | The OpenWrt recovery system alone |
| `openwrt-*-kernel-fit.itb`, `openwrt-*-factory.ubi` | The content of the `kernel` and `ubi` partitions, to make a flash image with |
| `bl2.bin`, `bl2-sram.bin`, `u-boot.bin`, `linux.fit` | The other parts |
| `saturn-sfu-@VERSION@.cdx.json` | Software bill of materials, CycloneDX |
| `saturn-sfu-@VERSION@-sources*.tar` | The sources of the images |

The steps, from the chip to the line, are in [docs/building.md](https://github.com/abeljouve/saturn-sfu/blob/@VERSION@/docs/building.md). Both systems need one value to register on a PON line: the MAC address the line knows ([On a Free line](https://github.com/abeljouve/saturn-sfu/blob/@VERSION@/docs/free-line.md)). Until it is given, nothing is transmitted.

OpenWrt starts without a root password: set one before connecting the unit to a network.

## Verify

`SHA256SUMS` covers every file, and each has an attestation of the workflow run that built it:

```sh
sha256sum -c --ignore-missing SHA256SUMS
gh attestation verify flash-bl2-uboot-openwrt.bin.gz --repo abeljouve/saturn-sfu
```

[More](https://github.com/abeljouve/saturn-sfu/blob/@VERSION@/docs/building.md#verify-a-release).
