// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Serial driver for the Cortina Access Saturn SFU (CA8271x) UART.
 *
 * This is not an 8250. The register layout (CFG, flow control, sampling
 * point, separate TX/RX data words, a status word and write-1-to-clear
 * interrupt registers) is taken from the SoC register descriptions; the
 * behaviour follows the upstream U-Boot cortina serial driver (GPL-2.0),
 * rewritten here for the Linux serial core.
 */
#include <linux/clk.h>
#include <linux/console.h>
#include <linux/io.h>
#include <linux/module.h>
#include <linux/of.h>
#include <linux/platform_device.h>
#include <linux/serial.h>
#include <linux/serial_core.h>
#include <linux/tty.h>
#include <linux/tty_flip.h>

#define DRIVER_NAME		"cortina-saturn-uart"
#define SATURN_UART_NR		2

/* Register offsets. */
#define UART_CFG		0x00
#define  CFG_CHAR_LEN_8		0x3
#define  CFG_TX_EN		BIT(5)
#define  CFG_RX_EN		BIT(6)
#define  CFG_EN			BIT(7)
#define  CFG_BAUD_SHIFT		8
#define UART_FC			0x04
#define UART_RX_SAMPLE		0x08
#define UART_TX_DATA		0x10
#define UART_RX_DATA		0x14
#define UART_INFO		0x18
#define  INFO_RX_FIFO_EMPTY	BIT(1)
#define  INFO_TX_FIFO_FULL	BIT(2)
#define  INFO_TX_FIFO_EMPTY	BIT(3)
#define UART_INT_EN0		0x1c
#define UART_INT0		0x24
#define  INT0_TX_EMPTY		BIT(5)
#define  INT0_RX_NON_EMPTY	BIT(6)

static struct uart_port saturn_ports[SATURN_UART_NR];

static inline u32 saturn_rd(struct uart_port *port, unsigned int off)
{
	return readl(port->membase + off);
}

static inline void saturn_wr(struct uart_port *port, unsigned int off, u32 val)
{
	writel(val, port->membase + off);
}

static unsigned int saturn_tx_empty(struct uart_port *port)
{
	return (saturn_rd(port, UART_INFO) & INFO_TX_FIFO_EMPTY) ? TIOCSER_TEMT : 0;
}

static void saturn_set_mctrl(struct uart_port *port, unsigned int mctrl) { }

static unsigned int saturn_get_mctrl(struct uart_port *port)
{
	return TIOCM_CAR | TIOCM_DSR | TIOCM_CTS;
}

static void saturn_stop_tx(struct uart_port *port)
{
	u32 ie = saturn_rd(port, UART_INT_EN0);

	saturn_wr(port, UART_INT_EN0, ie & ~INT0_TX_EMPTY);
}

static void saturn_tx_chars(struct uart_port *port)
{
	u8 ch;

	uart_port_tx(port, ch,
		     !(saturn_rd(port, UART_INFO) & INFO_TX_FIFO_FULL),
		     saturn_wr(port, UART_TX_DATA, ch));
}

/*
 * The transmit interrupt is raised when the FIFO drains, not while it is
 * empty: enabling it with an idle transmitter raises nothing. Starting a
 * transmission therefore fills the FIFO here, and the interrupt takes over
 * from the next drain on.
 */
static void saturn_start_tx(struct uart_port *port)
{
	u32 ie = saturn_rd(port, UART_INT_EN0);

	saturn_wr(port, UART_INT_EN0, ie | INT0_TX_EMPTY);
	if (saturn_rd(port, UART_INFO) & INFO_TX_FIFO_EMPTY)
		saturn_tx_chars(port);
}

static void saturn_stop_rx(struct uart_port *port)
{
	u32 ie = saturn_rd(port, UART_INT_EN0);

	saturn_wr(port, UART_INT_EN0, ie & ~INT0_RX_NON_EMPTY);
}

static void saturn_rx_chars(struct uart_port *port)
{
	while (!(saturn_rd(port, UART_INFO) & INFO_RX_FIFO_EMPTY)) {
		u8 ch = saturn_rd(port, UART_RX_DATA) & 0xff;

		port->icount.rx++;
		if (!uart_handle_sysrq_char(port, ch))
			uart_insert_char(port, 0, 0, ch, TTY_NORMAL);
	}
	tty_flip_buffer_push(&port->state->port);
}

static irqreturn_t saturn_interrupt(int irq, void *dev_id)
{
	struct uart_port *port = dev_id;
	u32 status;

	uart_port_lock(port);
	status = saturn_rd(port, UART_INT0);
	saturn_wr(port, UART_INT0, status);	/* write 1 to clear */

	/*
	 * Both directions are served from the state of the FIFOs, whatever
	 * the latched causes say: a cause cleared above may belong to data
	 * that arrived since, and would not be raised again.
	 */
	if (!(saturn_rd(port, UART_INFO) & INFO_RX_FIFO_EMPTY))
		saturn_rx_chars(port);
	if (saturn_rd(port, UART_INT_EN0) & INT0_TX_EMPTY)
		saturn_tx_chars(port);
	uart_port_unlock(port);

	return IRQ_RETVAL(status);
}

static int saturn_startup(struct uart_port *port)
{
	int ret;

	ret = request_irq(port->irq, saturn_interrupt, 0, DRIVER_NAME, port);
	if (ret)
		return ret;

	saturn_wr(port, UART_INT0, 0xff);
	saturn_wr(port, UART_INT_EN0, INT0_RX_NON_EMPTY);
	return 0;
}

static void saturn_shutdown(struct uart_port *port)
{
	saturn_wr(port, UART_INT_EN0, 0);
	free_irq(port->irq, port);
}

static void saturn_set_termios(struct uart_port *port, struct ktermios *termios,
			       const struct ktermios *old)
{
	unsigned int baud, baud_count;
	unsigned long flags;

	baud = uart_get_baud_rate(port, termios, old, 0, port->uartclk / 16);
	baud_count = DIV_ROUND_CLOSEST(port->uartclk, baud);

	uart_port_lock_irqsave(port, &flags);
	uart_update_timeout(port, termios->c_cflag, baud);

	saturn_wr(port, UART_CFG, (baud_count << CFG_BAUD_SHIFT) |
		  CFG_EN | CFG_RX_EN | CFG_TX_EN | CFG_CHAR_LEN_8);
	saturn_wr(port, UART_RX_SAMPLE, max(baud_count / 2, 7u));
	uart_port_unlock_irqrestore(port, flags);
}

static const char *saturn_type(struct uart_port *port)
{
	return "cortina-saturn";
}

static int saturn_request_port(struct uart_port *port) { return 0; }
static void saturn_release_port(struct uart_port *port) { }
static void saturn_config_port(struct uart_port *port, int flags)
{
	if (flags & UART_CONFIG_TYPE)
		port->type = PORT_GENERIC;
}

#ifdef CONFIG_CONSOLE_POLL
static int saturn_poll_get_char(struct uart_port *port)
{
	if (saturn_rd(port, UART_INFO) & INFO_RX_FIFO_EMPTY)
		return NO_POLL_CHAR;
	return saturn_rd(port, UART_RX_DATA) & 0xff;
}

static void saturn_poll_put_char(struct uart_port *port, unsigned char c)
{
	while (saturn_rd(port, UART_INFO) & INFO_TX_FIFO_FULL)
		cpu_relax();
	saturn_wr(port, UART_TX_DATA, c);
}
#endif

static const struct uart_ops saturn_uart_ops = {
	.tx_empty	= saturn_tx_empty,
	.set_mctrl	= saturn_set_mctrl,
	.get_mctrl	= saturn_get_mctrl,
	.stop_tx	= saturn_stop_tx,
	.start_tx	= saturn_start_tx,
	.stop_rx	= saturn_stop_rx,
	.startup	= saturn_startup,
	.shutdown	= saturn_shutdown,
	.set_termios	= saturn_set_termios,
	.type		= saturn_type,
	.request_port	= saturn_request_port,
	.release_port	= saturn_release_port,
	.config_port	= saturn_config_port,
#ifdef CONFIG_CONSOLE_POLL
	.poll_get_char	= saturn_poll_get_char,
	.poll_put_char	= saturn_poll_put_char,
#endif
};

#ifdef CONFIG_SERIAL_CORTINA_SATURN_CONSOLE
static void saturn_console_putchar(struct uart_port *port, unsigned char ch)
{
	while (saturn_rd(port, UART_INFO) & INFO_TX_FIFO_FULL)
		cpu_relax();
	saturn_wr(port, UART_TX_DATA, ch);
}

static void saturn_console_write(struct console *co, const char *s,
				 unsigned int count)
{
	struct uart_port *port = &saturn_ports[co->index];

	uart_console_write(port, s, count, saturn_console_putchar);
}

static int saturn_console_setup(struct console *co, char *options)
{
	struct uart_port *port;
	int baud = 115200, bits = 8, parity = 'n', flow = 'n';

	if (co->index < 0 || co->index >= SATURN_UART_NR)
		return -EINVAL;

	port = &saturn_ports[co->index];
	if (!port->membase)
		return -ENODEV;

	if (options)
		uart_parse_options(options, &baud, &parity, &bits, &flow);

	return uart_set_options(port, co, baud, parity, bits, flow);
}

static struct uart_driver saturn_uart_driver;

static struct console saturn_console = {
	.name	= "ttyS",
	.write	= saturn_console_write,
	.device	= uart_console_device,
	.setup	= saturn_console_setup,
	.flags	= CON_PRINTBUFFER,
	.index	= -1,
	.data	= &saturn_uart_driver,
};
#define SATURN_CONSOLE	(&saturn_console)
#else
#define SATURN_CONSOLE	NULL
#endif

static struct uart_driver saturn_uart_driver = {
	.owner		= THIS_MODULE,
	.driver_name	= DRIVER_NAME,
	.dev_name	= "ttyS",
	.nr		= SATURN_UART_NR,
	.cons		= SATURN_CONSOLE,
};

static int saturn_uart_probe(struct platform_device *pdev)
{
	struct uart_port *port;
	struct resource *res;
	struct clk *clk;
	int irq, id;

	id = of_alias_get_id(pdev->dev.of_node, "serial");
	if (id < 0)
		id = 0;
	if (id >= SATURN_UART_NR)
		return -EINVAL;

	port = &saturn_ports[id];
	if (port->membase)
		return -EBUSY;

	port->membase = devm_platform_get_and_ioremap_resource(pdev, 0, &res);
	if (IS_ERR(port->membase))
		return PTR_ERR(port->membase);

	irq = platform_get_irq(pdev, 0);
	if (irq < 0)
		return irq;

	clk = devm_clk_get_optional_enabled(&pdev->dev, NULL);
	if (IS_ERR(clk))
		return PTR_ERR(clk);

	port->uartclk = clk ? clk_get_rate(clk) : 125000000;
	port->mapbase	= res->start;
	port->irq	= irq;
	port->iotype	= UPIO_MEM;
	port->flags	= UPF_BOOT_AUTOCONF;
	port->ops	= &saturn_uart_ops;
	port->dev	= &pdev->dev;
	port->fifosize	= 16;
	port->line	= id;
	port->type	= PORT_GENERIC;

	platform_set_drvdata(pdev, port);
	return uart_add_one_port(&saturn_uart_driver, port);
}

static void saturn_uart_remove(struct platform_device *pdev)
{
	struct uart_port *port = platform_get_drvdata(pdev);

	uart_remove_one_port(&saturn_uart_driver, port);
	port->membase = NULL;
}

static const struct of_device_id saturn_uart_match[] = {
	{ .compatible = "cortina,saturn-uart" },
	{ }
};
MODULE_DEVICE_TABLE(of, saturn_uart_match);

static struct platform_driver saturn_uart_platform_driver = {
	.probe	= saturn_uart_probe,
	.remove	= saturn_uart_remove,
	.driver	= {
		.name		= DRIVER_NAME,
		.of_match_table	= saturn_uart_match,
	},
};

static int __init saturn_uart_init(void)
{
	int ret;

	ret = uart_register_driver(&saturn_uart_driver);
	if (ret)
		return ret;

	ret = platform_driver_register(&saturn_uart_platform_driver);
	if (ret)
		uart_unregister_driver(&saturn_uart_driver);

	return ret;
}

static void __exit saturn_uart_exit(void)
{
	platform_driver_unregister(&saturn_uart_platform_driver);
	uart_unregister_driver(&saturn_uart_driver);
}

module_init(saturn_uart_init);
module_exit(saturn_uart_exit);

#ifdef CONFIG_SERIAL_EARLYCON
static void saturn_early_putc(struct uart_port *port, unsigned char ch)
{
	while (readl(port->membase + UART_INFO) & INFO_TX_FIFO_FULL)
		cpu_relax();
	writel(ch, port->membase + UART_TX_DATA);
}

static void saturn_early_write(struct console *con, const char *s, unsigned n)
{
	struct earlycon_device *dev = con->data;

	uart_console_write(&dev->port, s, n, saturn_early_putc);
}

static int __init saturn_early_setup(struct earlycon_device *dev,
				     const char *opt)
{
	if (!dev->port.membase)
		return -ENODEV;

	dev->con->write = saturn_early_write;
	return 0;
}
OF_EARLYCON_DECLARE(saturn, "cortina,saturn-uart", saturn_early_setup);
#endif

MODULE_DESCRIPTION("Cortina Access Saturn SFU UART driver");
MODULE_LICENSE("GPL");
