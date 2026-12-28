/* SPDX-License-Identifier: GPL-2.0 */
/*
 * Accessors for the Lexra/RLX extended coprocessor 0 registers found on
 * Realtek RLX528x "Taroko" cores.
 *
 * These cores add a second coprocessor 0 register file, read with mflxc0
 * (COP0 rs = 3) and written with mtlxc0 (COP0 rs = 7). Binutils does not know
 * the mnemonics, so the instructions are emitted as .word. The encoding is
 * COP0 | rs | rt | rd : mflxc0 $rt,$rd = 0x40600000 | rt<<16 | rd<<11, and
 * mtlxc0 $rt,$rd = 0x40e00000 | rt<<16 | rd<<11. The fixed assembler temporary
 * ($1) carries the value, so rd must be a compile-time constant.
 *
 * Register numbers come from the register descriptions, not from vendor code.
 */
#ifndef _ASM_LEXRA_H
#define _ASM_LEXRA_H

/* Extended CP0 register numbers. */
#define LXC0_ESTATUS		0	/* vectored interrupt masks (IM8..15) */
#define LXC0_ECAUSE		1	/* vectored interrupt pending (IP8..15) */
#define LXC0_INTVEC		2	/* base of the vector stub table */
#define LXC0_CVSTAG		3
#define LXC0_BPCTL		4
#define LXC0_WMPCTL		5
#define LXC0_WMPSTATUS		6
#define LXC0_WMPVADDR		7
#define LXC0_TLPTR		8	/* user thread pointer (TLS) */
#define LXC0_WMPEXTRAMASK	19

/* CCTL is a plain CP0 register (number 20), not part of the extended file. */
#define TAROKO_CCTL		$20
#define CCTL_DCACHE_WBINV_ALL	0x200	/* writeback + invalidate all of D */
#define CCTL_ICACHE_INV_ALL	0x002	/* invalidate all of I */

#ifndef __ASSEMBLY__

#define __read_lxc0(rd)							\
({									\
	unsigned int __res;						\
	__asm__ __volatile__(						\
	"	.set	push			\n"			\
	"	.set	noat			\n"			\
	"	.word	0x40600000 | (1 << 16) | ((" #rd ") << 11)\n"	\
	"	move	%0, $1			\n"			\
	"	.set	pop			\n"			\
	: "=r" (__res));						\
	__res;								\
})

#define __write_lxc0(rd, val)						\
do {									\
	unsigned int __val = (val);					\
	__asm__ __volatile__(						\
	"	.set	push			\n"			\
	"	.set	noat			\n"			\
	"	move	$1, %0			\n"			\
	"	.word	0x40e00000 | (1 << 16) | ((" #rd ") << 11)\n"	\
	"	.set	pop			\n"			\
	: : "r" (__val));						\
} while (0)

/* Expand the register number before it is turned into a string. */
#define read_lxc0(rd)		__read_lxc0(rd)
#define write_lxc0(rd, val)	__write_lxc0(rd, val)

/*
 * TLPTR holds the user thread pointer. User mode reads it directly with
 * mflxc0, so it has to follow set_thread_area() and every context switch.
 */
#ifdef CONFIG_CPU_TAROKO
#define write_lxc0_tlptr(val)	write_lxc0(LXC0_TLPTR, val)
#else
#define write_lxc0_tlptr(val)	do { (void)(val); } while (0)
#endif

#endif /* __ASSEMBLY__ */
#endif /* _ASM_LEXRA_H */
