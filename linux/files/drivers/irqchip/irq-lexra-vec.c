// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Lexra vectored interrupt controller (Realtek RLX528x "Taroko").
 *
 * Besides the eight MIPS interrupt lines of the CP0 Status and Cause
 * registers, Lexra cores have eight vectored interrupts, IP8 to IP15. They
 * are controlled through the extended coprocessor 0 register file:
 *
 *   ESTATUS  bits 16..23  enable mask (IM8..IM15)
 *   ECAUSE   bits 16..23  pending lines (IP8..IP15)
 *   INTVEC                base address of the vector table
 *
 * Vector n is entered at INTVEC + 8 * n, two instructions per vector. Every
 * slot holds the same jump to the common MIPS interrupt entry (the variant
 * that skips over the idle sequence when the core idles with "wait"), which
 * saves the context and calls plat_irq_dispatch(). The dispatcher
 * below serves the vectored lines from ECAUSE and ESTATUS, highest first,
 * then the regular CP0 lines.
 */

#include <linux/bitops.h>
#include <linux/init.h>
#include <linux/interrupt.h>
#include <linux/irq.h>
#include <linux/irqchip.h>
#include <linux/irqdomain.h>
#include <linux/of.h>
#include <linux/of_irq.h>

#include <asm/cacheflush.h>
#include <asm/idle.h>
#include <asm/irq.h>
#include <asm/irq_cpu.h>
#include <asm/lexra.h>
#include <asm/mipsregs.h>
#include <asm/setup.h>

#define LEXRA_NR_VEC		8
#define LEXRA_IP_SHIFT		16
#define LEXRA_IP_MASK		GENMASK(23, 16)

/* Two instructions per vector. */
static u32 lexra_vectors[LEXRA_NR_VEC * 2] __aligned(32);
static struct irq_domain *lexra_domain;

extern asmlinkage void handle_int(void);
extern asmlinkage void skipover_handle_int(void);

static void lexra_vec_mask(struct irq_data *d)
{
	unsigned long flags;

	local_irq_save(flags);
	write_lxc0(LXC0_ESTATUS, read_lxc0(LXC0_ESTATUS) &
				 ~BIT(d->hwirq + LEXRA_IP_SHIFT));
	local_irq_restore(flags);
}

static void lexra_vec_unmask(struct irq_data *d)
{
	unsigned long flags;

	local_irq_save(flags);
	write_lxc0(LXC0_ESTATUS, read_lxc0(LXC0_ESTATUS) |
				 BIT(d->hwirq + LEXRA_IP_SHIFT));
	local_irq_restore(flags);
}

static struct irq_chip lexra_vec_chip = {
	.name		= "lexra-vec",
	.irq_mask	= lexra_vec_mask,
	.irq_mask_ack	= lexra_vec_mask,
	.irq_unmask	= lexra_vec_unmask,
	.irq_disable	= lexra_vec_mask,
	.irq_enable	= lexra_vec_unmask,
};

static int lexra_vec_map(struct irq_domain *d, unsigned int irq,
			 irq_hw_number_t hw)
{
	irq_set_chip_and_handler(irq, &lexra_vec_chip, handle_level_irq);
	irq_set_probe(irq);
	return 0;
}

static const struct irq_domain_ops lexra_vec_domain_ops = {
	.map	= lexra_vec_map,
	.xlate	= irq_domain_xlate_onecell,
};

/*
 * Interrupt dispatch for the whole core. Overrides the weak version of the
 * CP0 interrupt controller driver, which only knows the eight CP0 lines.
 */
asmlinkage void plat_irq_dispatch(void)
{
	unsigned int pending, hw;
	bool handled = false;

	if (lexra_domain) {
		pending = read_lxc0(LXC0_ECAUSE) & read_lxc0(LXC0_ESTATUS) &
			  LEXRA_IP_MASK;
		while (pending) {
			hw = fls(pending) - 1;
			pending &= ~BIT(hw);
			do_domain_IRQ(lexra_domain, hw - LEXRA_IP_SHIFT);
			handled = true;
		}
	}

	pending = read_c0_cause() & read_c0_status() & ST0_IM;
	while (pending) {
		hw = fls(pending) - 1;
		pending &= ~BIT(hw);
		do_IRQ(MIPS_CPU_IRQ_BASE + hw - CAUSEB_IP);
		handled = true;
	}

	if (!handled)
		spurious_interrupt();
}

static int __init lexra_vec_of_init(struct device_node *node,
				    struct device_node *parent)
{
	unsigned long entry = using_skipover_handler() ?
			      (unsigned long)skipover_handle_int :
			      (unsigned long)handle_int;
	unsigned int i;

	lexra_domain = irq_domain_create_linear(of_fwnode_handle(node),
						LEXRA_NR_VEC,
						&lexra_vec_domain_ops, NULL);
	if (!lexra_domain)
		return -ENOMEM;

	/* j <interrupt entry> ; nop */
	for (i = 0; i < LEXRA_NR_VEC; i++) {
		lexra_vectors[2 * i] = 0x08000000 | ((entry >> 2) & 0x03ffffff);
		lexra_vectors[2 * i + 1] = 0;
	}
	flush_icache_range((unsigned long)lexra_vectors,
			   (unsigned long)lexra_vectors +
			   sizeof(lexra_vectors));

	/* Everything masked, then point the core at the table. */
	write_lxc0(LXC0_ESTATUS, read_lxc0(LXC0_ESTATUS) & ~LEXRA_IP_MASK);
	write_lxc0(LXC0_INTVEC, (unsigned long)lexra_vectors);

	pr_info("lexra-vec: %u vectored interrupts, table at %p\n",
		LEXRA_NR_VEC, lexra_vectors);
	return 0;
}
IRQCHIP_DECLARE(lexra_vec, "lexra,vectored-intc", lexra_vec_of_init);
