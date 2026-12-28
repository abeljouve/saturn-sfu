// SPDX-License-Identifier: GPL-2.0

#include <linux/reset.h>

__rust_helper struct reset_control *
rust_helper_reset_control_get_optional_exclusive(struct device *dev,
						 const char *id)
{
	return devm_reset_control_get_optional_exclusive(dev, id);
}

__rust_helper int rust_helper_reset_control_assert(struct reset_control *rstc)
{
	return reset_control_assert(rstc);
}

__rust_helper int rust_helper_reset_control_deassert(struct reset_control *rstc)
{
	return reset_control_deassert(rstc);
}
