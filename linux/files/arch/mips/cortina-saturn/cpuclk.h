/* SPDX-License-Identifier: GPL-2.0-or-later */
#ifndef __CORTINA_SATURN_CPUCLK_H
#define __CORTINA_SATURN_CPUCLK_H

unsigned int saturn_cpuclk_setup(unsigned int def, unsigned int wanted,
				 u32 start_count);
void saturn_cpuclk_default(void);

#endif
