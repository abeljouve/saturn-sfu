/* SPDX-License-Identifier: GPL-2.0-or-later */
/*
 * Linked in KSEG1 at the address 0 of the core, which the driver maps to the
 * start of its memory; the load address is that device address.
 */
OUTPUT_ARCH(mips)
ENTRY(_start)
SECTIONS
{
	. = 0xa0000000;
	.text : AT(0) { *(.text.reset) *(.text*) }
	/DISCARD/ : { *(.reginfo) *(.MIPS.abiflags) *(.MIPS.options) *(.pdr) *(.comment) *(.gnu.attributes) *(.data*) *(.bss*) }
}
