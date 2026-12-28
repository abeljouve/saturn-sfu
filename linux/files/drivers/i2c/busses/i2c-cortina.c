// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Cortina Access I2C master, as found on the CA8271x.
 *
 * The controller works one byte at a time. The control register takes a
 * combination of START, STOP, WRITE, READ and the acknowledge to send, and
 * its DONE bit rises when the byte is over; writing the bit back clears it.
 * The acknowledge register reports the bus level sampled during the ninth
 * clock, the bus busy state and arbitration loss.
 *
 * Register layout after the I2C driver of U-Boot for the related SoC
 * (drivers/i2c/i2c-cortina.c).
 */

#include <linux/bits.h>
#include <linux/clk.h>
#include <linux/delay.h>
#include <linux/i2c.h>
#include <linux/io.h>
#include <linux/iopoll.h>
#include <linux/module.h>
#include <linux/of.h>
#include <linux/platform_device.h>

#define CA_I2C_CFG		0x00
#define CA_I2C_CFG_CORE_EN	BIT(0)
#define CA_I2C_CFG_SOFT_RESET	BIT(1)
#define CA_I2C_CFG_PRER		GENMASK(31, 16)

#define CA_I2C_CTRL		0x04
#define CA_I2C_CTRL_DONE	BIT(0)
#define CA_I2C_CTRL_ACK_IN	BIT(3)	/* level to send after a read byte */
#define CA_I2C_CTRL_WRITE	BIT(4)
#define CA_I2C_CTRL_READ	BIT(5)
#define CA_I2C_CTRL_STOP	BIT(6)
#define CA_I2C_CTRL_START	BIT(7)

#define CA_I2C_TXR		0x08
#define CA_I2C_RXR		0x0c

#define CA_I2C_ACK		0x10
#define CA_I2C_ACK_AL		BIT(0)
#define CA_I2C_ACK_BUSY		BIT(1)
#define CA_I2C_ACK_OUT		BIT(2)	/* level sent by the slave: 1 = NAK */

#define CA_I2C_BYTE_TIMEOUT_US	10000
#define CA_I2C_BUSY_TIMEOUT_US	10000

struct ca_i2c {
	struct i2c_adapter adap;
	void __iomem *base;
	struct device *dev;
	unsigned long clk_rate;
	u32 bus_freq;
};

static void ca_i2c_init(struct ca_i2c *i2c)
{
	u32 cfg = readl(i2c->base + CA_I2C_CFG);
	u32 prer = i2c->clk_rate / (5 * i2c->bus_freq) - 1;

	cfg &= ~CA_I2C_CFG_CORE_EN;
	writel(cfg | CA_I2C_CFG_SOFT_RESET, i2c->base + CA_I2C_CFG);
	usleep_range(10000, 11000);
	cfg &= ~(CA_I2C_CFG_SOFT_RESET | CA_I2C_CFG_PRER);
	cfg |= (prer << 16) & CA_I2C_CFG_PRER;
	writel(cfg, i2c->base + CA_I2C_CFG);
	writel(cfg | CA_I2C_CFG_CORE_EN, i2c->base + CA_I2C_CFG);
}

/* Run one byte-level command and wait for it. */
static int ca_i2c_cmd(struct ca_i2c *i2c, u32 cmd)
{
	u32 ctrl;
	int ret;

	writel(cmd, i2c->base + CA_I2C_CTRL);
	ret = readl_poll_timeout(i2c->base + CA_I2C_CTRL, ctrl,
				 ctrl & CA_I2C_CTRL_DONE, 10,
				 CA_I2C_BYTE_TIMEOUT_US);
	if (ret)
		return ret;

	/* Clear DONE by writing it back. */
	writel(ctrl, i2c->base + CA_I2C_CTRL);
	return 0;
}

static int ca_i2c_send(struct ca_i2c *i2c, u8 byte, u32 flags)
{
	u32 ack;
	int ret;

	writel(byte, i2c->base + CA_I2C_TXR);
	ret = ca_i2c_cmd(i2c, CA_I2C_CTRL_WRITE | flags);
	if (ret)
		return ret;

	ack = readl(i2c->base + CA_I2C_ACK);
	if (ack & CA_I2C_ACK_AL)
		return -EAGAIN;
	if (ack & CA_I2C_ACK_OUT)
		return -ENXIO;

	return 0;
}

static int ca_i2c_wait_idle(struct ca_i2c *i2c)
{
	u32 ack;

	return readl_poll_timeout(i2c->base + CA_I2C_ACK, ack,
				  !(ack & CA_I2C_ACK_BUSY), 10,
				  CA_I2C_BUSY_TIMEOUT_US);
}

static int ca_i2c_xfer(struct i2c_adapter *adap, struct i2c_msg *msgs, int num)
{
	struct ca_i2c *i2c = i2c_get_adapdata(adap);
	bool stopped = false;
	int i, ret;
	u16 n;

	ret = ca_i2c_wait_idle(i2c);
	if (ret) {
		ca_i2c_init(i2c);
		return ret;
	}

	for (i = 0; i < num; i++) {
		struct i2c_msg *msg = &msgs[i];
		bool last_msg = i == num - 1;

		if (!msg->len) {
			ret = -EOPNOTSUPP;
			goto err;
		}

		ret = ca_i2c_send(i2c, i2c_8bit_addr_from_msg(msg),
				  CA_I2C_CTRL_START);
		if (ret)
			goto err;

		for (n = 0; n < msg->len; n++) {
			bool last_byte = n == msg->len - 1;
			u32 flags = last_byte && last_msg ? CA_I2C_CTRL_STOP : 0;

			if (msg->flags & I2C_M_RD) {
				if (last_byte)
					flags |= CA_I2C_CTRL_ACK_IN;
				ret = ca_i2c_cmd(i2c, CA_I2C_CTRL_READ | flags);
				if (ret)
					goto err;
				msg->buf[n] = readl(i2c->base + CA_I2C_RXR);
			} else {
				ret = ca_i2c_send(i2c, msg->buf[n], flags);
				if (ret) {
					stopped = flags & CA_I2C_CTRL_STOP;
					goto err;
				}
			}
		}
	}

	ret = ca_i2c_wait_idle(i2c);
	if (ret)
		ca_i2c_init(i2c);

	return ret ? ret : num;

err:
	/* Free the bus; reset the core if it does not come back. */
	if (!stopped)
		ca_i2c_cmd(i2c, CA_I2C_CTRL_STOP);
	if (ca_i2c_wait_idle(i2c))
		ca_i2c_init(i2c);

	return ret;
}

static u32 ca_i2c_func(struct i2c_adapter *adap)
{
	return I2C_FUNC_I2C | (I2C_FUNC_SMBUS_EMUL & ~I2C_FUNC_SMBUS_QUICK);
}

static const struct i2c_algorithm ca_i2c_algo = {
	.xfer = ca_i2c_xfer,
	.functionality = ca_i2c_func,
};

static int ca_i2c_probe(struct platform_device *pdev)
{
	struct ca_i2c *i2c;
	struct clk *clk;

	i2c = devm_kzalloc(&pdev->dev, sizeof(*i2c), GFP_KERNEL);
	if (!i2c)
		return -ENOMEM;

	i2c->dev = &pdev->dev;
	i2c->base = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(i2c->base))
		return PTR_ERR(i2c->base);

	clk = devm_clk_get_enabled(&pdev->dev, NULL);
	if (IS_ERR(clk))
		return dev_err_probe(&pdev->dev, PTR_ERR(clk), "no clock\n");
	i2c->clk_rate = clk_get_rate(clk);

	i2c->bus_freq = I2C_MAX_STANDARD_MODE_FREQ;
	of_property_read_u32(pdev->dev.of_node, "clock-frequency",
			     &i2c->bus_freq);
	if (!i2c->bus_freq || i2c->clk_rate < 5 * i2c->bus_freq)
		return dev_err_probe(&pdev->dev, -EINVAL,
				     "invalid bus frequency\n");

	ca_i2c_init(i2c);

	i2c->adap.owner = THIS_MODULE;
	i2c->adap.algo = &ca_i2c_algo;
	i2c->adap.dev.parent = &pdev->dev;
	i2c->adap.dev.of_node = pdev->dev.of_node;
	strscpy(i2c->adap.name, "Cortina Access I2C", sizeof(i2c->adap.name));
	i2c_set_adapdata(&i2c->adap, i2c);
	platform_set_drvdata(pdev, i2c);

	return devm_i2c_add_adapter(&pdev->dev, &i2c->adap);
}

static const struct of_device_id ca_i2c_of_match[] = {
	{ .compatible = "cortina,ca8271a-i2c" },
	{ /* sentinel */ }
};
MODULE_DEVICE_TABLE(of, ca_i2c_of_match);

static struct platform_driver ca_i2c_driver = {
	.probe = ca_i2c_probe,
	.driver = {
		.name = "i2c-cortina",
		.of_match_table = ca_i2c_of_match,
	},
};
module_platform_driver(ca_i2c_driver);

MODULE_DESCRIPTION("Cortina Access I2C master");
MODULE_LICENSE("GPL");
