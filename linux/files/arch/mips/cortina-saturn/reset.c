// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Reset for the Cortina Access Saturn SFU.
 *
 * The chip is restarted by setting the scope of a watchdog reset in the global
 * configuration register of the SoC control block, then firing the peripheral
 * watchdog with a zero timeout, which is the sequence the vendor kernel uses.
 * Addresses come from the register descriptions; the values match the
 * related-SoC watchdog driver.
 */
#include <linux/init.h>
#include <linux/io.h>
#include <linux/pm.h>

#include <asm/addrspace.h>
#include <asm/reboot.h>

#include "cpuclk.h"

/*
 * SoC control (GLOBAL) configuration register. A watchdog reset reaches the
 * subsystems (bit 4), every block (6) and the remap logic (7), and drives the
 * external reset output (8); bit 9 is that output itself. The bits above 15
 * power blocks down and are left clear.
 */
#define SATURN_SOC_GLOBAL_CONFIG	0x1c100048

/*
 * Reset register of the SoC: bits 19 and 21 hold the second core. It keeps
 * its value through the restart while the address translation of that core
 * does not: a core left running would restart from the boot ROM.
 */
#define SATURN_SOC_RESET		0x1c100028
#define  RESET_SECOND_CORE		(BIT(19) | BIT(21))
#define  GLOBAL_CONFIG_RESTART		0x3d0

/* Peripheral watchdog. */
#define SATURN_WDT_BASE		0x1222401c
#define  WDT_CTRL		0x00	/* EN | RSTEN | CLK_SEL = 7 */
#define  WDT_LD			0x0c	/* load value (timeout) */
#define  WDT_LOADE		0x10	/* reload counter and prescaler */

static void saturn_restart(char *command)
{
	void __iomem *config =
		(void __iomem *)CKSEG1ADDR(SATURN_SOC_GLOBAL_CONFIG);
	void __iomem *wdt = (void __iomem *)CKSEG1ADDR(SATURN_WDT_BASE);
	void __iomem *reset = (void __iomem *)CKSEG1ADDR(SATURN_SOC_RESET);

	local_irq_disable();

	saturn_cpuclk_default();
	__raw_writel(__raw_readl(reset) | RESET_SECOND_CORE, reset);
	__raw_writel(GLOBAL_CONFIG_RESTART, config);
	__raw_writel(1, wdt + WDT_LD);
	__raw_writel(3, wdt + WDT_LOADE);
	__raw_writel(7, wdt + WDT_CTRL);

	while (1)
		cpu_relax();
}

static int __init saturn_reboot_setup(void)
{
	_machine_restart = saturn_restart;

	return 0;
}
arch_initcall(saturn_reboot_setup);
