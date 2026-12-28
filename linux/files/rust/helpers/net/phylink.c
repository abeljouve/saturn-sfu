// SPDX-License-Identifier: GPL-2.0

/*
 * Helpers for the phylink abstraction.
 *
 * The phylink configuration, PCS and link state structures are filled through
 * bitmap macros and bit-fields, which a Rust caller cannot use directly.
 */

#include <linux/netdevice.h>
#include <linux/phylink.h>
#include <linux/property.h>

#ifdef CONFIG_PHYLINK

__rust_helper void rust_helper_phylink_config_init(struct phylink_config *config,
						   struct net_device *dev,
						   unsigned long mac_capabilities)
{
	memset(config, 0, sizeof(*config));
	config->dev = &dev->dev;
	config->type = PHYLINK_NETDEV;
	config->mac_capabilities = mac_capabilities;
}

__rust_helper void rust_helper_phylink_pcs_init(struct phylink_pcs *pcs,
						const struct phylink_pcs_ops *ops,
						bool poll)
{
	memset(pcs, 0, sizeof(*pcs));
	pcs->ops = ops;
	pcs->poll = poll;
}

__rust_helper void rust_helper_phylink_add_interface(struct phylink_config *config,
						     struct phylink_pcs *pcs,
						     phy_interface_t interface)
{
	__set_bit(interface, config->supported_interfaces);
	__set_bit(interface, pcs->supported_interfaces);
}

__rust_helper struct net_device *
rust_helper_phylink_config_netdev(const struct phylink_config *config)
{
	return to_net_dev(config->dev);
}

__rust_helper int rust_helper_phylink_fwnode_interface(struct fwnode_handle *fwnode)
{
	return fwnode_get_phy_mode(fwnode);
}

__rust_helper phy_interface_t
rust_helper_phylink_state_interface(const struct phylink_link_state *state)
{
	return state->interface;
}

__rust_helper void rust_helper_phylink_state_set(struct phylink_link_state *state,
						 bool link, bool an_complete,
						 int speed, int duplex)
{
	state->link = link;
	state->an_complete = an_complete;
	if (link) {
		state->speed = speed;
		state->duplex = duplex;
	}
}

#endif /* CONFIG_PHYLINK */
