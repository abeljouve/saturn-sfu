// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Second core of the Cortina Access Saturn SFU (CA8271A).
 *
 * The SoC has two Taroko cores. Their data caches are not coherent and
 * ll/sc is not atomic from one core to the other, so the second core cannot
 * run Linux beside the first: it runs a program of its own, which this
 * driver loads and starts as a remote processor.
 *
 * The second core reaches the bus through an address translation unit of
 * eight entries, each replacing the top 16 bits of the addresses it matches.
 * The driver maps the memory of the core, a region the board reserves, of
 * 2 MiB and aligned on 2 MiB, at the address 0 of the core (entry 6), and
 * sends the reset vector of the core to the start of that region (entry 7).
 * A program is an ELF file whose segments carry the addresses of the core,
 * 0 to 2 MiB; its first instruction, at address 0, is fetched from the reset
 * vector (0xbfc00000). Addresses the entries do not match reach the bus as
 * they are, the memory of Linux included.
 *
 * Two bits of the reset register of the SoC hold the core, a third one the
 * translation unit. The core is held again when it is stopped and when the
 * system shuts down: the reset register keeps its value through a warm
 * reset while the translation unit does not, and a core left running would
 * restart from the boot ROM beside the first one.
 */
#include <linux/io.h>
#include <linux/module.h>
#include <linux/of.h>
#include <linux/of_reserved_mem.h>
#include <linux/platform_device.h>
#include <linux/remoteproc.h>
#include <linux/reset.h>
#include <linux/sizes.h>

#include "remoteproc_internal.h"

#define ATU_COMMAND		0x0
#define ATU_COMPARE		0x4
#define ATU_MASK		0x8
#define ATU_OUTPUT		0xc
#define ATU_WRITE		BIT(31)
#define ATU_ENTRY(n)		((n) << 24)

/* Entries 0 to 4 as they come out of reset, then 7, then 6. */
#define ATU_ENABLE_RESET	0x9f
#define ATU_ENABLE_ALL		0xdf

#define ENTRY_MEMORY		6
#define ENTRY_RESET		7

/* Top 16 bits of the reset vector, and the masks of a 1 and a 2 MiB window. */
#define RESET_VECTOR_HI		0x1fc0
#define MASK_1M			0xfff0
#define MASK_2M			0xffe0

#define MEM_SIZE		SZ_2M

struct saturn_rproc {
	struct device *dev;
	void __iomem *atu;
	void __iomem *mem;
	phys_addr_t mem_phys;
	struct reset_control_bulk_data hold[2];
	struct reset_control *atu_reset;
};

static void saturn_atu_write(struct saturn_rproc *pe, unsigned int entry,
			     u32 compare, u32 mask, u32 output, u32 enable)
{
	writel(compare, pe->atu + ATU_COMPARE);
	writel(mask, pe->atu + ATU_MASK);
	writel(output, pe->atu + ATU_OUTPUT);
	writel(ATU_WRITE | ATU_ENTRY(entry) | enable, pe->atu + ATU_COMMAND);
}

static int saturn_rproc_start(struct rproc *rproc)
{
	struct saturn_rproc *pe = rproc->priv;
	u32 output = pe->mem_phys >> 16;
	int ret;

	ret = reset_control_deassert(pe->atu_reset);
	if (ret)
		return ret;

	/* The reset vector first: out of reset it points to the boot ROM. */
	saturn_atu_write(pe, ENTRY_RESET, RESET_VECTOR_HI, MASK_1M, output,
			 ATU_ENABLE_RESET);
	saturn_atu_write(pe, ENTRY_MEMORY, 0, MASK_2M, output, ATU_ENABLE_ALL);

	/* The program was written through an uncached mapping. */
	wmb();
	return reset_control_bulk_deassert(ARRAY_SIZE(pe->hold), pe->hold);
}

static int saturn_rproc_stop(struct rproc *rproc)
{
	struct saturn_rproc *pe = rproc->priv;

	return reset_control_bulk_assert(ARRAY_SIZE(pe->hold), pe->hold);
}

static void *saturn_rproc_da_to_va(struct rproc *rproc, u64 da, size_t len,
				   bool *is_iomem)
{
	struct saturn_rproc *pe = rproc->priv;

	if (da >= MEM_SIZE || len > MEM_SIZE - da)
		return NULL;
	if (is_iomem)
		*is_iomem = true;
	return (__force void *)(pe->mem + da);
}

static const struct rproc_ops saturn_rproc_ops = {
	.start		= saturn_rproc_start,
	.stop		= saturn_rproc_stop,
	.da_to_va	= saturn_rproc_da_to_va,
	.load		= rproc_elf_load_segments,
	.sanity_check	= rproc_elf_sanity_check,
	.get_boot_addr	= rproc_elf_get_boot_addr,
};

static int saturn_rproc_probe(struct platform_device *pdev)
{
	struct device *dev = &pdev->dev;
	struct reserved_mem *rmem;
	struct device_node *np;
	struct saturn_rproc *pe;
	struct resource *res;
	struct rproc *rproc;
	int ret;

	rproc = devm_rproc_alloc(dev, dev_name(dev), &saturn_rproc_ops,
				 "saturn-second-core.elf", sizeof(*pe));
	if (!rproc)
		return -ENOMEM;
	rproc->auto_boot = false;
	pe = rproc->priv;
	pe->dev = dev;

	pe->hold[0].id = "hold-a";
	pe->hold[1].id = "hold-b";
	ret = devm_reset_control_bulk_get_exclusive(dev, ARRAY_SIZE(pe->hold),
						    pe->hold);
	if (ret)
		return dev_err_probe(dev, ret, "no resets holding the core\n");
	pe->atu_reset = devm_reset_control_get_exclusive(dev, "atu");
	if (IS_ERR(pe->atu_reset))
		return dev_err_probe(dev, PTR_ERR(pe->atu_reset),
				     "no reset of the translation unit\n");
	/* Whatever ran before, the core starts held. */
	ret = reset_control_bulk_assert(ARRAY_SIZE(pe->hold), pe->hold);
	if (ret)
		return ret;

	/* The command words sit inside the SoC control block: not requested. */
	res = platform_get_resource(pdev, IORESOURCE_MEM, 0);
	if (!res)
		return -EINVAL;
	pe->atu = devm_ioremap(dev, res->start, resource_size(res));
	if (!pe->atu)
		return -ENOMEM;

	np = of_parse_phandle(dev->of_node, "memory-region", 0);
	if (!np)
		return dev_err_probe(dev, -EINVAL, "no memory-region\n");
	rmem = of_reserved_mem_lookup(np);
	of_node_put(np);
	if (!rmem)
		return dev_err_probe(dev, -EINVAL, "memory-region not reserved\n");
	if (rmem->size < MEM_SIZE || !IS_ALIGNED(rmem->base, MEM_SIZE))
		return dev_err_probe(dev, -EINVAL,
				     "memory-region %pa: 2 MiB aligned on 2 MiB needed\n",
				     &rmem->base);
	pe->mem_phys = rmem->base;
	pe->mem = devm_ioremap(dev, rmem->base, MEM_SIZE);
	if (!pe->mem)
		return -ENOMEM;

	platform_set_drvdata(pdev, rproc);
	ret = devm_rproc_add(dev, rproc);
	if (ret)
		return dev_err_probe(dev, ret, "not registered\n");

	dev_info(dev, "second core held, its memory at %pa\n", &pe->mem_phys);
	return 0;
}

/* Before a warm reset: see above. */
static void saturn_rproc_shutdown(struct platform_device *pdev)
{
	struct rproc *rproc = platform_get_drvdata(pdev);
	struct saturn_rproc *pe = rproc->priv;

	reset_control_bulk_assert(ARRAY_SIZE(pe->hold), pe->hold);
}

static const struct of_device_id saturn_rproc_match[] = {
	{ .compatible = "cortina,ca8271a-second-core" },
	{ }
};
MODULE_DEVICE_TABLE(of, saturn_rproc_match);

static struct platform_driver saturn_rproc_driver = {
	.probe		= saturn_rproc_probe,
	.shutdown	= saturn_rproc_shutdown,
	.driver		= {
		.name		= "saturn-second-core",
		.of_match_table	= saturn_rproc_match,
	},
};
module_platform_driver(saturn_rproc_driver);

MODULE_DESCRIPTION("Cortina Access Saturn SFU second core");
MODULE_LICENSE("GPL");
