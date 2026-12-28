// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Early console for the Cortina Access Saturn SFU, before the device tree is
 * parsed. Writes straight to UART0 at its fixed address. The bootloader has
 * already configured the baud rate.
 */
#include <linux/io.h>

#include <asm/addrspace.h>
#include <asm/setup.h>

#define UART0_BASE		0x12224148
#define UART_TX_DATA		0x10
#define UART_INFO		0x18
#define  INFO_TX_FIFO_FULL	0x4

void prom_putchar(char c)
{
	void __iomem *uart = (void __iomem *)CKSEG1ADDR(UART0_BASE);

	while (__raw_readl(uart + UART_INFO) & INFO_TX_FIFO_FULL)
		;
	__raw_writel((unsigned char)c, uart + UART_TX_DATA);
}
