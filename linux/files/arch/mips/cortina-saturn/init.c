// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Cortina Access Saturn SFU (CA8271x) platform setup.
 *
 * The bootloader enters the kernel with the UHI convention: a0 = -2 and
 * a1 = physical address of the device tree. Everything else (memory, clocks,
 * peripherals) is described by the device tree.
 */
#include <linux/init.h>
#include <linux/of_fdt.h>

#include <asm/bootinfo.h>
#include <asm/addrspace.h>
#include <asm/prom.h>

const char *get_system_type(void)
{
	return "Cortina Access Saturn SFU";
}

void __init prom_init(void)
{
	void *fdt = get_fdt();

	/*
	 * get_fdt() returns the UHI-passed tree (a0 == -2, a1 == dtb) or a
	 * builtin one. Without a device tree there is nothing to describe the
	 * board, so refuse to continue.
	 */
	if (!fdt || fdt_check_header(fdt))
		panic("No device tree found");
}

void __init plat_mem_setup(void)
{
	set_io_port_base(KSEG1);

	__dt_setup_arch(get_fdt());
}

void __init device_tree_init(void)
{
	unflatten_and_copy_device_tree();
}
