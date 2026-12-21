/* SPDX-License-Identifier: GPL-2.0-or-later */
/*
 * Load and self-check for the second core, loaded by the Linux driver of
 * the second core. It fills 16 KiB of its memory, through its data cache,
 * with a xorshift sequence, then forever computes a checksum of it with a
 * multiply-accumulate, and compares every pass with the first. Code and
 * buffer run through the caches, so that the work scales with the clock. It writes,
 * uncached, at offset 0x200 of its memory:
 *
 *   0x200  magic "BURN"
 *   0x204  processor ID of the core
 *   0x208  passes
 *   0x20c  passes whose checksum differs from the first
 *   0x210  Count at the end of the last pass
 *   0x214  checksum of the last pass that differed
 *   0x218  checksum of the first pass
 */
	.set	noreorder
	.set	noat

	.section .text.reset, "ax"
	.globl	_start
_start:
	/*
	 * Both caches hold unknown lines after reset: invalidate them, a 0 to
	 * 1 transition of a CCTL bit starting the operation (bit 0 data, bit
	 * 1 instructions), then go on cached, through KSEG0.
	 */
	mfc0	$8, $20
	nop
	ori	$8, $8, 3
	xori	$8, $8, 3
	mtc0	$8, $20
	nop
	nop
	ori	$9, $8, 3
	mtc0	$9, $20
	nop
	nop
	mtc0	$8, $20
	nop
	nop
	lui	$8, %hi(main)
	addiu	$8, $8, %lo(main)
	lui	$9, 0x2000
	subu	$8, $8, $9
	jr	$8
	nop

main:
	mtc0	$0, $13			/* Cause clear: Count runs */
	lui	$16, 0xa000		/* report, uncached */
	lui	$9, 0x4e52		/* "BURN", read as bytes */
	ori	$9, $9, 0x5542
	sw	$9, 0x200($16)
	mfc0	$10, $15
	nop
	sw	$10, 0x204($16)
	sw	$0, 0x208($16)
	sw	$0, 0x20c($16)
	sw	$0, 0x214($16)

	lui	$17, 0x8001		/* buffer, cached: 0x10000 to 0x13fff */
	lui	$13, 0x8001
	ori	$13, $13, 0x4000	/* end */
	lui	$11, 0x1234
	ori	$11, $11, 0x5678
	move	$12, $17
1:	sll	$14, $11, 13
	xor	$11, $11, $14
	srl	$14, $11, 17
	xor	$11, $11, $14
	sll	$14, $11, 5
	xor	$11, $11, $14
	sw	$11, 0($12)
	addiu	$12, $12, 4
	bne	$12, $13, 1b
	nop

	move	$18, $0			/* passes */
	move	$19, $0			/* differing passes */
	move	$20, $0			/* first checksum */
	move	$21, $0			/* first checksum taken */
pass:
	move	$12, $17
	move	$15, $0			/* sum */
	move	$24, $0			/* accumulated products */
2:	lw	$8, 0($12)
	addiu	$12, $12, 4
	sll	$9, $15, 5
	subu	$15, $9, $15
	addu	$15, $15, $8
	multu	$8, $8
	mflo	$9
	nop
	nop
	addu	$24, $24, $9
	bne	$12, $13, 2b
	nop
	xor	$15, $15, $24
	bnez	$21, 3f
	nop
	move	$20, $15
	addiu	$21, $0, 1
	sw	$20, 0x218($16)
	b	4f
	nop
3:	beq	$15, $20, 4f
	nop
	addiu	$19, $19, 1
	sw	$19, 0x20c($16)
	sw	$15, 0x214($16)
4:	addiu	$18, $18, 1
	sw	$18, 0x208($16)
	mfc0	$9, $9
	nop
	b	pass
	sw	$9, 0x210($16)
