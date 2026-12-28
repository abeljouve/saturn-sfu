// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * GPIO driver for the Cortina Access Saturn SFU (CA8271x).
 *
 * Four banks of 32 lines, each bank a set of registers at bank*0x24:
 * CFG (direction, 1 = input), OUT (output level), IN (input level), then the
 * interrupt registers: LVL, EDGE, BOTHEDGE, IE (enable) and INT (status,
 * write one to clear). Each bank raises its own line of the peripheral
 * interrupt controller. Written from the register descriptions.
 *
 * EDGE selects an edge (1) or a level (0), LVL the polarity: high or rising
 * (1), low or falling (0); BOTHEDGE, with EDGE, both edges. The status bit
 * of a line latches whether or not its interrupt is enabled.
 *
 * At reset every line is an input and no pin of the SoC belongs to this
 * controller: a line only reaches its pin once the pin multiplexer has
 * handed it over. With "gpio-ranges" in the device tree, requesting a line
 * does that; without, the lines depend on what a boot loader left.
 */
#include <linux/gpio/driver.h>
#include <linux/init.h>
#include <linux/interrupt.h>
#include <linux/io.h>
#include <linux/irq.h>
#include <linux/irqchip/chained_irq.h>
#include <linux/mod_devicetable.h>
#include <linux/platform_device.h>
#include <linux/spinlock.h>

#define GPIO_BANK_STRIDE	0x24
#define GPIO_CFG		0x00	/* 1 = input, 0 = output */
#define GPIO_OUT		0x04
#define GPIO_IN			0x08
#define GPIO_LVL		0x0c	/* 1 = high or rising */
#define GPIO_EDGE		0x10	/* 1 = edge, 0 = level */
#define GPIO_BOTHEDGE		0x14
#define GPIO_IE			0x18
#define GPIO_INT		0x1c	/* write 1 to clear */
#define GPIO_NR_BANKS		4
#define GPIO_PER_BANK		32

struct saturn_gpio {
	struct gpio_chip	gc;
	void __iomem		*base;
	raw_spinlock_t		lock;
	int			parents[GPIO_NR_BANKS];
};

static void __iomem *bank_reg(struct saturn_gpio *g, unsigned int off,
			      unsigned int reg)
{
	return g->base + (off / GPIO_PER_BANK) * GPIO_BANK_STRIDE + reg;
}

static int saturn_gpio_get_dir(struct gpio_chip *gc, unsigned int off)
{
	struct saturn_gpio *g = gpiochip_get_data(gc);

	return (readl(bank_reg(g, off, GPIO_CFG)) & BIT(off % GPIO_PER_BANK)) ?
		GPIO_LINE_DIRECTION_IN : GPIO_LINE_DIRECTION_OUT;
}

static int saturn_gpio_get(struct gpio_chip *gc, unsigned int off)
{
	struct saturn_gpio *g = gpiochip_get_data(gc);
	unsigned int bit = BIT(off % GPIO_PER_BANK);
	u32 cfg = readl(bank_reg(g, off, GPIO_CFG));
	u32 reg = (cfg & bit) ? GPIO_IN : GPIO_OUT;

	return !!(readl(bank_reg(g, off, reg)) & bit);
}

static int saturn_gpio_set(struct gpio_chip *gc, unsigned int off, int val)
{
	struct saturn_gpio *g = gpiochip_get_data(gc);
	unsigned int bit = BIT(off % GPIO_PER_BANK);
	void __iomem *out = bank_reg(g, off, GPIO_OUT);
	unsigned long flags;
	u32 v;

	raw_spin_lock_irqsave(&g->lock, flags);
	v = readl(out);
	if (val)
		v |= bit;
	else
		v &= ~bit;
	writel(v, out);
	raw_spin_unlock_irqrestore(&g->lock, flags);
	return 0;
}

static int saturn_gpio_dir_in(struct gpio_chip *gc, unsigned int off)
{
	struct saturn_gpio *g = gpiochip_get_data(gc);
	unsigned int bit = BIT(off % GPIO_PER_BANK);
	void __iomem *cfg = bank_reg(g, off, GPIO_CFG);
	unsigned long flags;

	raw_spin_lock_irqsave(&g->lock, flags);
	writel(readl(cfg) | bit, cfg);
	raw_spin_unlock_irqrestore(&g->lock, flags);
	return 0;
}

static int saturn_gpio_dir_out(struct gpio_chip *gc, unsigned int off, int val)
{
	struct saturn_gpio *g = gpiochip_get_data(gc);
	unsigned int bit = BIT(off % GPIO_PER_BANK);
	void __iomem *cfg = bank_reg(g, off, GPIO_CFG);
	unsigned long flags;

	saturn_gpio_set(gc, off, val);
	raw_spin_lock_irqsave(&g->lock, flags);
	writel(readl(cfg) & ~bit, cfg);
	raw_spin_unlock_irqrestore(&g->lock, flags);
	return 0;
}

static void saturn_gpio_rmw(struct saturn_gpio *g, unsigned int off,
			    unsigned int reg, bool set)
{
	void __iomem *r = bank_reg(g, off, reg);
	u32 bit = BIT(off % GPIO_PER_BANK);
	u32 v = readl(r);

	writel(set ? v | bit : v & ~bit, r);
}

static void saturn_gpio_irq_ack(struct irq_data *d)
{
	struct gpio_chip *gc = irq_data_get_irq_chip_data(d);
	struct saturn_gpio *g = gpiochip_get_data(gc);
	irq_hw_number_t hw = irqd_to_hwirq(d);

	writel(BIT(hw % GPIO_PER_BANK), bank_reg(g, hw, GPIO_INT));
}

static void saturn_gpio_irq_mask(struct irq_data *d)
{
	struct gpio_chip *gc = irq_data_get_irq_chip_data(d);
	struct saturn_gpio *g = gpiochip_get_data(gc);
	irq_hw_number_t hw = irqd_to_hwirq(d);
	unsigned long flags;

	raw_spin_lock_irqsave(&g->lock, flags);
	saturn_gpio_rmw(g, hw, GPIO_IE, false);
	raw_spin_unlock_irqrestore(&g->lock, flags);
	gpiochip_disable_irq(gc, hw);
}

static void saturn_gpio_irq_unmask(struct irq_data *d)
{
	struct gpio_chip *gc = irq_data_get_irq_chip_data(d);
	struct saturn_gpio *g = gpiochip_get_data(gc);
	irq_hw_number_t hw = irqd_to_hwirq(d);
	unsigned long flags;

	gpiochip_enable_irq(gc, hw);
	raw_spin_lock_irqsave(&g->lock, flags);
	saturn_gpio_rmw(g, hw, GPIO_IE, true);
	raw_spin_unlock_irqrestore(&g->lock, flags);
}

static int saturn_gpio_irq_set_type(struct irq_data *d, unsigned int type)
{
	struct gpio_chip *gc = irq_data_get_irq_chip_data(d);
	struct saturn_gpio *g = gpiochip_get_data(gc);
	irq_hw_number_t hw = irqd_to_hwirq(d);
	unsigned long flags;
	bool edge, high, both = false;

	switch (type & IRQ_TYPE_SENSE_MASK) {
	case IRQ_TYPE_EDGE_FALLING:
		edge = true;
		high = false;
		break;
	case IRQ_TYPE_EDGE_RISING:
		edge = true;
		high = true;
		break;
	case IRQ_TYPE_EDGE_BOTH:
		edge = true;
		high = false;
		both = true;
		break;
	case IRQ_TYPE_LEVEL_HIGH:
		edge = false;
		high = true;
		break;
	case IRQ_TYPE_LEVEL_LOW:
		edge = false;
		high = false;
		break;
	default:
		return -EINVAL;
	}

	raw_spin_lock_irqsave(&g->lock, flags);
	saturn_gpio_rmw(g, hw, GPIO_BOTHEDGE, both);
	saturn_gpio_rmw(g, hw, GPIO_LVL, high);
	saturn_gpio_rmw(g, hw, GPIO_EDGE, edge);
	/* The status latched before, under any trigger: forget it. */
	writel(BIT(hw % GPIO_PER_BANK), bank_reg(g, hw, GPIO_INT));
	raw_spin_unlock_irqrestore(&g->lock, flags);

	irq_set_handler_locked(d, edge ? handle_edge_irq : handle_level_irq);
	return 0;
}

static const struct irq_chip saturn_gpio_irq_chip = {
	.name		= "gpio-saturn",
	.irq_ack	= saturn_gpio_irq_ack,
	.irq_mask	= saturn_gpio_irq_mask,
	.irq_unmask	= saturn_gpio_irq_unmask,
	.irq_set_type	= saturn_gpio_irq_set_type,
	.flags		= IRQCHIP_IMMUTABLE,
	GPIOCHIP_IRQ_RESOURCE_HELPERS,
};

static void saturn_gpio_irq_handler(struct irq_desc *desc)
{
	struct gpio_chip *gc = irq_desc_get_handler_data(desc);
	struct saturn_gpio *g = gpiochip_get_data(gc);
	struct irq_chip *chip = irq_desc_get_chip(desc);
	unsigned int parent = irq_desc_get_irq(desc);
	unsigned long pending;
	unsigned int bank, bit;

	chained_irq_enter(chip, desc);
	for (bank = 0; bank < GPIO_NR_BANKS; bank++) {
		if (g->parents[bank] != parent)
			continue;
		pending = readl(bank_reg(g, bank * GPIO_PER_BANK, GPIO_INT)) &
			  readl(bank_reg(g, bank * GPIO_PER_BANK, GPIO_IE));
		for_each_set_bit(bit, &pending, GPIO_PER_BANK)
			generic_handle_domain_irq(gc->irq.domain,
						  bank * GPIO_PER_BANK + bit);
	}
	chained_irq_exit(chip, desc);
}

/* Every line masked: the status bits latch from reset, enabled or not. */
static int saturn_gpio_irq_init_hw(struct gpio_chip *gc)
{
	struct saturn_gpio *g = gpiochip_get_data(gc);
	unsigned int bank;

	for (bank = 0; bank < GPIO_NR_BANKS; bank++)
		writel(0, bank_reg(g, bank * GPIO_PER_BANK, GPIO_IE));
	return 0;
}

static int saturn_gpio_probe(struct platform_device *pdev)
{
	struct saturn_gpio *g;
	unsigned int bank;
	int n;

	g = devm_kzalloc(&pdev->dev, sizeof(*g), GFP_KERNEL);
	if (!g)
		return -ENOMEM;

	g->base = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(g->base))
		return PTR_ERR(g->base);

	raw_spin_lock_init(&g->lock);

	g->gc.label		= dev_name(&pdev->dev);
	g->gc.parent		= &pdev->dev;
	g->gc.owner		= THIS_MODULE;
	g->gc.base		= -1;
	g->gc.ngpio		= GPIO_NR_BANKS * GPIO_PER_BANK;
	g->gc.request		= gpiochip_generic_request;
	g->gc.free		= gpiochip_generic_free;
	g->gc.get_direction	= saturn_gpio_get_dir;
	g->gc.direction_input	= saturn_gpio_dir_in;
	g->gc.direction_output	= saturn_gpio_dir_out;
	g->gc.get		= saturn_gpio_get;
	g->gc.set		= saturn_gpio_set;

	/* Interrupts, when the device tree gives one line per bank. */
	n = platform_irq_count(pdev);
	if (n < 0)
		return n;
	if (n == GPIO_NR_BANKS) {
		struct gpio_irq_chip *girq = &g->gc.irq;

		for (bank = 0; bank < GPIO_NR_BANKS; bank++) {
			g->parents[bank] = platform_get_irq(pdev, bank);
			if (g->parents[bank] < 0)
				return g->parents[bank];
		}
		gpio_irq_chip_set_chip(girq, &saturn_gpio_irq_chip);
		girq->parent_handler = saturn_gpio_irq_handler;
		girq->num_parents = GPIO_NR_BANKS;
		girq->parents = devm_kcalloc(&pdev->dev, GPIO_NR_BANKS,
					     sizeof(*girq->parents), GFP_KERNEL);
		if (!girq->parents)
			return -ENOMEM;
		for (bank = 0; bank < GPIO_NR_BANKS; bank++)
			girq->parents[bank] = g->parents[bank];
		girq->default_type = IRQ_TYPE_NONE;
		girq->handler = handle_bad_irq;
		girq->init_hw = saturn_gpio_irq_init_hw;
	}

	return devm_gpiochip_add_data(&pdev->dev, &g->gc, g);
}

static const struct of_device_id saturn_gpio_match[] = {
	{ .compatible = "cortina,ca8271a-gpio" },
	{ }
};
MODULE_DEVICE_TABLE(of, saturn_gpio_match);

static struct platform_driver saturn_gpio_driver = {
	.probe	= saturn_gpio_probe,
	.driver	= {
		.name		= "gpio-cortina-saturn",
		.of_match_table	= saturn_gpio_match,
	},
};

/*
 * Registered before the devices of the device tree are created, like the pin
 * controller: a line that feeds an external watchdog is then taken over as
 * soon as its consumer is created, not when deferred probes are retried at
 * the end of the boot.
 */
static int __init saturn_gpio_init(void)
{
	return platform_driver_register(&saturn_gpio_driver);
}
arch_initcall(saturn_gpio_init);
