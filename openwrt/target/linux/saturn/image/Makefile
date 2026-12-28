# SPDX-License-Identifier: GPL-2.0-only

include $(TOPDIR)/rules.mk
include $(INCLUDE_DIR)/image.mk

KERNEL_LOADADDR := 0x80010000

# FIT image for the boot loader of the board: the raw kernel, compressed,
# and every device tree of the board, one configuration per device tree.
# Arguments: the default configuration, and the ELF of the kernel, for its
# entry point.
define Build/saturn-fit
	PATH=$(LINUX_DIR)/scripts/dtc:$(PATH) CROSS=$(TARGET_CROSS) \
	./saturn-fit.sh $@ $(word 2,$(1)) $@.new $(KERNEL_LOADADDR) \
		$(LINUX_VERSION) $(word 1,$(1)) \
		$(foreach dts,$(DEVICE_DTS),$(dts):$(KDIR)/image-$(dts).dtb)
	mv $@.new $@
endef

# The dtc of Linux 7.4 no longer has the graph_child_address check.
DTC_FLAGS := $(filter-out -Wno-graph_child_address,$(DTC_FLAGS))

define Device/Default
  PROFILES := Default
  # The board files of the kernel series, with the OpenWrt flash layout.
  DEVICE_DTS_DIR := ../dts
  BLOCKSIZE := 128k
  PAGESIZE := 2048
  SUBPAGESIZE := 2048
  KERNEL_SUFFIX := -kernel-fit.itb
  KERNEL_INITRAMFS_SUFFIX := -fit.itb
  IMAGES :=
endef

define Device/freebox_f-mdonu05a
  DEVICE_VENDOR := Free
  DEVICE_MODEL := F-MDONU05A
  DEVICE_DESCRIPTION := External 10G-EPON ONU. Serial console; LAN on the \
	10G user port.
  # Configuration names as the boot loader of the board knows them:
  # management port, user port following its SFP cage, user port forced
  # to 10GBASE-R, user port and PON port with its module unpowered, the
  # same with the module supplied, listening, the same allowed to transmit,
  # and that one with the core of Linux at 800 MHz.
  DEVICE_DTS := f-mdonu05a f-mdonu05a-uni f-mdonu05a-uni-10g f-mdonu05a-pon \
	f-mdonu05a-pon-listen f-mdonu05a-pon-line f-mdonu05a-pon-line-800
  # No spanning tree: the bridge of the LAN has one port. No urngd: the
  # kernel seeds its random source by itself, before urngd would start.
  DEVICE_PACKAGES := kmod-ip6-tunnel kmod-nft-offload map oamd -ustp -urngd
  # The boot loader reads the kernel at the start of the "kernel" partition
  # and, when that one cannot start, the initramfs image at the start of the
  # "recovery" partition. Default configuration: the user port, which
  # carries the LAN, and the PON port on its line. The recovery image keeps
  # the clock of the straps.
  KERNEL_SIZE := 24576k
  KERNEL := kernel-bin | saturn-fit f-mdonu05a-pon-line-800 $(KDIR)/vmlinux.elf | \
	check-size $$(KERNEL_SIZE)
  KERNEL_INSTALL := 1
  KERNEL_INITRAMFS := kernel-bin | \
	saturn-fit f-mdonu05a-pon-line $(KDIR)/vmlinux-initramfs.elf | \
	check-size 23552k
  # The kernel for the "kernel" partition and the root file system for the
  # "rootfs" volume of the "ubi" partition, written by nand_do_upgrade.
  # factory.ubi: content of the "ubi" partition, the root file system and an
  # empty overlay, for an image of the whole flash.
  IMAGES := sysupgrade.bin factory.ubi
  IMAGE/sysupgrade.bin := sysupgrade-tar | append-metadata
  IMAGE/factory.ubi := append-ubi
endef
TARGET_DEVICES += freebox_f-mdonu05a

$(eval $(call BuildImage))
