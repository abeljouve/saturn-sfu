// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Cortina Access "per-ictl" interrupt aggregator (Saturn SFU, CA8271x).
 *
 * A two-register block: a write-1-to-clear pending status word and an enable
 * mask, 32 level-triggered sources, chained to one parent line. Several
 * instances exist (system_ictl, per_ictl, ...). Written from the register
 * descriptions.
 */
#include <linux/io.h>
#include <linux/irq.h>
#include <linux/irqchip.h>
#include <linux/irqchip/chained_irq.h>
#include <linux/irqdomain.h>
#include <linux/of.h>
#include <linux/of_address.h>
#include <linux/of_irq.h>
#include <linux/slab.h>

#define ICTL_STATUS	0x00	/* pending, write 1 to clear */
#define ICTL_MASK	0x04	/* enable mask, 1 = enabled */
#define ICTL_NR_IRQS	32

struct saturn_ictl {
	void __iomem		*base;
	struct irq_domain	*domain;
};

static void saturn_ictl_mask(struct irq_data *d)
{
	struct saturn_ictl *ic = irq_data_get_irq_chip_data(d);
	u32 m = readl(ic->base + ICTL_MASK);

	writel(m & ~BIT(d->hwirq), ic->base + ICTL_MASK);
}

static void saturn_ictl_unmask(struct irq_data *d)
{
	struct saturn_ictl *ic = irq_data_get_irq_chip_data(d);
	u32 m = readl(ic->base + ICTL_MASK);

	writel(m | BIT(d->hwirq), ic->base + ICTL_MASK);
}

static void saturn_ictl_ack(struct irq_data *d)
{
	struct saturn_ictl *ic = irq_data_get_irq_chip_data(d);

	writel(BIT(d->hwirq), ic->base + ICTL_STATUS);
}

static struct irq_chip saturn_ictl_chip = {
	.name		= "per-ictl",
	.irq_mask	= saturn_ictl_mask,
	.irq_unmask	= saturn_ictl_unmask,
	.irq_ack	= saturn_ictl_ack,
};

static void saturn_ictl_handle(struct irq_desc *desc)
{
	struct saturn_ictl *ic = irq_desc_get_handler_data(desc);
	struct irq_chip *chip = irq_desc_get_chip(desc);
	u32 pending;

	chained_irq_enter(chip, desc);
	pending = readl(ic->base + ICTL_STATUS) & readl(ic->base + ICTL_MASK);
	while (pending) {
		int hw = __ffs(pending);

		generic_handle_domain_irq(ic->domain, hw);
		pending &= ~BIT(hw);
	}
	chained_irq_exit(chip, desc);
}

static int saturn_ictl_map(struct irq_domain *d, unsigned int virq,
			   irq_hw_number_t hw)
{
	struct saturn_ictl *ic = d->host_data;

	irq_set_chip_and_handler(virq, &saturn_ictl_chip, handle_level_irq);
	irq_set_chip_data(virq, ic);
	return 0;
}

static const struct irq_domain_ops saturn_ictl_ops = {
	.map	= saturn_ictl_map,
	.xlate	= irq_domain_xlate_onecell,
};

static int __init saturn_ictl_of_init(struct device_node *node,
				      struct device_node *parent)
{
	struct saturn_ictl *ic;
	int parent_irq;

	ic = kzalloc(sizeof(*ic), GFP_KERNEL);
	if (!ic)
		return -ENOMEM;

	ic->base = of_iomap(node, 0);
	if (!ic->base) {
		kfree(ic);
		return -ENOMEM;
	}

	/* Mask everything, clear all pending. */
	writel(0, ic->base + ICTL_MASK);
	writel(~0u, ic->base + ICTL_STATUS);

	parent_irq = irq_of_parse_and_map(node, 0);
	if (!parent_irq) {
		pr_err("%pOF: failed to map parent interrupt\n", node);
		iounmap(ic->base);
		kfree(ic);
		return -EINVAL;
	}

	ic->domain = irq_domain_create_linear(of_fwnode_handle(node),
					      ICTL_NR_IRQS, &saturn_ictl_ops, ic);
	if (!ic->domain) {
		iounmap(ic->base);
		kfree(ic);
		return -ENOMEM;
	}

	irq_set_chained_handler_and_data(parent_irq, saturn_ictl_handle, ic);
	return 0;
}

IRQCHIP_DECLARE(cortina_saturn_ictl, "cortina,per-ictl", saturn_ictl_of_init);
