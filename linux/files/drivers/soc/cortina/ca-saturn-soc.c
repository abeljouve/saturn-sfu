// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * SoC identification for the Cortina Access Saturn SFU (CA8271x).
 *
 * Minimal platform driver: maps the SoC control block and reports the chip
 * identification register (vendor and chip id). This is the C counterpart of
 * the Rust driver in ca_saturn_soc.rs; only one of them is built.
 */
#include <linux/io.h>
#include <linux/mod_devicetable.h>
#include <linux/platform_device.h>

#define SOC_JTAG_ID	0x00
#define  JTAG_VENDOR(x)	((x) & 0xfff)
#define  JTAG_CHIP(x)	(((x) >> 12) & 0xffff)

static int ca_saturn_soc_probe(struct platform_device *pdev)
{
	struct resource *res;
	void __iomem *base;
	u32 id;

	/*
	 * The control block is shared (syscon, reset controllers): map the
	 * identification register without claiming the region, otherwise the
	 * reset controllers fail to probe and the network port with them.
	 */
	res = platform_get_resource(pdev, IORESOURCE_MEM, 0);
	if (!res)
		return -EINVAL;
	base = devm_ioremap(&pdev->dev, res->start, SOC_JTAG_ID + 4);
	if (!base)
		return -ENOMEM;

	id = readl(base + SOC_JTAG_ID);
	dev_info(&pdev->dev,
		 "Cortina Access Saturn SFU: vendor 0x%03x, chip 0x%04x\n",
		 JTAG_VENDOR(id), JTAG_CHIP(id));

	return 0;
}

static const struct of_device_id ca_saturn_soc_match[] = {
	{ .compatible = "cortina,ca8271a-soc" },
	{ }
};
MODULE_DEVICE_TABLE(of, ca_saturn_soc_match);

static struct platform_driver ca_saturn_soc_driver = {
	.probe	= ca_saturn_soc_probe,
	.driver	= {
		.name		= "ca-saturn-soc",
		.of_match_table	= ca_saturn_soc_match,
	},
};
builtin_platform_driver(ca_saturn_soc_driver);
