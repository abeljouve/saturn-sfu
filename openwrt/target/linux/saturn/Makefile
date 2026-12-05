# SPDX-License-Identifier: GPL-2.0-only

include $(TOPDIR)/rules.mk

ARCH:=mipsel
BOARD:=saturn
BOARDNAME:=Cortina Access Saturn SFU (CA8271x)
CPU_TYPE:=taroko
FEATURES:=dt nand ramdisk squashfs source-only

KERNEL_PATCHVER:=6.18

define Target/Description
	Build firmware images for boards based on the Cortina Access CA8271x
	"Saturn SFU" PON system-on-chip (Realtek RLX528x "Taroko" core).
endef

include $(INCLUDE_DIR)/target.mk

DEFAULT_PACKAGES += \
	kmod-gpio-button-hotplug \
	ubi-utils

$(eval $(call BuildTarget))
