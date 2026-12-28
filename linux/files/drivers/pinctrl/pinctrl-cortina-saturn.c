// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Pin multiplexing of the Cortina Access CA8271x ("Saturn SFU").
 *
 * The SoC control block holds two kinds of multiplexing controls:
 *
 * - one word per GPIO bank, four banks of 32 pins: each bit hands its pin to
 *   the GPIO controller or leaves it to its other function. The four words
 *   read zero at reset, and the GPIO controller comes out of reset with every
 *   line an input: until software says otherwise, no pin is a GPIO output;
 * - one word of function enables, each of which routes a peripheral to pins
 *   that are not identified, since no pin name table of this SoC is known.
 *   They appear here as functions whose group has no pin.
 *
 * Nothing is left to what a boot loader did: a board describes the function
 * of every pin it uses, and a line requested through gpiolib is handed to the
 * GPIO controller at that moment. The words found at probe are logged, which
 * is the cheapest way to learn what a boot chain leaves.
 *
 * Which value of a bank bit selects the GPIO controller is not settled by a
 * measurement. The name of the words in the register list of the SoC ("GPIO
 * enable"), the software in service on these boards, which sets the bit of
 * every line it requests as a GPIO, and a boot stage that sets the bit of the
 * one line it drives all say that a set bit selects the GPIO controller. A
 * boot loader written for a related SoC sets two such bits when it enables a
 * UART, which reads the other way. The default follows the first three;
 * "cortina,gpio-select-low" in the node selects the other sense.
 */

#include <linux/bits.h>
#include <linux/init.h>
#include <linux/io.h>
#include <linux/mod_devicetable.h>
#include <linux/of.h>
#include <linux/pinctrl/pinconf-generic.h>
#include <linux/pinctrl/pinctrl.h>
#include <linux/pinctrl/pinmux.h>
#include <linux/platform_device.h>
#include <linux/property.h>
#include <linux/seq_file.h>
#include <linux/spinlock.h>

#define SATURN_PIN_MUX		0x00	/* function enables */
#define SATURN_GPIO_MUX(bank)	(0x08 + 4 * (bank))

#define SATURN_NR_BANKS		4
#define SATURN_PINS_PER_BANK	32
#define SATURN_NR_PINS		(SATURN_NR_BANKS * SATURN_PINS_PER_BANK)

/* Functions of a GPIO-capable pin. */
enum {
	SATURN_FUNC_GPIO,
	SATURN_FUNC_ALT,
	SATURN_FUNC_FIRST_ENABLE,
};

/* A function enable: one bit of the function enable word. */
struct saturn_enable {
	const char *name;
	unsigned int bit;
};

static const struct saturn_enable saturn_enables[] = {
	/* Data lines 2 and 3 of the serial flash: four-wire accesses. */
	{ "sflash-quad", 24 },
	/*
	 * Dedicated power-down output towards an optical module. Which pin
	 * it drives is not known: no board file selects it.
	 */
	{ "optical-power-down", 14 },
};

#define SATURN_NR_FUNCS	(SATURN_FUNC_FIRST_ENABLE + ARRAY_SIZE(saturn_enables))
#define SATURN_NR_GROUPS	(SATURN_NR_PINS + ARRAY_SIZE(saturn_enables))

struct saturn_pinctrl {
	struct device *dev;
	void __iomem *base;
	spinlock_t lock;
	/* A cleared bank bit selects the GPIO controller. */
	bool gpio_select_low;
	struct pinctrl_desc desc;
	struct pinctrl_pin_desc pins[SATURN_NR_PINS];
	unsigned int pin_numbers[SATURN_NR_PINS];
	/* One group per pin, then one empty group per function enable. */
	const char *groups[SATURN_NR_GROUPS];
};

static void saturn_update(struct saturn_pinctrl *sp, unsigned int reg,
			  u32 mask, bool set)
{
	unsigned long flags;
	u32 val;

	spin_lock_irqsave(&sp->lock, flags);
	val = readl(sp->base + reg);
	if (set)
		val |= mask;
	else
		val &= ~mask;
	writel(val, sp->base + reg);
	spin_unlock_irqrestore(&sp->lock, flags);
}

/* Hands a pin to the GPIO controller, or back to its other function. */
static void saturn_pin_select(struct saturn_pinctrl *sp, unsigned int pin,
			      bool gpio)
{
	saturn_update(sp, SATURN_GPIO_MUX(pin / SATURN_PINS_PER_BANK),
		      BIT(pin % SATURN_PINS_PER_BANK),
		      gpio != sp->gpio_select_low);
}

static bool saturn_pin_is_gpio(struct saturn_pinctrl *sp, unsigned int pin)
{
	u32 val = readl(sp->base +
			SATURN_GPIO_MUX(pin / SATURN_PINS_PER_BANK));

	return !!(val & BIT(pin % SATURN_PINS_PER_BANK)) !=
	       sp->gpio_select_low;
}

static int saturn_get_groups_count(struct pinctrl_dev *pctldev)
{
	return SATURN_NR_GROUPS;
}

static const char *saturn_get_group_name(struct pinctrl_dev *pctldev,
					 unsigned int selector)
{
	struct saturn_pinctrl *sp = pinctrl_dev_get_drvdata(pctldev);

	return sp->groups[selector];
}

static int saturn_get_group_pins(struct pinctrl_dev *pctldev,
				 unsigned int selector,
				 const unsigned int **pins,
				 unsigned int *num_pins)
{
	struct saturn_pinctrl *sp = pinctrl_dev_get_drvdata(pctldev);

	if (selector < SATURN_NR_PINS) {
		*pins = &sp->pin_numbers[selector];
		*num_pins = 1;
	} else {
		*pins = NULL;
		*num_pins = 0;
	}
	return 0;
}

static void saturn_pin_dbg_show(struct pinctrl_dev *pctldev,
				struct seq_file *s, unsigned int offset)
{
	struct saturn_pinctrl *sp = pinctrl_dev_get_drvdata(pctldev);

	seq_puts(s, saturn_pin_is_gpio(sp, offset) ? "gpio" : "alt");
}

static const struct pinctrl_ops saturn_pinctrl_ops = {
	.get_groups_count	= saturn_get_groups_count,
	.get_group_name		= saturn_get_group_name,
	.get_group_pins		= saturn_get_group_pins,
	.pin_dbg_show		= saturn_pin_dbg_show,
	.dt_node_to_map		= pinconf_generic_dt_node_to_map_all,
	.dt_free_map		= pinconf_generic_dt_free_map,
};

static int saturn_get_functions_count(struct pinctrl_dev *pctldev)
{
	return SATURN_NR_FUNCS;
}

static const char *saturn_get_function_name(struct pinctrl_dev *pctldev,
					    unsigned int selector)
{
	switch (selector) {
	case SATURN_FUNC_GPIO:
		return "gpio";
	case SATURN_FUNC_ALT:
		return "alt";
	default:
		return saturn_enables[selector - SATURN_FUNC_FIRST_ENABLE].name;
	}
}

static int saturn_get_function_groups(struct pinctrl_dev *pctldev,
				      unsigned int selector,
				      const char * const **groups,
				      unsigned int *num_groups)
{
	struct saturn_pinctrl *sp = pinctrl_dev_get_drvdata(pctldev);

	if (selector < SATURN_FUNC_FIRST_ENABLE) {
		*groups = sp->groups;
		*num_groups = SATURN_NR_PINS;
	} else {
		*groups = &sp->groups[SATURN_NR_PINS + selector -
				      SATURN_FUNC_FIRST_ENABLE];
		*num_groups = 1;
	}
	return 0;
}

static int saturn_set_mux(struct pinctrl_dev *pctldev,
			  unsigned int func_selector,
			  unsigned int group_selector)
{
	struct saturn_pinctrl *sp = pinctrl_dev_get_drvdata(pctldev);
	unsigned int enable;

	if (func_selector < SATURN_FUNC_FIRST_ENABLE) {
		if (group_selector >= SATURN_NR_PINS)
			return -EINVAL;
		saturn_pin_select(sp, group_selector,
				  func_selector == SATURN_FUNC_GPIO);
		return 0;
	}

	enable = func_selector - SATURN_FUNC_FIRST_ENABLE;
	if (group_selector != SATURN_NR_PINS + enable)
		return -EINVAL;
	saturn_update(sp, SATURN_PIN_MUX, BIT(saturn_enables[enable].bit),
		      true);
	return 0;
}

static bool saturn_function_is_gpio(struct pinctrl_dev *pctldev,
				    unsigned int selector)
{
	return selector == SATURN_FUNC_GPIO;
}

static int saturn_gpio_request_enable(struct pinctrl_dev *pctldev,
				      struct pinctrl_gpio_range *range,
				      unsigned int offset)
{
	struct saturn_pinctrl *sp = pinctrl_dev_get_drvdata(pctldev);

	saturn_pin_select(sp, offset, true);
	return 0;
}

/*
 * A line that is released stays with the GPIO controller: handing it back to
 * a function nobody asked for could drive it.
 */
static const struct pinmux_ops saturn_pinmux_ops = {
	.get_functions_count	= saturn_get_functions_count,
	.get_function_name	= saturn_get_function_name,
	.get_function_groups	= saturn_get_function_groups,
	.function_is_gpio	= saturn_function_is_gpio,
	.set_mux		= saturn_set_mux,
	.gpio_request_enable	= saturn_gpio_request_enable,
};

static int saturn_pinctrl_probe(struct platform_device *pdev)
{
	struct device *dev = &pdev->dev;
	struct saturn_pinctrl *sp;
	struct pinctrl_dev *pctl;
	unsigned int i;

	sp = devm_kzalloc(dev, sizeof(*sp), GFP_KERNEL);
	if (!sp)
		return -ENOMEM;

	sp->dev = dev;
	sp->base = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(sp->base))
		return PTR_ERR(sp->base);
	spin_lock_init(&sp->lock);
	sp->gpio_select_low = device_property_read_bool(dev,
						"cortina,gpio-select-low");

	for (i = 0; i < SATURN_NR_PINS; i++) {
		const char *name = devm_kasprintf(dev, GFP_KERNEL, "gpio%u", i);

		if (!name)
			return -ENOMEM;
		sp->pins[i].number = i;
		sp->pins[i].name = name;
		sp->pin_numbers[i] = i;
		sp->groups[i] = name;
	}
	for (i = 0; i < ARRAY_SIZE(saturn_enables); i++)
		sp->groups[SATURN_NR_PINS + i] = saturn_enables[i].name;

	sp->desc.name = dev_name(dev);
	sp->desc.owner = THIS_MODULE;
	sp->desc.pins = sp->pins;
	sp->desc.npins = SATURN_NR_PINS;
	sp->desc.pctlops = &saturn_pinctrl_ops;
	sp->desc.pmxops = &saturn_pinmux_ops;

	dev_info(dev,
		 "as found: function enables %#010x, GPIO banks %#010x %#010x %#010x %#010x; a %s bit selects GPIO\n",
		 readl(sp->base + SATURN_PIN_MUX),
		 readl(sp->base + SATURN_GPIO_MUX(0)),
		 readl(sp->base + SATURN_GPIO_MUX(1)),
		 readl(sp->base + SATURN_GPIO_MUX(2)),
		 readl(sp->base + SATURN_GPIO_MUX(3)),
		 sp->gpio_select_low ? "cleared" : "set");

	pctl = devm_pinctrl_register(dev, &sp->desc, sp);
	if (IS_ERR(pctl))
		return dev_err_probe(dev, PTR_ERR(pctl),
				     "cannot register the pin controller\n");
	return 0;
}

static const struct of_device_id saturn_pinctrl_match[] = {
	{ .compatible = "cortina,ca8271a-pinctrl" },
	{ }
};

static struct platform_driver saturn_pinctrl_driver = {
	.probe	= saturn_pinctrl_probe,
	.driver	= {
		.name			= "pinctrl-cortina-saturn",
		.of_match_table		= saturn_pinctrl_match,
		.suppress_bind_attrs	= true,
	},
};

/* Before the GPIO controller and the watchdog that needs one of its lines. */
static int __init saturn_pinctrl_init(void)
{
	return platform_driver_register(&saturn_pinctrl_driver);
}
arch_initcall(saturn_pinctrl_init);
