// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Write-buffer flush for the Cortina Access Saturn SFU.
 *
 * The Taroko core has a write buffer and no usable "sync"; the vendor kernel
 * drains it with an uncached read. The core model selects CPU_HAS_WB, so the
 * generic wbflush() calls through this pointer.
 */
#include <linux/export.h>
#include <linux/types.h>

#include <asm/addrspace.h>
#include <asm/wbflush.h>

static void saturn_wbflush(void)
{
	/* An uncached read forces posted writes out of the store buffer. */
	(void)*(volatile u32 *)CKSEG1;
}

void (*__wbflush)(void) = saturn_wbflush;
EXPORT_SYMBOL(__wbflush);
