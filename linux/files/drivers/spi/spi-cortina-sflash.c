// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Cortina Access serial flash controller, as found on the CA8271x where it
 * drives a serial NAND.
 *
 * The controller sends one flash command per access: an opcode, up to five
 * address bytes, dummy clocks and up to four data bytes, described by the
 * access and extended access registers. An access is started through the
 * start register and is over when the start bit reads back as zero. Longer
 * data phases keep the chip selected ("burst"): every further start moves
 * four more bytes through the data register until the burst is terminated.
 * Starts that send data in a burst carry a write flag.
 *
 * Only the spi-mem interface is provided; the controller cannot do plain SPI
 * transfers.
 *
 * Data lines 2 and 3 are not routed to the flash when the SoC leaves reset:
 * a function enable of the pin multiplexer does that. Four-wire accesses are
 * therefore only offered when the board describes a pin state for the
 * controller, which is where that function is selected; without one the
 * flash is driven on one or two lines, whatever the device node asks for.
 *
 * Register layout after the serial flash controller driver of U-Boot
 * (drivers/spi/ca_sflash.c).
 */

#include <linux/bitfield.h>
#include <linux/bits.h>
#include <linux/delay.h>
#include <linux/io.h>
#include <linux/iopoll.h>
#include <linux/ktime.h>
#include <linux/module.h>
#include <linux/of.h>
#include <linux/platform_device.h>
#include <linux/spi/spi.h>
#include <linux/spi/spi-mem.h>
#include <linux/unaligned.h>

#define SF_TYPE			0x0c
#define SF_TYPE_SERIAL_NAND	BIT(15)	/* flash pin select; type field 0 */

#define SF_START		0x10
#define SF_START_IND		BIT(1)
#define SF_START_WRITE		BIT(9)	/* data out, in a burst */

#define SF_ACCESS		0x30
#define SF_ACCESS_OPCODE	GENMASK(7, 0)
#define SF_ACCESS_CODE		GENMASK(11, 8)
#define SF_ACCESS_CODE_OPCODE	0x0
#define SF_ACCESS_CODE_EXTEND	0xf
#define SF_ACCESS_FORCE_TERM	BIT(12)
#define SF_ACCESS_FORCE_BURST	BIT(13)
#define SF_ACCESS_MIO_DATA	BIT(24)
#define SF_ACCESS_MIO_ADDR	BIT(25)
#define SF_ACCESS_MIO_CMD	BIT(26)
#define SF_ACCESS_MIO		GENMASK(31, 30)
#define SF_ACCESS_MIO_SINGLE	0
#define SF_ACCESS_MIO_DUAL	1
#define SF_ACCESS_MIO_QUAD	2

/* The three counts hold "number - 1"; all ones means none. */
#define SF_EXT_OPCODE		GENMASK(7, 0)
#define SF_EXT_DATA_CNT		GENMASK(20, 8)
#define SF_EXT_ADDR_CNT		GENMASK(23, 21)
#define SF_EXT_DUMMY_CNT	GENMASK(29, 24)
/*
 * Named as the enable of the direct read command in the register list of the
 * SoC. It is set on every access made through the start register, as the
 * U-Boot driver does; this driver makes no direct (memory-mapped) read.
 */
#define SF_EXT_DIRECT_RD_CMD_EN	BIT(31)
#define SF_EXT_ACCESS		0x34

#define SF_ADDRESS		0x38
#define SF_DATA			0x3c

#define SF_TIMING		0x40
#define SF_TIMING_DEFAULT	0x07010101

#define SF_MAX_ADDR_BYTES	5
#define SF_MAX_DUMMY_CLOCKS	64
#define SF_WORD			4
#define SF_BUSY_TIMEOUT_US	40000

struct ca_sflash {
	void __iomem *base;
	struct device *dev;
};

/*
 * The accessors of a kernel for a core with a write buffer read the memory
 * before every access, to empty that buffer. A page is 512 words of three
 * accesses each at least: in the data phase that read would double the cost
 * of all of them. The uncached accesses of the core reach the controller in
 * the order of the program, and nothing but the controller takes part in this
 * phase: no flush is needed there.
 */
static inline u32 ca_sflash_read(struct ca_sflash *sf, unsigned int reg)
{
	return le32_to_cpu(*(volatile __le32 __force *)(sf->base + reg));
}

static inline void ca_sflash_write(struct ca_sflash *sf, unsigned int reg,
				   u32 val)
{
	*(volatile __le32 __force *)(sf->base + reg) = cpu_to_le32(val);
}

/*
 * One start of the data phase. The controller is done within a few reads of
 * the start bit; past that many, wait for it with a timeout.
 */
#define SF_SPIN_READS		64

static inline int ca_sflash_go_data(struct ca_sflash *sf, u32 flags)
{
	unsigned int i;
	u32 val;

	ca_sflash_write(sf, SF_START, SF_START_IND | flags);
	for (i = 0; i < SF_SPIN_READS; i++)
		if (!(ca_sflash_read(sf, SF_START) & SF_START_IND))
			return 0;

	return readl_poll_timeout_atomic(sf->base + SF_START, val,
					 !(val & SF_START_IND), 0,
					 SF_BUSY_TIMEOUT_US);
}

static int ca_sflash_go(struct ca_sflash *sf, u32 flags)
{
	u32 val;
	int ret;

	writel(SF_START_IND | flags, sf->base + SF_START);
	ret = readl_poll_timeout_atomic(sf->base + SF_START, val,
					!(val & SF_START_IND), 0,
					SF_BUSY_TIMEOUT_US);

	return ret;
}

static unsigned int ca_sflash_dummy_clocks(const struct spi_mem_op *op)
{
	if (!op->dummy.nbytes)
		return 0;

	return op->dummy.nbytes * 8 / op->dummy.buswidth;
}

static bool ca_sflash_supports_op(struct spi_mem *mem,
				  const struct spi_mem_op *op)
{
	if (!spi_mem_default_supports_op(mem, op))
		return false;

	if (op->cmd.nbytes != 1 || op->cmd.buswidth != 1)
		return false;

	if (op->addr.nbytes > SF_MAX_ADDR_BYTES)
		return false;

	if (ca_sflash_dummy_clocks(op) > SF_MAX_DUMMY_CLOCKS)
		return false;

	/* A program burst moves whole words. */
	if (op->data.dir == SPI_MEM_DATA_OUT && op->data.nbytes > SF_WORD &&
	    op->data.nbytes % SF_WORD)
		return false;

	/* One line mode for the address and data phases of an access. */
	if (op->addr.nbytes && op->data.nbytes &&
	    op->addr.buswidth > 1 && op->addr.buswidth != op->data.buswidth)
		return false;

	return true;
}

static int ca_sflash_exec_op(struct spi_mem *mem, const struct spi_mem_op *op)
{
	struct ca_sflash *sf = spi_controller_get_devdata(mem->spi->controller);
	unsigned int addr_bytes = op->addr.nbytes;
	unsigned int dummy = ca_sflash_dummy_clocks(op);
	unsigned int len = op->data.nbytes;
	unsigned int width, chunk, i;
	bool burst = len > SF_WORD;
	u64 addr = op->addr.val;
	u32 access, ext, word;
	const u8 *out;
	u8 *in;
	int ret;

	/* A bare opcode: reset, write enable, write disable. */
	if (!addr_bytes && !dummy && !len) {
		writel(FIELD_PREP(SF_ACCESS_CODE, SF_ACCESS_CODE_OPCODE) |
		       FIELD_PREP(SF_ACCESS_OPCODE, op->cmd.opcode),
		       sf->base + SF_ACCESS);
		return ca_sflash_go(sf, 0);
	}

	/*
	 * Without an address, a leading dummy byte on a single line is sent
	 * as a zero address byte: same bits on the wire, and the form the
	 * controller is known to accept for the identification command.
	 */
	if (!addr_bytes && op->dummy.nbytes && op->dummy.buswidth == 1) {
		addr_bytes = 1;
		addr = 0;
		dummy -= 8;
	}

	access = FIELD_PREP(SF_ACCESS_CODE, SF_ACCESS_CODE_EXTEND);
	width = len ? op->data.buswidth : op->addr.buswidth;
	if (width == 4)
		access |= FIELD_PREP(SF_ACCESS_MIO, SF_ACCESS_MIO_QUAD);
	else if (width == 2)
		access |= FIELD_PREP(SF_ACCESS_MIO, SF_ACCESS_MIO_DUAL);
	if (len && op->data.buswidth > 1)
		access |= SF_ACCESS_MIO_DATA;
	if (addr_bytes && op->addr.buswidth > 1)
		access |= SF_ACCESS_MIO_ADDR;
	if (burst)
		access |= SF_ACCESS_FORCE_BURST;

	chunk = min_t(unsigned int, len, SF_WORD);
	ext = SF_EXT_DIRECT_RD_CMD_EN |
	      FIELD_PREP(SF_EXT_OPCODE, op->cmd.opcode) |
	      FIELD_PREP(SF_EXT_DUMMY_CNT, dummy - 1) |
	      FIELD_PREP(SF_EXT_ADDR_CNT, addr_bytes - 1) |
	      FIELD_PREP(SF_EXT_DATA_CNT, chunk - 1);

	writel(access, sf->base + SF_ACCESS);
	writel(ext, sf->base + SF_EXT_ACCESS);
	writel(lower_32_bits(addr), sf->base + SF_ADDRESS);

	if (!len) {
		ret = ca_sflash_go(sf, 0);
	} else if (op->data.dir == SPI_MEM_DATA_IN) {
		in = op->data.buf.in;
		do {
			ret = ca_sflash_go_data(sf, 0);
			if (ret)
				break;
			word = ca_sflash_read(sf, SF_DATA);
			chunk = min_t(unsigned int, len, SF_WORD);
			if (chunk == SF_WORD) {
				put_unaligned_le32(word, in);
				in += SF_WORD;
			} else {
				for (i = 0; i < chunk; i++)
					*in++ = word >> (8 * i);
			}
			len -= chunk;
		} while (len);
	} else {
		out = op->data.buf.out;
		do {
			chunk = min_t(unsigned int, len, SF_WORD);
			if (chunk == SF_WORD) {
				word = get_unaligned_le32(out);
				out += SF_WORD;
			} else {
				word = 0;
				for (i = 0; i < chunk; i++)
					word |= (u32)*out++ << (8 * i);
			}
			ca_sflash_write(sf, SF_DATA, word);
			ret = ca_sflash_go_data(sf, burst ? SF_START_WRITE : 0);
			if (ret)
				break;
			len -= chunk;
		} while (len);
	}

	if (ret)
		dev_err(sf->dev, "opcode %#x: access timeout\n", op->cmd.opcode);

	/* Release the chip select held by a burst. */
	if (burst)
		writel((access & ~SF_ACCESS_FORCE_BURST) | SF_ACCESS_FORCE_TERM,
		       sf->base + SF_ACCESS);

	return ret;
}

/*
 * A page load ends within 60 us, less than it takes to sleep and be woken
 * twice: look at the status without sleeping for that long, then leave the
 * rest, programs and erases, to a wait that sleeps.
 */
#define SF_POLL_BUSY_US		100

static int ca_sflash_status(struct spi_mem *mem, const struct spi_mem_op *op,
			    u16 *status)
{
	const u8 *b = op->data.buf.in;
	int ret;

	ret = ca_sflash_exec_op(mem, op);
	if (!ret)
		*status = op->data.nbytes > 1 ? b[0] << 8 | b[1] : b[0];

	return ret;
}

static int ca_sflash_poll_status(struct spi_mem *mem,
				 const struct spi_mem_op *op, u16 mask,
				 u16 match, unsigned long initial_delay_us,
				 unsigned long polling_delay_us,
				 unsigned long timeout_ms)
{
	ktime_t end = ktime_add_us(ktime_get(), SF_POLL_BUSY_US);
	int err, ret;
	u16 status;

	if (initial_delay_us < SF_POLL_BUSY_US) {
		do {
			ret = ca_sflash_status(mem, op, &status);
			if (ret || (status & mask) == match)
				return ret;
		} while (ktime_before(ktime_get(), end));
	} else {
		fsleep(initial_delay_us);
	}

	ret = read_poll_timeout(ca_sflash_status, err,
				err || (status & mask) == match,
				polling_delay_us, timeout_ms * USEC_PER_MSEC,
				false, mem, op, &status);

	return err ?: ret;
}

static const struct spi_controller_mem_ops ca_sflash_mem_ops = {
	.supports_op = ca_sflash_supports_op,
	.exec_op = ca_sflash_exec_op,
	.poll_status = ca_sflash_poll_status,
};

static int ca_sflash_probe(struct platform_device *pdev)
{
	struct spi_controller *ctlr;
	struct ca_sflash *sf;

	ctlr = devm_spi_alloc_host(&pdev->dev, sizeof(*sf));
	if (!ctlr)
		return -ENOMEM;

	sf = spi_controller_get_devdata(ctlr);
	sf->dev = &pdev->dev;
	sf->base = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(sf->base))
		return PTR_ERR(sf->base);

	writel(SF_TYPE_SERIAL_NAND, sf->base + SF_TYPE);
	writel(SF_TIMING_DEFAULT, sf->base + SF_TIMING);

	ctlr->dev.of_node = pdev->dev.of_node;
	ctlr->bus_num = -1;
	ctlr->num_chipselect = 1;
	ctlr->mode_bits = SPI_RX_DUAL | SPI_TX_DUAL;
	if (of_property_present(pdev->dev.of_node, "pinctrl-0"))
		ctlr->mode_bits |= SPI_RX_QUAD | SPI_TX_QUAD;
	else
		dev_info(&pdev->dev,
			 "no pin state: data lines 2 and 3 are not used\n");
	ctlr->mem_ops = &ca_sflash_mem_ops;

	return devm_spi_register_controller(&pdev->dev, ctlr);
}

static const struct of_device_id ca_sflash_of_match[] = {
	{ .compatible = "cortina,ca8271a-sflash" },
	{ /* sentinel */ }
};
MODULE_DEVICE_TABLE(of, ca_sflash_of_match);

static struct platform_driver ca_sflash_driver = {
	.probe = ca_sflash_probe,
	.driver = {
		.name = "cortina-sflash",
		.of_match_table = ca_sflash_of_match,
	},
};
module_platform_driver(ca_sflash_driver);

MODULE_DESCRIPTION("Cortina Access serial flash controller (spi-mem)");
MODULE_LICENSE("GPL");
