# OpenWrt for the Cortina Access Saturn SFU (CA8271x)

An OpenWrt target, `saturn`, for boards built on the Cortina Access CA8271x "Saturn SFU" system-on-chip, with one board: the Free F-MDONU05A. Everything is built from source by the OpenWrt build system, toolchain included; no vendor binary is used.

The kernel is the one of the [kernel series](../linux) of this repository: Linux 7.4, the release the series is written against, with the series applied unchanged and Rust enabled in the kernel, so that the network drivers written in Rust (the network engine with the 10G user port, the built-in PHY, the management port) are part of the image. OpenWrt itself only carries Linux 6.18: the target brings what a 7.4 build needs (see [Kernel](#kernel)).

## Layout

| Path | Content |
| --- | --- |
| `target/linux/saturn/` | The target: `Makefile`, `config-7.4`, `dts/`, `image/`, `base-files/` |
| `target/linux/generic/` | Linux 7.4 for OpenWrt: `kernel-7.4` (version and source), `pending-7.4/` and `hack-7.4/` (the generic OpenWrt patches the target uses) |
| `toolchain/gcc/patches-15.x/` | GCC: `-mlexra` and `-mlexra-tls` |
| `toolchain/musl/patches/` | musl: thread pointer read from the Lexra TLPTR register |
| `package/oamd/` | The OAM daemon of [`../oamd`](../oamd/README.md) as a package, with the service that keeps the unit on its PON line |
| `package/luci-app-pon/` | The pages of that service in the web interface: state of the line, history, settings |
| `package/latency/` | The history of the round-trip times to the gateway of the WAN and beyond |
| `patches/` | Changes to existing OpenWrt files: the `taroko` CPU type, Rust in the kernel and in user space for `taroko`, and two waits of the start of the WAN (see [Start](#start)) |
| `install.sh` | Copies the above into an OpenWrt tree, puts `../linux/files` and `../linux/patches` in `target/linux/saturn/`, as `files-7.4/` and `patches-7.4/`, and the sources of `../oamd` in `package/oamd/src/`, and applies `patches/` |
| `Dockerfile` | Build environment |
| `build-image.sh`, `recipe/` | Build of the images from nothing, with the revisions and the configuration it uses |

## Build

```sh
./build-image.sh <output directory>
```

The script needs Docker and nothing else. It builds the image from OpenWrt, its feeds and this repository only, in a container (`Dockerfile`) and a Docker volume: OpenWrt needs a case-sensitive file system. The options are at its head.

| File of `recipe/` | Content |
| --- | --- |
| `openwrt.rev` | Revision of OpenWrt, the one the patches of `patches/` are made against |
| `feeds.conf` | Feeds, with their revisions |
| `config.seed` | Selection of the target and of the packages |
| `container.sh` | The steps run in the container |

The output directory receives, from `bin/targets/saturn/generic/`:

| Image | Use |
| --- | --- |
| `openwrt-saturn-generic-freebox_f-mdonu05a-initramfs-fit.itb` | The system in RAM, started from the boot loader prompt; also the content of the `recovery` partition |
| `openwrt-saturn-generic-freebox_f-mdonu05a-squashfs-sysupgrade.bin` | `sysupgrade` image: the kernel for the `kernel` partition and the root file system for the `ubi` partition |
| `openwrt-saturn-generic-freebox_f-mdonu05a-squashfs-factory.ubi` | The content of the `ubi` partition, root file system and empty overlay, for an image of the whole flash ([`tools/flash-images.sh`](../tools/flash-images.sh)) |
| `openwrt-saturn-generic-freebox_f-mdonu05a-kernel-fit.itb` | The kernel of the `sysupgrade` image on its own, as the boot loader reads it from the `kernel` partition |

- `CONFIG_KERNEL_DEVMEM` and `CONFIG_BUSYBOX_CONFIG_DEVMEM`: the system confirms its start to the boot loader through `/dev/mem` (see [Starts counted by the boot loader](#starts-counted-by-the-boot-loader)).
- `CONFIG_PACKAGE_luci` and the `packages` and `luci` feeds: the web interface, as in the release images of OpenWrt (`luci-base` needs `cgi-io` from the `packages` feed).
- `CONFIG_PACKAGE_oamd`, `CONFIG_PACKAGE_luci-app-pon` and `CONFIG_PACKAGE_latency`: the packages of this repository. `latency` takes `fping`, `collectd`, `rrdtool1` and `luci-app-statistics` from the feeds.
- `CONFIG_PACKAGE_px5g-mbedtls`: the certificate of the web interface.
- `CONFIG_KERNEL_BUILD_USER` and `CONFIG_KERNEL_BUILD_DOMAIN`: the banner of the kernel does not name the machine of the build.
- `CONFIG_JSON_CYCLONEDX_SBOM`: the list of the packages of the images, for the bill of materials of a release.

- `CONFIG_KERNEL_PREEMPT_VOLUNTARY`: Linux 7.4 no longer offers "no forced preemption" on MIPS, so the OpenWrt default ends as full preemption; the kernel series runs with voluntary preemption.
- `CONFIG_DEVEL` and `CONFIG_BPF_TOOLCHAIN_HOST`: bindgen, which Rust in the kernel needs, takes its libclang from the LLVM of the build host (`clang`, `libclang-dev` and `llvm` in the `Dockerfile`). Without them OpenWrt builds LLVM from source for it.

### Serdes settings

The serdes of the user port and of the PON port need analog settings. They are in the device trees of the target, as the properties the driver reads first (see [the kernel series](../linux/README.md#serdes-analog-settings)):

| File | Content |
| --- | --- |
| `target/linux/saturn/dts/f-mdonu05a-serdes-uni.dtsi` | user port, 10GBASE-R and 1000BASE-X: the tables of the vendor network driver, a module under the GPL |
| `target/linux/saturn/dts/f-mdonu05a-serdes-pon.dtsi` | PON port, 10G down and 1G up: the values of the vendor configuration of the board |

They are the same on every unit.

## Toolchain

The core is a Realtek RLX528x "Taroko", a Lexra design: MIPS I with the MIPS II `ll`/`sc`, no FPU, no branch-likely and no conditional trap instruction, and a thread pointer kept by the kernel in the Lexra TLPTR register. OpenWrt builds its own GCC and musl; the target sets `CPU_TYPE := taroko`, which compiles everything, the GCC runtime libraries included, with:

| Option | Effect |
| --- | --- |
| `-march=mips2` | MIPS II: no MIPS32 instruction (`mul`, `clz`, `movn`/`movz`, `ext`/`ins`, `seb`/`seh`...) |
| `-msoft-float` | Set by OpenWrt for targets without an FPU; GCC is configured `--with-float=soft` |
| `-mno-branch-likely` | Set by OpenWrt for every MIPS target |
| `-mlexra` | New GCC option: no conditional trap (division checks and `__builtin_trap` use `break`), no branch-likely |
| `-mlexra-tls` | New GCC option: thread pointer read with `mflxc0 $3, $8` instead of `rdhwr $3, $29`; musl does the same in `__get_tp` |

The kernel reads none of these: its own Makefile builds it with `-march=mips2 -mno-branch-likely -mdivide-breaks`.

### Rust in the kernel

`KERNEL_RUST` is offered for `mipsel` with the `taroko` CPU type and is on there by default. OpenWrt then installs its prebuilt Rust toolchain (rustc, the Rust sources for `core`), builds bindgen, and passes them to the kernel build. The kernel generates its own target specification for the core (`cpu = mips2`, `+mips4_32`, soft float, see [the kernel series](../linux/README.md#rust)); the `-Ctarget-cpu` of the OpenWrt Rust packages plays no part in it.

Two kernel options differ from the generic OpenWrt configuration because of the Rust code:

- `CONFIG_JUMP_LABEL` is off: with jump labels the `kernel` crate needs the static branch assembly of the architecture, which MIPS does not provide;
- `CONFIG_FW_LOADER_USER_HELPER_FALLBACK` is off: the network engine driver asks for its serdes settings at probe, and with the fallback each missing file holds the boot for a minute.

### Instruction set check

Every binary of the image passes [`isacheck`](../toolchain/isacheck) (check the unstripped copies in `staging_dir/target-*/root-saturn`: the image copies have no section headers):

- the GCC and musl runtime libraries (`libgcc.a`, `libgcc_eh.a`, `libc.a`, `libstdc++.a`, `libatomic.a`), member by member: `user` profile;
- the executables and shared libraries of the root file system: `user` profile, apart from one data word in `ujail`, the MIPS16 and microMIPS breakpoint templates that `procd` keeps in `.text` and only copies into traced processes;
- the kernel modules: `kernel` profile, without `sync`;
- `vmlinux`, Rust code included: `kernel` profile, without `sync`; it keeps the forms described in [`../linux`](../linux/README.md#instruction-set), in code never reached on this core;
- the vDSO: `user` profile, with the cycle counter read that its unused clock mode contains.

The user space holds MIPS I instructions, `ll`/`sc`, `sync` and `mflxc0 $8`, with `movn` and `movz` in the Rust code, and no `rdhwr`, branch-likely, conditional trap, multiply-to-register, `clz` or FPU instruction.

### Rust in user space

A Rust package builds with the Rust support of OpenWrt (`include/rust-package.mk`, the standard library of `package/libs/libstd-rust`), for the `mipsel-unknown-linux-musl` target. That target is a MIPS32r2 one; for the `taroko` CPU type `include/rust-values.mk` adds:

```
-Ctarget-cpu=mips2 -Ctarget-feature=-mips32r2,-mips32,-mips3_32,-mips3_32r2,-mips4_32r2,-mips5_32r2,+mips4_32
-Zhas-thread-local=no
```

The CPU alone is not enough: the features of the target specification win over it, and removing `mips32r2` alone leaves the MIPS32 subsets it implies. What is left is MIPS II with `movn` and `movz`, soft float. LLVM reads the thread pointer with `rdhwr`, which the core lacks: without compiler thread locals the standard library keeps its own with `pthread_getspecific`, and musl reads the thread pointer from the TLPTR register.

The standard library is shared between the packages (`libstd-rust`, about 1 MiB). A package builds offline: `package/oamd` downloads its one external crate, `libc`, as an OpenWrt source pinned by its checksum, whose version and checksum follow `Cargo.lock` of the daemon.

## Kernel

| Part | Content |
| --- | --- |
| Source | The release archive `linux-7.4.tar.xz` from kernel.org, checked against its SHA-256 in `target/linux/generic/kernel-7.4` |
| Generic patches | `pending-7.4/`: MTD partition splitting (400, which also brings the `MTD_ROOTFS_ROOT_DEV` option the UBI patches depend on), initramfs file names (240), root file system on UBI (490 to 494), IPv6 policy routing rejects used by netifd (670, 671), flow table offload (700, 701). `hack-7.4/`: kconfig stops on an unset symbol (205), connection tracking table sized for the memory (661), the uevent helpers of `gpio-button-hotplug` (910, 911) |
| Target files and patches | `../linux/files` and `../linux/patches`, unchanged |
| Configuration | OpenWrt's generic configuration of 6.18 as the base (copied by `install.sh`) and `config-7.4`, which holds every difference, the symbols that are new in 7.4 included |

The other generic OpenWrt patches are not applied: most are backports already in 7.4 or support hardware this board does not have. The UBI auto-attach patch takes the extra argument of `ubi_attach_mtd_dev()` in 7.4.

The device trees are the board files of the series, `f-mdonu05a`, `f-mdonu05a-uni`, `f-mdonu05a-uni-10g`, `f-mdonu05a-pon`, each included by a file of the same name in `target/linux/saturn/dts/` that adds `f-mdonu05a-openwrt.dtsi`: the flash layout below and the push button. Two more build on the last one: `f-mdonu05a-pon-listen` supplies the optical module and listens, `f-mdonu05a-pon-line`, the default, also allows transmission.

## Board support

| Item | State |
| --- | --- |
| Console | UART0, 115200 8N1 |
| Network | `lan` bridge on `uni`, the 10G user port, static 192.168.1.1, with the network engine device trees; on `eth0` with `f-mdonu05a`. At the first boot the `oamd` package adds the WAN of the PON port, `wan6`, DHCPv6 on the VLAN 836 of `pon` (see [PON line](#pon-line)) |
| Station address | The board has none of its own. At the first boot `02_network` draws a locally administered one from the identifier of the chip, read in the fuses of the nvmem device `ca8271-efuse` and hashed, as other targets draw one from the identifier of their SD card (`macaddr_generate_from_mmc_cid`): a reset to the factory state gives the same address again. When the fuses cannot be read, it draws a random one (`macaddr_random`). The first `config_generate` writes it to `/etc/config/network`, for the `uni` device and the `lan` bridge: it then stays, across reboots and `sysupgrade` |
| Flash | OpenWrt layout, see [Flash](#flash) |
| Button | `SW800` on GPIO 7, polled: `KEY_RESTART`, the OpenWrt reset button (a press reboots, a press of five seconds and more resets the configuration, a press during the start enters the failsafe mode, see [Start](#start)). Held at power-on it also makes the boot loader start the recovery image |
| Watchdog | The watchdog of the SoC, `/dev/watchdog`: armed by the boot loader, kept running by its driver and fed by procd (30 seconds), it restarts the board when the system stops feeding it. The external watchdog on GPIO3, `/dev/watchdog1`, is kicked by `gpio_wdt` from early boot (see [Starts counted by the boot loader](#starts-counted-by-the-boot-loader)) |
| Web interface | LuCI, served by `uhttpd` over HTTP on port 80 and HTTPS on port 443, with a self-signed certificate that it creates at its first start (`px5g-mbedtls`) and that `sysupgrade` keeps. `uhttpd` and the SSH server listen on every address, and the default firewall zones keep them out of reach from the WAN side |
| PON | Registers and carries the WAN as soon as the settings have the address of the unit. See [PON line](#pon-line) |
| LEDs | ST LED1202, upstream `leds-st1202`. The green LED of the cage of the user port follows the link of `uni`, an LED of `/etc/config/system` (LuCI: *System*, *LED Configuration*). The LEDs of the PON cage show the state of the line, driven by the PON service: see [PON line](#pon-line) |

## Image

`*-initramfs-fit.itb` and `*-kernel-fit.itb` are FIT images with the same layout as `build-fit.sh` of the kernel series: the kernel, gzip-compressed, with its initramfs in the first one and without in the second, and the seven device trees, each with a CRC32 and a SHA-256, one configuration per device tree, named after it; the default one is `f-mdonu05a-pon-line` in the first and `f-mdonu05a-pon-line-800` in the second. They are padded to a flash page.

The kernel is uncompressed at `0x80010000`, below the image: the image build fails if the raw kernel does not end below `0x81000000`, if the kernel image does not fit the `kernel` partition, or if the initramfs image does not fit the `recovery` partition.

`*-squashfs-sysupgrade.bin` is the standard OpenWrt NAND image: a tar archive with the kernel image as `kernel` and the SquashFS root file system as `root`, with the metadata that `sysupgrade` checks (board `freebox,f-mdonu05a`).

`*-squashfs-factory.ubi` holds the same root file system as a UBI image, with an overlay volume that takes the rest of the partition at the first boot. With the kernel image and the initramfs image at their offsets it makes a flash where OpenWrt is installed.

## Flash

The layout is the one of OpenWrt NAND boards with a raw kernel partition, a raw recovery partition and UBI, as the `meraki_z1` of the `ath79/nand` target. The boot loader, which reads raw partitions only, stays in `ssb` and keeps its places: the kernel at `0x3400000`, the recovery image at `0x4c00000`.

| Partition | Offset | Size | Content |
| --- | --- | --- | --- |
| `ssb` | 0x0000000 | 4 MiB | Boot chain and the boot loader of this repository, read-only |
| `u-boot-env` | 0x0400000 | 1 MiB | Where the boot loader looks for a saved environment; blank, read-only |
| `ubi` | 0x0500000 | 47 MiB | UBI: `rootfs` (SquashFS, mounted through `ubiblock`) and `rootfs_data` (UBIFS overlay) |
| `kernel` | 0x3400000 | 24 MiB | `*-kernel-fit.itb`, written by `sysupgrade` |
| `recovery` | 0x4c00000 | 23 MiB | `*-initramfs-fit.itb`, written by hand |
| `userdata` | 0x6300000 | 28.5 MiB | Free, unused |

The last four blocks of the device hold the bad block table and stay outside every partition. The partitions take the place of those of the board file, whose node order they keep: `recovery` is the last MTD device, after `userdata`.

`ubi` is attached when the flash is probed (`compatible = "linux,ubi"`). UBI refuses a partition that holds other data and formats one that is blank; it writes nothing to the first.

`sysupgrade` is `nand_do_upgrade`: it clears the head of `kernel`, replaces the `rootfs` volume, creates `rootfs_data` again with the saved configuration, writes `kernel`, and restarts. The configuration files kept are the OpenWrt ones (`/etc/config`, the `conffiles` of the packages, `/etc/sysupgrade.conf`). It never touches `recovery`.

The recovery image runs from the RAM. Before its services start, `/lib/preinit/75_saturn_recovery` mounts the overlay of the installed system read-only and copies its settings: `/etc/config`, the SSH keys, the accounts, the state of the PON line and the certificate of the web interface. The unit then has its usual address and registers on its line, and `sysupgrade` from there keeps the settings. Nothing is copied when there is no overlay, or in failsafe mode. A setting changed in the recovery image is lost at the next start.

## Starts counted by the boot loader

The boot loader starts the `kernel` partition under the watchdog of the SoC (60 seconds) and counts the starts in a word of the RAM; after three starts in a row that nobody confirms, it starts the `recovery` partition ([the boot loader](../u-boot/README.md#starts-that-nobody-confirms)). `/etc/init.d/bootcount`, the OpenWrt place for this (`START=99`, run once the other start scripts have run, as in the `ath79` or `mediatek` targets), confirms: it clears the count, only when the memory described to the kernel ends at `0x0fff0000`, which is the sign of a boot loader that keeps the count. The recovery image runs the same script.

The watchdog keeps running: its driver hands it to procd, which feeds it as `/dev/watchdog` for as long as the system runs. A kernel without that driver has the script stop it. The count has no kernel interface: it is written through `/dev/mem` with `devmem`, hence `CONFIG_KERNEL_DEVMEM` and the `devmem` applet of BusyBox. Without them the start is never confirmed: each power-on then costs three watchdog periods before the recovery image runs.

## Last messages of the kernel

The kernel writes its messages to the end of the RAM as well (`ramoops`, the 60 KiB above the count of the starts), which a restart leaves alone. At the next start `/etc/init.d/crashlog` looks at them: after a panic, or when they do not end with a restart that was asked for, as when the watchdog ends a hang, it copies them to `/etc/crash/<n>`, keeps the last five, and says so in the system log at level `crit`. A power cut loses them.

## Start

Nearly all of the time between the kernel and the first packet to the Internet is spent in the scripts of the system, one after the other on one core. On a unit in service the processor is busy all along, no script sleeps, and the reads of the flash take less than two seconds of it; the WAN is up 42 to 47 s after the kernel starts, a router and its statistics included. What this target does about it:

- the failsafe mode is offered for one second, not four (`/lib/preinit/01_saturn_failsafe_wait`): press the button, or `f` and enter on the console, when the console says so;
- the service of the PON line starts right after the network, before the web interface and the statistics;
- the `lw4o6` tunnel looks for its address at once, instead of always sleeping five seconds, and waits only while the address is missing (`patches/0004`);
- the DHCPv6 client sends its first router solicitation again after one second when the interface was not ready for it, and no longer waits ten seconds for a router advertisement that came before the lease (`patches/0005`);
- the core of Linux runs at 800 MHz in place of 666 (`f-mdonu05a-pon-line-800`, the default configuration of the `kernel` image; see [Clock of the core](../linux/README.md#clock-of-the-core)). The recovery image stays at 666 MHz, and so does a start that follows one that did not reach its end. To go back, start the configuration `f-mdonu05a-pon-line` (`fit_conf` of the boot loader), or build with it as the default of `KERNEL`;
- there is no `urngd`: the kernel gathers the entropy of its random source from the same clock by itself and is done before that service would start, which then takes more than a second of the processor ahead of the network;
- there is no `ustp`, the bridge of the LAN having one port, and `packet_steering` and `gpio_switch` are disabled at the first boot (`/etc/uci-defaults/90_saturn_services`): Linux runs on one core and no GPIO is a switch. After a change of settings that needs one, `/etc/init.d/<service> enable`.

## Boot

From the prompt of [the U-Boot of this repository](../u-boot/README.md), the initramfs image in RAM:

```
loadx 0x81000000 3000000
bootm 0x81000000#f-mdonu05a-uni
```

Nothing is written to the flash, unless `ubi` is blank, which UBI then formats: a `ubi` partition with other data in it is left alone. The confirmation only writes to the RAM.

Started this way on the board, the system reaches the OpenWrt shell with no driver error in the kernel log: the layer-3 engine is ready, `uni` joins `br-lan` and links at 10GBASE-R over a passive cable procd feeds the watchdog, and the DHCP, DNS and SSH services and the firewall run. A host on the user port pings the unit without a loss, 1472-byte packets included, and a 100 MiB HTTP download that ends on the unit arrives intact at 129 Mbit/s.

## First installation to the flash

The whole-flash image `flash-bl2-uboot-openwrt.bin` ([building](../docs/building.md#5-choose-a-flash-image)) has OpenWrt installed. This section installs it on a unit whose flash holds something else.

From the initramfs image started as above, with a host on the user port at 192.168.1.2 that serves the images over HTTP. Everything but `ssb` and `u-boot-env` is rewritten: the content of `image0`, `image1`, `userdata` and `fbxserial` of the vendor layout is lost.

1. Fetch the images and check them:

   ```
   cd /tmp
   wget http://192.168.1.2:8000/openwrt-saturn-generic-freebox_f-mdonu05a-initramfs-fit.itb
   wget http://192.168.1.2:8000/openwrt-saturn-generic-freebox_f-mdonu05a-squashfs-sysupgrade.bin
   wget http://192.168.1.2:8000/sha256sums
   sha256sum -c sha256sums 2>/dev/null | grep -E 'initramfs-fit|sysupgrade'
   ```

2. Write the recovery image first, so that the board can always start something:

   ```
   mtd -e recovery write openwrt-saturn-generic-freebox_f-mdonu05a-initramfs-fit.itb recovery
   mtd verify openwrt-saturn-generic-freebox_f-mdonu05a-initramfs-fit.itb recovery
   ```

3. Format `ubi` (this erases what was `image0`):

   ```
   U=$(grep '"ubi"' /proc/mtd | cut -d: -f1 | tr -d mtd)
   ubidetach -p /dev/mtd$U 2>/dev/null
   ubiformat /dev/mtd$U -y
   ```

4. Erase `userdata` (this erases what was `userdata` and `fbxserial`): `mtd erase userdata`.

5. Install, without keeping the configuration of the RAM system: `sysupgrade -n /tmp/openwrt-saturn-generic-freebox_f-mdonu05a-squashfs-sysupgrade.bin`. The board restarts on the flash.

Later updates are `sysupgrade <image>` from the running system, or from LuCI. To go back to the recovery image: hold `SW800` at power-on, release it once the boot loader prints `Rescue line held`.

## Router

The unit routes with the stock OpenWrt configuration files alone: netifd for the VLANs, the prefix and the tunnel, firewall4 for the filter, the NAT and the flow table. With `flow_offloading_hw` firewall4 builds its flow table with `flags offload` on `uni`, and the network engine driver takes the flows in the layer-3 engine.

An IPv4 address of one's own carried through an IPv4-in-IPv6 tunnel, with the NAT done by the unit, is the `map` protocol in its `lw4o6` mode. The `dslite` protocol does not fit: it creates the same tunnel but adds a firewall rule that exempts it from NAT. The image needs the packages `map`, `kmod-ip6-tunnel` and `kmod-nft-offload`.

`/etc/config/network`, here with a WAN on VLAN 836 and a LAN on VLAN 101 of the user port, documentation addresses, and the prefix a DHCPv6 client would be delegated written as a static one:

```
config interface 'wan6'
	option device 'uni.836'
	option proto 'static'
	option ip6addr '2001:db8:836::2/64'
	option ip6gw '2001:db8:836::1'
	option ip6prefix '2001:db8:1000::/56'

config interface 'lan'
	option device 'uni.101'
	option proto 'static'
	option ipaddr '192.168.101.1/24'
	option ip6assign '64'
	option ip6hint '1'

config interface 'wan'
	option proto 'map'
	option maptype 'lw4o6'
	option tunlink 'wan6'
	option peeraddr '2001:db8:ffff::1'
	option ip6prefix '2001:db8:836::2'
	option ip6prefixlen '128'
	option ipaddr '203.0.113.10'
	option ip4prefixlen '32'
	option psidlen '0'
	option offset '0'
	option mtu '1460'
	option encaplimit 'ignore'
```

A station address the WAN side expects goes into a device section of the same file; it is kept by `sysupgrade` like the rest of the configuration:

```
config device
	option name 'uni.836'
	option macaddr '00:00:5E:00:53:01'
```

In `/etc/config/firewall`, the default zones, plus `option flow_offloading '1'` and `option flow_offloading_hw '1'` in the defaults; in `/etc/config/dhcp`, `option ra 'server'` and `option dhcpv6 'server'` for the LAN. The `map` protocol adds the source NAT to the IPv4 address itself.

Measured on the board this way, with a host on each VLAN of the user port: IPv6 routed at 6.6 Gbit/s of TCP each way, IPv4 through the NAT and the tunnel at 6.6 Gbit/s up and 6.5 Gbit/s down, with no frame dropped by the engine; a 1432-byte ping fills the tunnel; the LAN host takes its address from the router advertisements.

The LAN may also be untagged, `uni` itself in `br-lan` as in the configuration the image starts with, and the WAN on a VLAN, of `uni` or of `pon`: the driver takes these flows as well, both ways. Measured on a line, with the WAN on VLAN 836 of `pon`: the engine adds the tag of the WAN and removes it, IPv4 through the tunnel included, and the connections show `[HW_OFFLOAD]` in `/proc/net/nf_conntrack` ([Routing in hardware](../linux/README.md#routing-in-hardware)). To have the CPU route instead, set `flow_offloading_hw` to `0` and run `fw4 reload`.

The `map` package also brings `kmod-nat46`, an out-of-tree module that only its MAP-T mode uses; both are built from the stock OpenWrt package definitions.

## PON line

The `oamd` package holds the [OAM daemon](../oamd/README.md), `ponctl`, and the service that keeps the unit on its line: `/etc/init.d/pon`, which runs `/usr/sbin/pon-line` under procd. The service runs from the first boot, with transmission allowed, and waits in the state `unconfigured` for the one value it cannot do without: the MAC address of the unit, `option mac` of the section `identity`, the one the line knows. Nothing is transmitted before. The values for a line of Free are in [docs/free-line.md](../docs/free-line.md).

Everything it needs is in `/etc/config/pon`, kept by `sysupgrade`. The shipped file has no address, and placeholders for the other values that identify a unit.

| Section | Content |
| --- | --- |
| `line` | `enabled`; `transmit` (1, the default: the unit registers; 0: the daemon only listens); `interface`, the device of the OAM channel; `platform`; `wan`, the interfaces of `/etc/config/network` to bring up once the OLT has opened the user traffic (one that does not exist is skipped); `broadcast_vlan`; `broadcast_interface`, the device of the broadcast channel the daemon listens to (`pon-bc`); `log_level`, `log_frames`; `report_interval`, seconds between two reports of the state of the line in the log (3600; 0: at the events only); `led`, the LED of the PON cage (0: off); the timeouts of a session |
| `identity` | The MAC address the unit registers with, which the service gives to the network device of the link, the OUI and vendor word of its Local Information TLV |
| `discovery`, `information`, `operator`, `attributes`, `policy` | The sections of the same names of [the daemon configuration](../oamd/oamd.example.toml); its tables are lists of `key=value` entries |

`pon-line` generates the configuration of the daemon from it at every start, in `/var/run/pon`, and has the daemon check it (`pon-line config` prints it). The laser permit of the daemon is written there at every session and removed after it: a restart always comes back with the transmitter off.

With `transmit '1'` the service runs sessions:

1. it waits for a synchronised downstream signal, and for the laser watch of the driver to be sampling;
2. it starts the daemon with transmission allowed and follows the port (`ponctl status`, then `ponctl hold` once the WAN is up, which looks every second and answers when something changed): registration, then user traffic opened by the OLT;
3. it hands the VLAN `broadcast_vlan` of the broadcast channel `pon-bc` to `pon` (a `tc` filter), where the WAN listens, and brings the `wan` interfaces up in order;
4. when the registration, the link or the user traffic is lost, or the daemon ends, it takes the WAN down, stops the daemon, checks that the port reads dark, and starts again after a delay that doubles at every failure;
5. a port that tripped stays dark until the next boot: the service says so and tries nothing more.

An OLT can turn the transmitter of a unit off for good. The daemon then writes `/etc/pon/laser-hold`, on the overlay, which a restart, a loss of power and `sysupgrade` leave in place: the service runs no session while the file exists (state `held`), and the daemon refuses to arm. `/etc/init.d/pon release` removes it, and so does a return to the factory state. An order to stay off for a duration is not kept: it ends with the session, and the next one follows after the usual delay.

The service drives the LEDs of the PON cage (`led '1'`, the default): green while the line carries the user traffic, red and green together (amber) while a session registers and is provisioned, or while the daemon listens or waits for its next session with a downstream signal, red when the port is locked, the transmitter held or the configuration refused, off otherwise and when the service is stopped. The colours are steady: the LED controller blinks through patterns shared by all its channels, and one LED blinking would stop the others. With `led '0'` they stay off.

`/etc/init.d/pon line` shows the state of the service, of the port and of the laser watch. The log is the system log (`logread -e pon-line`, `logread -e oamd`). What the OLT asked and got no answer for is there at level warning, with its bytes.

To tell afterwards why a line was lost, the service logs what the unit saw of it, in three lines: the light received and sent with the temperatures, the state of the port, then every counter of the driver that is not zero. It does so when the connection comes up, when a session ends, before the port is taken dark, when the OLT closes the user traffic, when it waits for a signal, and every `report_interval` seconds. [What the daemon logs](../oamd/README.md) of the orders of the OLT, and what the driver logs of the registration, stand beside it.

The system log is held in memory and a restart empties it. To keep it, send it to a machine that receives syslog:

```sh
uci set system.@system[0].log_ip='192.168.1.2'
uci set system.@system[0].log_proto='tcp'
uci commit system
/etc/init.d/log restart
```

The service keeps a history of the line in `/etc/pon/history`, which a restart and `sysupgrade` leave in place: one line per event (service started or stopped, signal from the OLT, registered, connection up, connection down and why, trip, hold), with the wall clock, the uptime and the boot it happened in, the last 500 kept. The unit has no clock of its own, so the wall clock of an event may be the one of before the network set it; `pon-line json` dates the events of a boot from the last one of that boot.

### Web interface

The package `luci-app-pon` (`CONFIG_PACKAGE_luci-app-pon`) adds *Network → PON line* to LuCI, in three pages:

- *Status*: the state of the service and how long it has lasted, the WAN interfaces, the optical module (vendor and model, received and transmitted power, temperature, supply, bias current), the die temperature of the SoC, the port (signal, link, registered, user traffic, FEC, armed, dark, tripped), the traffic of the PON devices through the CPU, the counters of the MAC with their rate, the laser watch and the status of the driver, refreshed every five seconds; buttons start and stop the service and release a hold, the first and the last after a confirmation;
- *History*: the events above, newest first, how long each connection and each cut lasted, the cuts of the last 24 hours, 7 days and 30 days, and the longest;
- *Settings*: every option of `/etc/config/pon`. Applying a change restarts the service.

The pages read one JSON document, `pon-line json`, most of which comes from `ponctl json`, through the `file` object of rpcd; the access list of the package allows that command, the three actions of `/etc/init.d/pon` and the `pon` configuration.

The router of the line is netifd configuration, like [the router of the bench](#router). The WAN is a VLAN of `pon`, DHCPv6 with a delegated prefix; the IPv4 tunnel is the `map` protocol in `lw4o6` mode, whose local end may be an address of the delegated prefix: given as a `/128` rule, `map` finds it in the prefix and puts it on the WAN device. Both interfaces have `auto '0'`: the service brings them up. At the first boot the package adds the part that is the same on every line, all of the example below but `wan`, when the configuration has no WAN; the IPv4 tunnel takes the addresses of the subscriber.

```
config device
	option name 'pon'
	option mtu '1540'
	option ipv6 '0'

config device
	option name 'pon-bc'
	option ipv6 '0'

config device
	option type '8021q'
	option ifname 'pon'
	option vid '836'
	option name 'pon.836'
	option mtu '1540'

config interface 'pon'
	option device 'pon'
	option proto 'none'

config interface 'ponbc'
	option device 'pon-bc'
	option proto 'none'

config interface 'wan6'
	option device 'pon.836'
	option proto 'dhcpv6'
	option reqaddress 'try'
	option reqprefix '60'
	option auto '0'

config interface 'wan'
	option proto 'map'
	option maptype 'lw4o6'
	option peeraddr '2001:db8:ffff::1'
	option ipaddr '203.0.113.10'
	option ip4prefixlen '32'
	option ip6prefix '2001:db8:1000:ff::1'
	option ip6prefixlen '128'
	option psidlen '0'
	option offset '0'
	option tunlink 'wan6'
	option mtu '1500'
	option encaplimit 'ignore'
	option auto '0'
```

The default configuration of the image is `f-mdonu05a-pon-line`: the user port, the PON port with its optical module supplied, and the permission to transmit. The others are for work on the board: `f-mdonu05a-pon-listen` only listens, `f-mdonu05a-pon` leaves the module unpowered, `f-mdonu05a-uni`, `f-mdonu05a-uni-10g` and `f-mdonu05a` have no PON port. The boot loader variable `fit_conf` selects one of them. The device trees state that the lines of the optical module rest dark, from a measurement on one unit.

The address of the link is a setting, not a property of the image: `pon-line` gives the address of `/etc/config/pon` to the device `pon` before it starts the daemon, the driver registers with the address of that device, and a session has to name it to be allowed to transmit. A device tree may still carry one in `local-mac-address`, the first value of the device.

Measured on the board, without a fibre: `ponctl status` and `oamd --check` answer; the port is up, its module powered, every gate closed, the laser watch sampling; in listening mode the daemon runs and the port stays dark; with `transmit '1'` the service waits for a signal, starts no daemon and arms nothing; stopped, it leaves the port dark. At the bench, with the WAN on a VLAN of the user port, the tunnel whose local end is an address of the delegated prefix comes up by itself and routes 6.6 Gbit/s up and 6.5 Gbit/s down through the hardware. With a hold file in place the daemon refuses to arm, the service stays in the state `held` through a restart of the unit, starts no daemon and leaves the port dark; `sysupgrade -l` lists the file among those it keeps; after `/etc/init.d/pon release` the service goes on to wait for a signal.

Measured on a registered line, with the image in the flash: started cold, the unit registers and provisions without a command (registered one to two seconds after the daemon starts, user traffic open four to five seconds later), the service brings `wan6` then `wan` up (about twenty seconds after its start, most of it the DHCPv6 exchange), a prefix is delegated, a host of the LAN reaches the Internet over IPv6 and over IPv4, and downloads through the unit run at 3.0 Gbit/s for both, in hardware, the CPU idle; `/etc/init.d/pon stop` takes the WAN down and leaves the port dark. The laser watch stays far under its limit all along.

Two things seen there. The firewall takes the device of the WAN from the configuration when it loads: after the WAN is moved to another device while its interface is down, `fw4 reload` is needed once, or the replies of the DHCPv6 server are dropped at the input of the unit and `wan6` never comes up; a unit that starts with its configuration in place does not need it. When the DHCPv6 server of the line announces a MAP rule (options 94 to 96), netifd brings a tunnel up from it by itself, as `wan6_4`, next to a `wan` set by hand. odhcp6c logs `Failed to send RS (Address not available)` and `error connecting LLA socket` in the second the VLAN device comes up, while its link-local address is still tentative, and goes on.

## Round-trip times

The package `latency` records how long a packet takes to come back from a few targets: the access point, the first router of the operator, a host of the Internet. It is made of packages of the OpenWrt feeds: [fping](https://fping.org) sends one packet a second to each target, collectd stores the minimum, the mean, the maximum and the losses of every ten seconds in RRD files under `/tmp`, and `luci-app-statistics` draws them (*Statistics → Graphs → Ping*).

The targets are the sections of `/etc/config/latency`:

```
config target 'access_point'
	option host '192.168.1.2'

config target 'operator'
	option gateway 'wan6'

config target 'internet'
	option host '1.1.1.1'
```

`gateway` names an interface of `/etc/config/network`: its gateway is asked to netifd each time the interface changes, link-local addresses included. While there is none, nothing is recorded, which is not the same as a loss.

A local program reads the history over ubus, without knowing how it is stored:

```sh
ubus call latency targets
ubus call latency history '{"target": "operator", "seconds": 3600}'
```

`history` answers `step`, the seconds between two samples, and `samples`, a list of `[time, minimum, mean, maximum, loss]`: seconds since 1970, milliseconds, percent, `null` where nothing was recorded. With the `RRARows` option of luci-app-statistics at `720`, the step is 10 seconds for up to two hours, two minutes for a day, 14 minutes for a week and 62 minutes for a month.

The files are in RAM. With `option backup '1'` in the section `collectd_rrdtool` of `/etc/config/luci_statistics` they are saved to the flash when the system stops in order, by `sysupgrade` included, and read back at the next start; a loss of power loses what came after the last save.

## Second core

The image has the remoteproc driver of the second core. The core stays held until a program is started:

```sh
cp saturn-second-core.elf /lib/firmware/
echo start > /sys/class/remoteproc/remoteproc0/state
```

No package installs a program for it yet; [`heartbeat`](../tools/payloads/second-core/README.md#from-linux) is a test program. The 2 MiB it runs in are reserved whether it runs or not.

## What is missing

- **Start confirmation without `/dev/mem`**: an interface to the start count of the boot loader.
- **Second copy of the boot loader**.
- **PON line**: sustained upstream load over a long time is not measured; sessions of more than 16 hours on a line are. The pages of the web interface are exercised outside LuCI, with a stub of its API, and their data channel on the board; the traffic the hardware routes is not counted on the *Status* page. No OLT has sent the order that turns the transmitter off: the hold file is exercised by the tests of the daemon and by hand, and the unit of the duration of a timed order is not known.
