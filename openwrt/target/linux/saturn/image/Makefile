# SPDX-License-Identifier: GPL-2.0-only

include $(TOPDIR)/rules.mk
include $(INCLUDE_DIR)/image.mk

KERNEL_LOADADDR := 0x80010000

# Image bank for the vendor bootloader: signed-image tag (CRC only, blank
# signature), device tree at 0x1000, legacy uImage at 0x4000.
define Build/saturn-bank
	$(STAGING_DIR_HOST)/bin/python3 ./saturn-bank.py \
		--dtb $(KDIR)/image-$(firstword $(DEVICE_DTS)).dtb \
		--kernel $@ \
		--name "$(call toupper,$(VERSION_DIST))-$(REVISION)" \
		--out $@.new
	mv $@.new $@
endef

define Device/Default
  PROFILES := Default
  DEVICE_DTS_DIR := ../dts
  DEVICE_DTS = $$(SOC)_$(1)
  BLOCKSIZE := 128k
  PAGESIZE := 2048
  SUBPAGESIZE := 2048
  KERNEL_SIZE := 16384k
  # Raw kernel with the device tree appended: entered at its first byte
  # (0x80010000) by "go" at the prompt of the vendor bootloader.
  KERNEL_INITRAMFS := kernel-bin | append-dtb
  # Kernel partition: the same kernel in an image bank of the vendor format.
  KERNEL := kernel-bin | append-dtb | uImage none | saturn-bank | \
	check-size $$(KERNEL_SIZE)
  # factory.ubi: content of the "ubi" partition (root file system volume and
  # overlay), for a first installation from the bootloader prompt.
  IMAGES := sysupgrade.bin factory.ubi
  IMAGE/sysupgrade.bin := sysupgrade-tar | append-metadata
  IMAGE/factory.ubi := append-ubi
  # The initramfs kernel in a bank, for "fbxboot memory".
  ARTIFACTS := $(if $(CONFIG_TARGET_ROOTFS_INITRAMFS),initramfs-bank.bin)
  ARTIFACT/initramfs-bank.bin := append-image initramfs-kernel.bin | \
	uImage none | saturn-bank
endef

define Device/freebox_f-mdonu05a
  SOC := ca8271a
  DEVICE_VENDOR := Free
  DEVICE_MODEL := F-MDONU05A
  DEVICE_DESCRIPTION := External 10G-EPON ONU. Serial console only: the \
	management Ethernet port has no connector and the 10G ports have no \
	driver yet.
endef
TARGET_DEVICES += freebox_f-mdonu05a

$(eval $(call BuildImage))
