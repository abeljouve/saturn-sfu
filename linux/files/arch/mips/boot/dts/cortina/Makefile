# SPDX-License-Identifier: GPL-2.0
saturn-dtbs	:= f-mdonu05a.dtb f-mdonu05a-uni.dtb f-mdonu05a-uni-10g.dtb \
		   f-mdonu05a-pon.dtb

# Every device tree is linked into the kernel, which takes the first one when
# the bootloader passes none: the selected one goes first.
ifneq ($(CONFIG_CORTINA_SATURN_BUILTIN_DTB_NAME),)
saturn-first	:= $(CONFIG_CORTINA_SATURN_BUILTIN_DTB_NAME).dtb
endif

dtb-$(CONFIG_MACH_CORTINA_SATURN)	+= $(saturn-first)
dtb-$(CONFIG_MACH_CORTINA_SATURN)	+= $(filter-out $(saturn-first),$(saturn-dtbs))
