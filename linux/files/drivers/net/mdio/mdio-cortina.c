// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Cortina Access CA8271x MDIO bus.
 *
 * Two access paths share one bus. The gigabit PHYs built into the SoC
 * (addresses 1 to 4) have their registers mapped in memory: register r of
 * the PHY at address a is the 32-bit word at 0x80 * a + 4 * r of the PHY
 * window. Every other address goes through the MDIO master of the
 * peripheral block.
 *
 * After the MDIO part of the Cortina Access network driver of U-Boot
 * (drivers/net/cortina_ni.c).
 */

#include <linux/bitfield.h>
#include <linux/bits.h>
#include <linux/delay.h>
#include <linux/io.h>
#include <linux/iopoll.h>
#include <linux/module.h>
#include <linux/of.h>
#include <linux/of_mdio.h>
#include <linux/phy.h>
#include <linux/platform_device.h>

#define CA_MDIO_CFG		0x00
/*
 * MDC is the peripheral clock divided by 2 * (prescale + 1). The field
 * holds 0x1000 at reset, a few kilohertz: it is replaced, not added to.
 */
#define CA_MDIO_CFG_PRESCALE	GENMASK(31, 16)
/* 1.5 MHz from the 125 MHz peripheral clock. */
#define CA_MDIO_PRESCALE	0x28
#define CA_MDIO_ADDR		0x04
#define CA_MDIO_ADDR_READ	BIT(15)
#define CA_MDIO_WRDATA		0x08
#define CA_MDIO_RDDATA		0x0c
#define CA_MDIO_CTRL		0x10
#define CA_MDIO_CTRL_DONE	BIT(0)
#define CA_MDIO_CTRL_START	BIT(7)

#define CA_GPHY_FIRST		1
#define CA_GPHY_LAST		4
#define CA_GPHY_STRIDE		0x80

struct ca_mdio {
	void __iomem *base;	/* MDIO master */
	void __iomem *gphy;	/* window of the built-in PHYs, may be NULL */
};

static bool ca_mdio_is_gphy(struct ca_mdio *priv, int addr)
{
	return priv->gphy && addr >= CA_GPHY_FIRST && addr <= CA_GPHY_LAST;
}

static int ca_mdio_run(struct ca_mdio *priv, int addr, int regnum, u32 flags)
{
	u32 ctrl;
	int ret;

	/*
	 * The upper fields of the address word select the frame format;
	 * zero is a direct (clause 22) access.
	 */
	writel((addr & 0x1f) | ((regnum & 0x1f) << 8) | flags,
	       priv->base + CA_MDIO_ADDR);
	writel(CA_MDIO_CTRL_START, priv->base + CA_MDIO_CTRL);
	ret = readl_poll_timeout(priv->base + CA_MDIO_CTRL, ctrl,
				 ctrl & CA_MDIO_CTRL_DONE, 10, 10000);
	if (ret)
		return ret;

	/* Acknowledge the done bit by writing it back. */
	writel(ctrl, priv->base + CA_MDIO_CTRL);
	return 0;
}

static int ca_mdio_read(struct mii_bus *bus, int addr, int regnum)
{
	struct ca_mdio *priv = bus->priv;
	int ret;

	if (ca_mdio_is_gphy(priv, addr))
		return readl(priv->gphy + CA_GPHY_STRIDE * addr + 4 * regnum) &
		       0xffff;

	ret = ca_mdio_run(priv, addr, regnum, CA_MDIO_ADDR_READ);
	if (ret)
		return ret;

	return readl(priv->base + CA_MDIO_RDDATA) & 0xffff;
}

static int ca_mdio_write(struct mii_bus *bus, int addr, int regnum, u16 val)
{
	struct ca_mdio *priv = bus->priv;

	if (ca_mdio_is_gphy(priv, addr)) {
		writel(val, priv->gphy + CA_GPHY_STRIDE * addr + 4 * regnum);
		/* The PHY needs time to take a mapped write. */
		usleep_range(1000, 1100);
		return 0;
	}

	writel(val, priv->base + CA_MDIO_WRDATA);
	return ca_mdio_run(priv, addr, regnum, 0);
}

static int ca_mdio_probe(struct platform_device *pdev)
{
	struct ca_mdio *priv;
	struct mii_bus *bus;
	struct resource *res;
	u32 cfg;

	bus = devm_mdiobus_alloc_size(&pdev->dev, sizeof(*priv));
	if (!bus)
		return -ENOMEM;

	priv = bus->priv;
	priv->base = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(priv->base))
		return PTR_ERR(priv->base);

	res = platform_get_resource(pdev, IORESOURCE_MEM, 1);
	if (res) {
		priv->gphy = devm_ioremap(&pdev->dev, res->start,
					  resource_size(res));
		if (!priv->gphy)
			return -ENOMEM;
	}

	cfg = readl(priv->base + CA_MDIO_CFG) & ~CA_MDIO_CFG_PRESCALE;
	writel(cfg | FIELD_PREP(CA_MDIO_CFG_PRESCALE, CA_MDIO_PRESCALE),
	       priv->base + CA_MDIO_CFG);

	bus->name = "Cortina Access MDIO";
	bus->read = ca_mdio_read;
	bus->write = ca_mdio_write;
	bus->parent = &pdev->dev;
	snprintf(bus->id, MII_BUS_ID_SIZE, "%s", dev_name(&pdev->dev));

	return devm_of_mdiobus_register(&pdev->dev, bus, pdev->dev.of_node);
}

static const struct of_device_id ca_mdio_of_match[] = {
	{ .compatible = "cortina,ca8271a-mdio" },
	{ /* sentinel */ }
};
MODULE_DEVICE_TABLE(of, ca_mdio_of_match);

static struct platform_driver ca_mdio_driver = {
	.probe = ca_mdio_probe,
	.driver = {
		.name = "mdio-cortina",
		.of_match_table = ca_mdio_of_match,
	},
};
module_platform_driver(ca_mdio_driver);

MODULE_DESCRIPTION("Cortina Access CA8271x MDIO bus");
MODULE_LICENSE("GPL");
