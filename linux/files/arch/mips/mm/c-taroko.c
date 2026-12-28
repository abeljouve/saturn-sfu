// SPDX-License-Identifier: GPL-2.0
/*
 * Cache management for Realtek RLX528x "Taroko" cores.
 *
 * The core keeps the R3000 exception model and TLB but replaces the R3000
 * cache-isolation scheme with a cache controller reached through CP0 register
 * 20 (CCTL) for whole-cache operations, and the MIPS32 "cache" Hit operations
 * for ranges. The cache geometry is fixed (no Config register is implemented):
 * a 64 KiB instruction cache and a 32 KiB data cache, both with 32-byte lines.
 * A store-buffer drain is a read of an uncached location.
 *
 * Written from the register descriptions in the SoC documentation; the whole
 * cache operation sequence and the Hit opcodes follow the behaviour observed
 * in the vendor kernel and the published Realtek RLX cache code (GPL-2.0),
 * rewritten here.
 */
#include <linux/kernel.h>
#include <linux/sched.h>
#include <linux/mm.h>

#include <asm/page.h>
#include <asm/mmu_context.h>
#include <asm/io.h>
#include <asm/bootinfo.h>
#include <asm/cpu.h>
#include <asm/lexra.h>

/* Fixed geometry (the core has no Config1 to probe). */
#define TAROKO_ICACHE_SIZE	(64 * 1024)
#define TAROKO_DCACHE_SIZE	(32 * 1024)
#define TAROKO_CACHE_LINE	32

/* MIPS "cache" Hit operations used on this core. */
#define Hit_Invalidate_I	0x10
#define Hit_Invalidate_D	0x11
#define Hit_Writeback_Inv_D	0x15

#define cache_op(op, addr)						\
	__asm__ __volatile__(						\
	"	.set	push			\n"			\
	"	.set	noreorder		\n"			\
	"	.set	arch=r4000		\n"			\
	"	cache	%0, 0(%1)		\n"			\
	"	.set	pop			\n"			\
	: : "i" (op), "r" (addr))

/*
 * Drain the write buffer: an uncached read forces previously posted stores
 * out of the store buffer. The vendor kernel uses the same idiom instead of
 * "sync", which this core does not implement.
 */
static inline void taroko_wb_drain(void)
{
	(void)__raw_readl((const volatile void __iomem *)CKSEG1);
}

static inline void cctl(unsigned int op)
{
	__asm__ __volatile__(
	"	.set	push			\n"
	"	.set	noreorder		\n"
	"	mtc0	$0, $20			\n"
	"	nop				\n"
	"	mtc0	%0, $20			\n"
	"	nop				\n"
	"	.set	pop			\n"
	: : "r" (op));
}

static void taroko_flush_icache_range(unsigned long start, unsigned long end)
{
	unsigned long addr;

	start &= ~(TAROKO_CACHE_LINE - 1);
	end = (end + TAROKO_CACHE_LINE - 1) & ~(TAROKO_CACHE_LINE - 1);

	if (end - start >= TAROKO_ICACHE_SIZE) {
		cctl(CCTL_DCACHE_WBINV_ALL);
		cctl(CCTL_ICACHE_INV_ALL);
		taroko_wb_drain();
		return;
	}

	/* Push the just-written bytes out of D, then drop stale I lines. */
	for (addr = start; addr < end; addr += TAROKO_CACHE_LINE)
		cache_op(Hit_Writeback_Inv_D, addr);
	taroko_wb_drain();
	for (addr = start; addr < end; addr += TAROKO_CACHE_LINE)
		cache_op(Hit_Invalidate_I, addr);
}

static void taroko_flush_dcache_range(unsigned long start, unsigned long end)
{
	unsigned long addr;

	start &= ~(TAROKO_CACHE_LINE - 1);
	end = (end + TAROKO_CACHE_LINE - 1) & ~(TAROKO_CACHE_LINE - 1);

	if (end - start >= TAROKO_DCACHE_SIZE) {
		cctl(CCTL_DCACHE_WBINV_ALL);
		taroko_wb_drain();
		return;
	}

	for (addr = start; addr < end; addr += TAROKO_CACHE_LINE)
		cache_op(Hit_Writeback_Inv_D, addr);
	taroko_wb_drain();
}

static void taroko_flush_cache_all(void)
{
}

static void taroko___flush_cache_all(void)
{
	cctl(CCTL_DCACHE_WBINV_ALL);
	cctl(CCTL_ICACHE_INV_ALL);
	taroko_wb_drain();
}

static void taroko_flush_cache_mm(struct mm_struct *mm)
{
}

static void taroko_flush_cache_range(struct vm_area_struct *vma,
				     unsigned long start, unsigned long end)
{
}

static void taroko_flush_cache_page(struct vm_area_struct *vma,
				    unsigned long addr, unsigned long pfn)
{
	unsigned long kaddr = CKSEG0ADDR(pfn << PAGE_SHIFT);
	int exec = vma->vm_flags & VM_EXEC;
	struct mm_struct *mm = vma->vm_mm;
	pmd_t *pmdp;
	pte_t *ptep;

	if (cpu_context(smp_processor_id(), mm) == 0)
		return;

	pmdp = pmd_off(mm, addr);
	ptep = pte_offset_kernel(pmdp, addr);

	if (!(pte_val(*ptep) & _PAGE_PRESENT))
		return;

	taroko_flush_dcache_range(kaddr, kaddr + PAGE_SIZE);
	if (exec)
		taroko_flush_icache_range(kaddr, kaddr + PAGE_SIZE);
}

static void taroko_flush_data_cache_page(unsigned long addr)
{
	taroko_flush_dcache_range(addr, addr + PAGE_SIZE);
}

static void taroko_flush_kernel_vmap_range(unsigned long vaddr, int size)
{
	taroko_flush_dcache_range(vaddr, vaddr + size);
}

static void taroko_dma_cache_wback_inv(unsigned long start, unsigned long size)
{
	BUG_ON(size == 0);
	iob();
	taroko_flush_dcache_range(start, start + size);
}

void taroko_cache_init(void)
{
	extern void build_clear_page(void);
	extern void build_copy_page(void);

	flush_cache_all = taroko_flush_cache_all;
	__flush_cache_all = taroko___flush_cache_all;
	flush_cache_mm = taroko_flush_cache_mm;
	flush_cache_range = taroko_flush_cache_range;
	flush_cache_page = taroko_flush_cache_page;
	flush_icache_range = taroko_flush_icache_range;
	local_flush_icache_range = taroko_flush_icache_range;
	__flush_icache_user_range = taroko_flush_icache_range;
	__local_flush_icache_user_range = taroko_flush_icache_range;

	__flush_kernel_vmap_range = taroko_flush_kernel_vmap_range;

	flush_data_cache_page = taroko_flush_data_cache_page;

	_dma_cache_wback_inv = taroko_dma_cache_wback_inv;
	_dma_cache_wback = taroko_dma_cache_wback_inv;
	_dma_cache_inv = taroko_dma_cache_wback_inv;

	pr_info("Primary instruction cache %dkB, data cache %dkB, linesize %d bytes.\n",
		TAROKO_ICACHE_SIZE >> 10, TAROKO_DCACHE_SIZE >> 10,
		TAROKO_CACHE_LINE);

	build_clear_page();
	build_copy_page();
}
