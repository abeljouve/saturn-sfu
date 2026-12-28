// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Clocks and timers for the Cortina Access Saturn SFU.
 *
 * The CP0 counter runs at the full CPU clock (not half, unlike most MIPS
 * cores) and the compare interrupt is the standard IP7. The clock the core
 * starts at is the "clocks" of its node in the device tree; the board may ask
 * for another one with "clock-frequency" (see cpuclk.c).
 */
#include <linux/clk.h>
#include <linux/of.h>
#include <linux/of_clk.h>
#include <linux/clocksource.h>
#include <linux/init.h>

#include <asm/time.h>

#include "cpuclk.h"

void __init plat_time_init(void)
{
	struct device_node *np;
	struct clk *clk;
	u32 wanted = 0, start_count = 0;

	of_clk_init(NULL);

	np = of_get_cpu_node(0, NULL);
	if (np) {
		clk = of_clk_get(np, 0);
		if (!IS_ERR(clk)) {
			of_property_read_u32(np, "clock-frequency", &wanted);
			of_property_read_u32(np, "cortina,start-count",
					     &start_count);
			mips_hpt_frequency =
				saturn_cpuclk_setup(clk_get_rate(clk), wanted,
						    start_count);
			clk_put(clk);
		}
		of_node_put(np);
	}

	if (!mips_hpt_frequency)
		pr_warn("Failed to get CPU clock rate from the device tree\n");

	timer_probe();
}
