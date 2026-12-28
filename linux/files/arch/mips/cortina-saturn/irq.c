// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Interrupt setup for the Cortina Access Saturn SFU.
 *
 * The root controller is the standard MIPS CP0 Status/Cause controller. The
 * aggregators (cortina,per-ictl) and the Lexra vectored controller register
 * themselves through the device tree via irqchip_init(). The CP0 timer is on
 * IP7.
 */
#include <linux/init.h>
#include <linux/irqchip.h>
#include <linux/of.h>

#include <asm/irq_cpu.h>
#include <asm/time.h>

unsigned int get_c0_compare_int(void)
{
	return CP0_LEGACY_COMPARE_IRQ;
}

void __init arch_init_irq(void)
{
	struct device_node *intc;

	intc = of_find_compatible_node(NULL, NULL,
				       "mti,cpu-interrupt-controller");
	if (!intc)
		mips_cpu_irq_init();
	of_node_put(intc);

	irqchip_init();
}
