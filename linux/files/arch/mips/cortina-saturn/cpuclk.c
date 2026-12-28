// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Clock of the core of the Cortina Access Saturn SFU that runs Linux.
 *
 * The straps choose the clock the core starts at. The clock generator can
 * move the core, while it runs, to 4000 MHz divided by an integer. The CP0
 * counter, which is the clock of the kernel, follows: the change is made
 * once, before the counter is used, and undone before a restart, as the boot
 * loaders expect the clock of the straps.
 *
 * A clock that is too fast for a unit shows as a start that does not reach
 * its end. The boot loader counts those in a word of the RAM: past the first,
 * the core stays at the clock of the straps.
 */
#include <linux/bits.h>
#include <linux/bitfield.h>
#include <linux/init.h>
#include <linux/io.h>
#include <linux/math64.h>
#include <linux/printk.h>

#include <asm/addrspace.h>

#include "cpuclk.h"

#define SATURN_CPU0_FREQ	0x1c109028
#define  FREQ_CONF		0x0
#define   CONF_NEW_DIVSEL	GENMASK(6, 0)
#define   CONF_DEFAULT		0x00ff0205
/* SPEED_CHANGE_EN, BYPASS_SLEEP_CHECK, longest TIMEOUT */
#define   CONF_CHANGE		0x41ff0200
#define  FREQ_START		0x4
#define  FREQ_STATUS		0x8
#define   STATUS_DIVSEL		GENMASK(6, 0)
#define   STATUS_BUSY		BIT(31)
/* The divider of the straps: 6, and a bit that is clear after a change. */
#define   DIVSEL_STRAPS		0x46

#define SATURN_CPU_PLL_HZ	4000000000ULL

/* What the boot loader writes above its count of the starts. */
#define START_COUNT_MAGIC	0xb0010000

static void __iomem *const freq =
	(void __iomem *)CKSEG1ADDR(SATURN_CPU0_FREQ);

static bool saturn_cpuclk_change(u32 conf, u32 divsel)
{
	unsigned int tries;
	u32 status;

	__raw_writel(conf, freq + FREQ_CONF);
	__raw_writel(1, freq + FREQ_START);
	for (tries = 0; tries < 100000; tries++) {
		status = __raw_readl(freq + FREQ_STATUS);
		if (!(status & STATUS_BUSY) &&
		    FIELD_GET(STATUS_DIVSEL, status) == divsel)
			return true;
	}
	return false;
}

/* Back to the clock of the straps, if the core left it. */
void saturn_cpuclk_default(void)
{
	u32 status = __raw_readl(freq + FREQ_STATUS);

	if (FIELD_GET(STATUS_DIVSEL, status) != DIVSEL_STRAPS)
		saturn_cpuclk_change(CONF_DEFAULT, DIVSEL_STRAPS);
}

static bool __init saturn_last_start_failed(u32 start_count)
{
	u32 count;

	if (!start_count)
		return false;
	count = __raw_readl((void __iomem *)CKSEG1ADDR(start_count));

	return (count & 0xffff0000) == START_COUNT_MAGIC &&
	       (count & 0xffff) > 1;
}

/**
 * saturn_cpuclk_setup - set the clock of the core
 * @def: clock of the straps, in Hz
 * @wanted: clock the board asks for, in Hz, or 0
 * @start_count: physical address of the count of the boot loader, or 0
 *
 * Return: the clock of the core, in Hz.
 */
unsigned int __init saturn_cpuclk_setup(unsigned int def, unsigned int wanted,
					u32 start_count)
{
	u32 div;

	/* A restart that did not go through the kernel may have left it. */
	saturn_cpuclk_default();
	if (!wanted)
		return def;

	if (saturn_last_start_failed(start_count)) {
		pr_warn("CPU: the last start did not reach its end, clock left at %u MHz\n",
			def / 1000000);
		return def;
	}

	div = DIV_ROUND_UP_ULL(SATURN_CPU_PLL_HZ, wanted);
	if (!div || div > CONF_NEW_DIVSEL ||
	    !saturn_cpuclk_change(CONF_CHANGE | div, div)) {
		saturn_cpuclk_default();
		pr_warn("CPU: no clock of %u MHz, left at %u MHz\n",
			wanted / 1000000, def / 1000000);
		return def;
	}
	pr_info("CPU: clock moved from %u to %u MHz\n", def / 1000000,
		(unsigned int)div_u64(SATURN_CPU_PLL_HZ, div) / 1000000);

	return div_u64(SATURN_CPU_PLL_HZ, div);
}
