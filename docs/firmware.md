# Vendor system in bank 0

The system that a factory-fresh F-MDONU05A boots: the signed image in bank 0 (`image0`). Bank 1 is blank on such a unit and receives the service image pushed by the OLT ([pon.md](pon.md#firmware-updates-pushed-by-the-olt)).

Everything here is **found by static analysis of the initramfs, the kernel configuration and the boot console**; nothing was run on the board beyond the normal boot.

## Role of the bank 0 image

The image is named `oscar-bank0-...` and its scripts know they run from bank 0. Outside factory mode it:

- keeps the user port SFP+ cage unpowered, with its laser disabled;
- declares no Ethernet port in the network configuration (the console prints `No Ethernet port exist`);
- configures no IPv4 address on any interface;
- registers on the PON and answers the OAM, which lets the OLT push the service image into bank 1.

It is a bootstrap and recovery image. The user port is only brought up by the bank 1 image, or in factory mode.

## Base system

| Item | Value |
| --- | --- |
| Kernel | Linux 4.4.198, vendor tree `saturn-sfu-r1.0.2.9` (Cortina Saturn SDK R1.0.2.9, Yocto) |
| Root filesystem | Initramfs built into the kernel, kept in RAM; nothing persists across reboots |
| C library | glibc 2.23 |
| Init | BusyBox 1.24.1 `init` with an `inittab` |
| Host name | `oscar` |

## Init sequence

1. `/init` mounts `devtmpfs` and starts BusyBox `init`.
2. System init, in order: mount `/proc` and the `fstab` entries, set the host name, apply `sysctl` settings (SysRq disabled, reboot ten seconds after a panic), run the main init script, bring up `lo`.
3. The main init script:
   1. records the bank and the image name passed by U-Boot;
   2. instantiates the I2C multiplexer and initialises the LED controller;
   3. exports the board GPIOs (roles in [`regs/boards/f-mdonu05a.json`](../regs/boards/f-mdonu05a.json));
   4. enters factory mode if GPIO6 reads low and the bank is 0;
   5. powers the PON module; leaves the user port module off in bank 0 outside factory mode;
   6. reads the PON module EEPROM;
   7. verifies the serial data partition and its signature; on failure, or without a MAC address, reboots after ten seconds, except in factory mode;
   8. builds the identity strings reported to the OLT (manufacturer information and model);
   9. generates the network configuration file from a template (normal or factory), with the MAC address and the PON MAC mode; in bank 1 it also sets the user port mode from the user port module EEPROM ([network.md](network.md#xfi-and-the-user-port));
   10. mounts a 50 MiB RAM filesystem for incoming firmware updates;
   11. in factory mode, adds the factory command service to `inittab`.
4. Then, in parallel: load the kernel modules (only if the configuration file exists), start the packet engine (bank 1 and another board type only, so never on this unit), bring up `eth0` (and start DHCP in factory mode).
5. Services, restarted when they exit:

| Service | Role | Exposure |
| --- | --- | --- |
| `getty` on `ttyS0` | Login prompt on the console | Serial |
| `sshd` (OpenSSH 7.1p2) | Port 22, all addresses | Needs an IP address |
| `ca-app -f` | PON software: OAM, registration, encryption keys, forwarding rules; diagnostic CLI on TCP 2233 | PON; CLI needs an IPv4 address |
| `udevd`, `syslogd`, `klogd` | | |
| SRv6 tunnel daemon | Reads a configuration file that nothing creates in bank 0 | None |

There is no firewall (no packet filtering support in the kernel), no bridge, no web server, no telnet server.

## Accounts and access

- One account has a shell: `root`, with a SHA-512 crypt password. The password is not known; obvious candidates do not match.
- Root may log in on the serial console.
- `sshd` accepts public keys only, for root. The image carries four developer keys in root's `authorized_keys`; no matching private key is in the image.
- The SSH host keys, private parts included, are part of the image: every unit running this image presents the same host keys.
- The diagnostic CLI of `ca-app` on TCP 2233 is IPv4 only and asks for no credentials: authentication is disabled when the CLI is initialised, and the session gets the highest privilege level. Among its commands are raw 32-bit reads and writes anywhere in the low 512 MiB of physical memory, through a kernel helper module. One command builds a shell command line from its argument without quoting.

Outside factory mode no IPv4 address exists, so neither SSH nor the CLI is reachable on bank 0. IPv6 link-local addresses may exist (the IPv6 module loads after the `sysctl` that should disable it); this has not been checked.

## Factory mode

Selected by GPIO6 low at boot, with bank 0 (see [secure-boot.md](secure-boot.md#factory-mode) for the bootloader side).

| Item | Normal, bank 0 | Factory mode |
| --- | --- | --- |
| User port SFP+ cage | Unpowered, laser disabled | Powered, laser enabled |
| Network configuration | No Ethernet port | GE port 3 and XGE port 5 enabled, default flooding domain |
| IP | None | DHCP client on `eth0`, vendor class `Saturn`; then a continuous ping to the server |
| Command service | None | TCP 4242, run as root by `init`, no authentication |
| Root SSH keys | Developer keys | Plus a factory key |
| Invalid serial data | Reboot after 10 s | Ignored; a fixed fallback MAC address in the operator's range is used |

The command service reads one line, requires a first `hello`, then runs a script from a test directory with the remaining words as arguments. The scripts answer `OK` or `ERR`; one of them runs any command, another downloads an archive over HTTP from the highest address in the ARP cache and unpacks it. The command name is not checked for path components. Lines must end with a bare line feed: a carriage return stays attached to the last word and the command is refused. Every command is logged to the RAM syslog. The service, the `inittab` reload that starts it and the path handling were run under user-mode emulation on a copy of the initramfs (**emulated**).

The DHCP client retries every five seconds, so the server may start after the unit. Its script adds the address, a default route, then pings the server address continuously. Which physical port `eth0` reaches in factory mode is not determined: the user port cage is the only Ethernet port powered by the scripts; the integrated PHY (port 3) is also enabled. The factory network configuration sets the user port to 10GBASE-R whatever the module ([network.md](network.md#speed-selection)).

### What factory mode leaves active

- **The PON is not switched off.** The PON module is powered unconditionally, and the factory configuration keeps the registration right after boot and the OAM. With a PON module and a fibre, the unit would register, and the update pushed by the OLT would still be written to `image1` ([pon.md](pon.md#firmware-updates-pushed-by-the-olt)). Keep the PON cage empty.
- **Every partition is writable** from Linux: one wrong flash command erases the bootloaders. The image also carries the tools that write and lock the OTP area of the serial NAND, which is irreversible.
- **Nothing persistent is written** by the factory mode itself: U-Boot only changes the bank and the partition permissions, and the init script writes only to RAM. The bad block table already in the flash is read, not rewritten.

## Persistence

- Nothing reads the `userdata` partition, and the kernel has no file system able to mount a flash partition (no UBIFS, JFFS2, SquashFS or ext; UBI is built in but never attached).
- The `uboot-env` partition is only referenced through `fw_setenv` and `fw_printenv`, which are absent from the image.
- The only external inputs at boot are the signed serial data, the SFP EEPROMs and the GPIOs.

## Tools present in the image

| Area | Tools |
| --- | --- |
| Memory | `devmem`, `/dev/mem` without restriction, `memtester` |
| Flash | `flash_erase`, `flashcp`, `nandwrite`, `nanddump`, `nandtest`, `mtd_debug`, `mtdinfo`, `flash_otp_*` (SPI NAND OTP) |
| Signatures | Verification and signing tools for the image tag and the serial data; public keys only, no private key |
| Modules | `insmod`, `modprobe`; modules are not signed |
| Debug | `strace`, `tcpdump`, `ethtool`, `mii-tool`, `i2cdetect`, `i2cget`, `i2cset`, `i2cdump`, `eeprog`, `microcom`, `debugfs`, `/proc/config.gz` |
| Vendor CLIs | `app-cli` (Cortina CLI), a Tcl interpreter with the SDK commands |
| Packet engine | `rboot`, a loader that copies a raw image into the packet engine memory through `/dev/mem`, without any check |
| Network | `wget`, `nc`, `tcpsvd`, `telnet` client, `openssl` |

There is no `kexec`, no debugger and no TFTP or HTTP server.

## Kernel

Configuration highlights: RLX5281 core in R3000 mode, vectored interrupts, non-coherent DMA, `HZ=100`, no module signing, no `MODVERSIONS`, `/dev/mem` enabled (there is no strict mode on MIPS in this version), no `kexec`, no stack protector, no seccomp, `DEBUG_FS`, `IKCONFIG_PROC`, a 4 KiB log buffer. The external watchdog driver toggles GPIO3 from an early init call and cannot be stopped.

### Modules

| Module | Declared licence | Role |
| --- | --- | --- |
| `ca-plat-kernel` | GPL | OS layer of the SDK: register access, timers, I2C slave, watchdog, events |
| `ca-ne` | GPL | Network engine, PON MAC, SerDes, PTP, MACsec, tunnels, FDB |
| `ca-sdk-cb` | GPL | ioctl bridge from the userspace SDK API to `ca-ne` |
| `cli-drv` | GPL | Kernel side of the diagnostic CLI: raw access to every register and table |
| `libscfg` | Proprietary | Reader of the network configuration file; taints the kernel |
| `libphy`, `of_mdio`, `ipv6` | GPL | Generic kernel modules |

The modules are not stripped and carry no debug information. No published source of this SDK, nor of the vendor kernel tree, is known.

The packet engine firmware images (Zephyr with a vendor application) carry no licence text.
