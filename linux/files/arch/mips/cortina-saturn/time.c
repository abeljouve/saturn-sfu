// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Clocks and timers for the Cortina Access Saturn SFU.
 *
 * The CP0 counter runs at the full CPU clock (not half, unlike most MIPS
 * cores) and the compare interrupt is the standard IP7. The CPU clock rate is
 * taken from the device tree.
 */
#include <linux/clk.h>
#include <linux/of_clk.h>
#include <linux/clocksource.h>
#include <linux/init.h>

#include <asm/time.h>

void __init plat_time_init(void)
{
	struct device_node *np;
	struct clk *clk;

	of_clk_init(NULL);

	np = of_get_cpu_node(0, NULL);
	if (np) {
		clk = of_clk_get(np, 0);
		if (!IS_ERR(clk)) {
			mips_hpt_frequency = clk_get_rate(clk);
			clk_put(clk);
		}
		of_node_put(np);
	}

	if (!mips_hpt_frequency)
		pr_warn("Failed to get CPU clock rate from the device tree\n");

	timer_probe();
}
