/* SPDX-License-Identifier: GPL-2.0-or-later */
/*
 * Heartbeat of the second core, loaded and started by the Linux driver of
 * the second core. It runs uncached from its memory, which it sees at
 * address 0, and writes four words that the first core can read at the same
 * offsets of the region the board reserves for it:
 *
 *   0x100  magic "HB2C"
 *   0x104  processor ID of the core
 *   0x108  turns of the loop
 *   0x10c  Count, at the rate of the core
 */
	.set	noreorder
	.set	noat

	.section .text.reset, "ax"
	.globl	_start
_start:
	/* Fetched through the reset vector: go on at the linked address. */
	lui	$8, %hi(main)
	addiu	$8, $8, %lo(main)
	jr	$8
	nop

main:
	mtc0	$0, $13			/* Cause clear: Count runs */
	lui	$8, 0xa000		/* the memory of the core, uncached */
	lui	$9, 0x4332		/* "HB2C", read as bytes */
	ori	$9, $9, 0x4248
	sw	$9, 0x100($8)
	mfc0	$10, $15		/* PRId */
	nop
	sw	$10, 0x104($8)
	move	$11, $0
1:	addiu	$11, $11, 1
	sw	$11, 0x108($8)
	mfc0	$12, $9			/* Count */
	nop
	b	1b
	sw	$12, 0x10c($8)
