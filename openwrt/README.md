# OpenWrt for the Cortina Access Saturn SFU (CA8271x)

An OpenWrt target, `saturn`, for boards built on the Cortina Access CA8271x "Saturn SFU" system-on-chip, with one board: the Free F-MDONU05A. Everything is built from source by the OpenWrt build system, toolchain included; no vendor binary is used.

The kernel is the one of the [kernel series](../linux) of this repository: Linux 7.4 at the mainline commit the series is written against, with the series applied unchanged and Rust enabled in the kernel, so that the network drivers written in Rust (the network engine with the 10G user port, the built-in PHY, the management port) are part of the image. OpenWrt itself only carries Linux 6.18: the target brings what a 7.4 build needs (see [Kernel](#kernel)).

## Layout

| Path | Content |
| --- | --- |
| `target/linux/saturn/` | The target: `Makefile`, `config-7.4`, `image/`, `base-files/` |
| `target/linux/generic/` | Linux 7.4 for OpenWrt: `kernel-7.4` (version and source), `pending-7.4/` and `hack-7.4/` (the generic OpenWrt patches the target uses) |
| `toolchain/gcc/patches-15.x/` | GCC: `-mlexra` and `-mlexra-tls` |
| `toolchain/musl/patches/` | musl: thread pointer read from the Lexra TLPTR register |
| `patches/` | Changes to existing OpenWrt files: the `taroko` CPU type, a release candidate kernel taken at a later commit, Rust in the kernel for `taroko` |
| `install.sh` | Copies the above into an OpenWrt tree, puts the kernel series of `../linux/patches` in `target/linux/saturn/patches-7.4/` and applies `patches/` |
| `Dockerfile` | Build environment |

`target/linux/saturn/config-6.18`, `patches-6.18/`, `dts/`, `image/saturn-bank.py` and `base-files/lib/upgrade/platform.sh` belong to a Linux 6.18 build of the target and are not used by the 7.4 build.

## Build

OpenWrt needs a case-sensitive file system. In a Docker volume, with this repository mounted read-only (`install.sh` reads `../linux/patches`):

```sh
docker build -t saturn-openwrt-build .
docker volume create openwrt
docker run --rm -it -v openwrt:/build -v "$PWD/..":/saturn:ro saturn-openwrt-build bash
# inside the container
git clone https://git.openwrt.org/openwrt/openwrt.git && cd openwrt
git checkout 25d6de1d29f696e9ec58eb3a0ae4bd0982e8e95a
sh /saturn/openwrt/install.sh .
cat > .config <<EOF
CONFIG_TARGET_saturn=y
CONFIG_TARGET_saturn_generic=y
CONFIG_TARGET_saturn_generic_DEVICE_freebox_f-mdonu05a=y
CONFIG_TARGET_ROOTFS_INITRAMFS=y
CONFIG_TARGET_INITRAMFS_COMPRESSION_XZ=y
CONFIG_KERNEL_PREEMPT_VOLUNTARY=y
CONFIG_DEVEL=y
CONFIG_BPF_TOOLCHAIN_HOST=y
EOF
make defconfig
make -j"$(nproc)"
```

The image is `bin/targets/saturn/generic/openwrt-saturn-generic-freebox_f-mdonu05a-initramfs-fit.itb`. The revision checked out is the one the patches of `patches/` are made against.

- `CONFIG_KERNEL_PREEMPT_VOLUNTARY`: Linux 7.4 no longer offers "no forced preemption" on MIPS, so the OpenWrt default ends as full preemption; the kernel series runs with voluntary preemption.
- `CONFIG_DEVEL` and `CONFIG_BPF_TOOLCHAIN_HOST`: bindgen, which Rust in the kernel needs, takes its libclang from the LLVM of the build host (`clang`, `libclang-dev` and `llvm` in the `Dockerfile`). Without them OpenWrt builds LLVM from source for it.

### Serdes settings of the user port

The serdes of the 10G user port needs analog settings, which are tuning data of the board and not part of this repository (see [the kernel series](../linux/README.md#serdes-analog-settings)). Put the firmware files in the `files/` directory of the OpenWrt tree before `make`, and they end up in the root file system, where the driver finds them at probe:

```
files/lib/firmware/cortina/ca8271a-xfi0-10gbase-r.bin
files/lib/firmware/cortina/ca8271a-xfi0-1000base-x.bin
```

Without them the driver says so and leaves the serdes as it finds it.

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

The user space holds MIPS I instructions, `ll`/`sc`, `sync` and `mflxc0 $8`, and no `rdhwr`, branch-likely, conditional trap, multiply-to-register, `clz` or FPU instruction.

## Kernel

| Part | Content |
| --- | --- |
| Source | The snapshot of mainline commit `c3500c5ef648` (after 7.4-rc5) on git.kernel.org, pinned by its hash in `target/linux/generic/kernel-7.4`. The kernel release is `7.4-rc5` |
| Generic patches | `pending-7.4/`: initramfs file names (240), root file system on UBI (490 to 494), IPv6 policy routing rejects used by netifd (670, 671), flow table offload (700, 701). `hack-7.4/`: kconfig stops on an unset symbol (205), connection tracking table sized for the memory (661), the uevent helpers of `gpio-button-hotplug` (910, 911) |
| Target patches | The kernel series of `../linux/patches`, unchanged |
| Configuration | OpenWrt's generic configuration of 6.18 as the base (copied by `install.sh`) and `config-7.4`, which holds every difference, the symbols that are new in 7.4 included |

The other generic OpenWrt patches are not applied: most are backports already in 7.4 or support hardware this board does not have. The UBI auto-attach patch takes the extra argument of `ubi_attach_mtd_dev()` in 7.4.

The device trees are those of the series, built from the kernel tree: `f-mdonu05a`, `f-mdonu05a-uni`, `f-mdonu05a-uni-10g`, `f-mdonu05a-pon`. The flash partitions are therefore the vendor ones, all read-only.

## Board support

| Item | State |
| --- | --- |
| Console | UART0, 115200 8N1 |
| Network | `lan` bridge on `uni`, the 10G user port, static 192.168.1.1, with the network engine device trees; on `eth0` with `f-mdonu05a`. The PON ports (`pon`, `pon-bc`) are not configured. The station address of `uni` is random |
| Watchdog | External watchdog on GPIO3, kicked by `gpio_wdt` from early boot; procd keeps `/dev/watchdog` open |
| PON | Listening only with `f-mdonu05a-pon`; the kernel is not built to transmit |
| LEDs | None: the LED controller has no driver |

## Image

`*-initramfs-fit.itb` is a FIT image with the same layout as `build-fit.sh` of the kernel series: the kernel with its initramfs, gzip-compressed, and the four device trees, each with a CRC32 and a SHA-256, one configuration per device tree, named after it; the default one is `f-mdonu05a-uni`. It is padded to a flash page.

The kernel is uncompressed at `0x80010000`, below the image: the image build fails if the raw kernel does not end below `0x81000000`.

## Boot

From the prompt of [the U-Boot of this repository](../u-boot/README.md), the image in RAM:

```
loadx 0x81000000 3000000
bootm 0x81000000#f-mdonu05a-uni
```

Nothing is written to the flash. The initramfs system does not confirm its start to the boot loader: started by hand from the prompt, no watchdog of the SoC runs.

Started this way on the board, the system reaches the OpenWrt shell with no driver error in the kernel log: the layer-3 engine is ready, `uni` joins `br-lan` and links at 10GBASE-R over a passive cable once the serdes settings are in the image, procd feeds the watchdog, and the DHCP, DNS and SSH services and the firewall run. A host on the user port pings the unit without a loss, 1472-byte packets included, and a 100 MiB HTTP download that ends on the unit arrives intact at 129 Mbit/s.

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

In `/etc/config/firewall`, the default zones, plus `option flow_offloading '1'` and `option flow_offloading_hw '1'` in the defaults; in `/etc/config/dhcp`, `option ra 'server'` and `option dhcpv6 'server'` for the LAN. The `map` protocol adds the source NAT to the IPv4 address itself.

Measured on the board this way, with a host on each VLAN of the user port: IPv6 routed at 6.6 Gbit/s of TCP each way, IPv4 through the NAT and the tunnel at 6.6 Gbit/s up and 6.5 Gbit/s down, with no frame dropped by the engine; a 1432-byte ping fills the tunnel; the LAN host takes its address from the router advertisements.

The `map` package depends on `kmod-nat46`, which only its MAP-T mode uses, and that out-of-tree module cannot be packaged while the kernel is a release candidate: its package version is not one the package manager accepts. Until the series is on a released kernel, `map` is built with that dependency removed.

## What is missing

- **Flash installation**: partitions for a kernel and an UBI root file system, `sysupgrade`, confirmation of the start without `devmem` (a driver for the watchdog of the SoC), and the second copy of the boot loader.
- **Router on a line**: the WAN on a VLAN of `pon` with DHCPv6 and prefix delegation in place of the static addresses above, the multicast of the operator handed from `pon-bc` to `pon`, a stable station address for `uni`.
- **PON**: a kernel built to transmit, the OAM daemon as a package, the laser watch and the switches checked under OpenWrt.
- **Rust packages**: OpenWrt selects the `mipsel-unknown-linux-musl` Rust target, a MIPS32r2 one; user space Rust needs the Taroko CPU settings first.
- **LEDs**: the LED controller on channel 2 of the multiplexer has no driver.
