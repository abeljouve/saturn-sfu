// SPDX-License-Identifier: GPL-2.0

/*
 * Helpers for the network device, NAPI and socket buffer abstractions.
 *
 * Most of the network device API is made of static inline functions and
 * macros, so a Rust caller cannot reference them directly. These forwarders
 * give them an exported symbol. Functions that already have one are wrapped
 * too, which is harmless and keeps the Rust side uniform.
 */

#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/ethtool.h>
#include <linux/skbuff.h>
#include <linux/interrupt.h>
#include <linux/of_net.h>
#include <linux/phy.h>
#include <linux/property.h>
#include <net/gro.h>

#ifdef CONFIG_NET

/* net_device. */

__rust_helper void *rust_helper_netdev_priv(struct net_device *dev)
{
	return netdev_priv(dev);
}

__rust_helper void rust_helper_SET_NETDEV_DEV(struct net_device *dev,
					      struct device *pdev)
{
	SET_NETDEV_DEV(dev, pdev);
}

__rust_helper void rust_helper_netif_start_queue(struct net_device *dev)
{
	netif_start_queue(dev);
}

__rust_helper void rust_helper_netif_stop_queue(struct net_device *dev)
{
	netif_stop_queue(dev);
}

__rust_helper void rust_helper_netif_wake_queue(struct net_device *dev)
{
	netif_wake_queue(dev);
}

__rust_helper bool rust_helper_netif_queue_stopped(const struct net_device *dev)
{
	return netif_queue_stopped(dev);
}

__rust_helper void rust_helper_netif_trans_update(struct net_device *dev)
{
	netif_trans_update(dev);
}

__rust_helper void rust_helper_netif_carrier_on(struct net_device *dev)
{
	netif_carrier_on(dev);
}

__rust_helper void rust_helper_netif_carrier_off(struct net_device *dev)
{
	netif_carrier_off(dev);
}

__rust_helper bool rust_helper_netdev_mc_empty(const struct net_device *dev)
{
	return netdev_mc_empty(dev);
}

__rust_helper int rust_helper_netdev_uc_count(const struct net_device *dev)
{
	return netdev_uc_count(dev);
}

__rust_helper void rust_helper_eth_hw_addr_random(struct net_device *dev)
{
	eth_hw_addr_random(dev);
}

__rust_helper void rust_helper_eth_hw_addr_set(struct net_device *dev,
					       const u8 *addr)
{
	eth_hw_addr_set(dev, addr);
}

__rust_helper const u8 *rust_helper_netdev_dev_addr(const struct net_device *dev)
{
	return dev->dev_addr;
}

__rust_helper unsigned int rust_helper_netdev_mtu(const struct net_device *dev)
{
	return READ_ONCE(dev->mtu);
}

__rust_helper void rust_helper_netdev_set_mtu(struct net_device *dev,
					      unsigned int mtu)
{
	WRITE_ONCE(dev->mtu, mtu);
}

__rust_helper unsigned int rust_helper_netdev_flags(const struct net_device *dev)
{
	return dev->flags;
}

__rust_helper struct phy_device *rust_helper_netdev_phydev(const struct net_device *dev)
{
	return dev->phydev;
}

__rust_helper void rust_helper_netdev_set_ops(struct net_device *dev,
					      const struct net_device_ops *ops)
{
	dev->netdev_ops = ops;
}

__rust_helper void rust_helper_netdev_set_ethtool_ops(struct net_device *dev,
						const struct ethtool_ops *ops)
{
	dev->ethtool_ops = ops;
}

__rust_helper void rust_helper_netdev_set_mtu_range(struct net_device *dev,
						    u32 min, u32 max)
{
	dev->min_mtu = min;
	dev->max_mtu = max;
}

__rust_helper void rust_helper_netdev_set_watchdog_timeo(struct net_device *dev,
							 int timeo)
{
	dev->watchdog_timeo = timeo;
}

__rust_helper void rust_helper_dev_hold(struct net_device *dev)
{
	dev_hold(dev);
}

__rust_helper void rust_helper_dev_put(struct net_device *dev)
{
	dev_put(dev);
}

/* PHY, seen from the MAC (link parameters settled by phylib). */

__rust_helper int rust_helper_phydev_link(const struct phy_device *phydev)
{
	return phydev->link;
}

__rust_helper int rust_helper_phydev_speed(const struct phy_device *phydev)
{
	return phydev->speed;
}

__rust_helper int rust_helper_phydev_duplex(const struct phy_device *phydev)
{
	return phydev->duplex;
}

/* NAPI. */

__rust_helper void rust_helper_netif_napi_add(struct net_device *dev,
					      struct napi_struct *napi,
					      int (*poll)(struct napi_struct *,
							  int))
{
	netif_napi_add(dev, napi, poll);
}

__rust_helper void rust_helper_napi_enable(struct napi_struct *napi)
{
	napi_enable(napi);
}

__rust_helper void rust_helper_napi_disable(struct napi_struct *napi)
{
	napi_disable(napi);
}

__rust_helper void rust_helper_netif_napi_del(struct napi_struct *napi)
{
	netif_napi_del(napi);
}

__rust_helper void rust_helper_napi_schedule(struct napi_struct *napi)
{
	napi_schedule(napi);
}

__rust_helper bool rust_helper_napi_complete_done(struct napi_struct *napi,
						  int work_done)
{
	return napi_complete_done(napi, work_done);
}

__rust_helper gro_result_t rust_helper_napi_gro_receive(struct napi_struct *napi,
							struct sk_buff *skb)
{
	return napi_gro_receive(napi, skb);
}

__rust_helper struct net_device *rust_helper_napi_dev(const struct napi_struct *napi)
{
	return napi->dev;
}

/* sk_buff. */

__rust_helper struct sk_buff *rust_helper_napi_alloc_skb(struct napi_struct *napi,
							 unsigned int length)
{
	return napi_alloc_skb(napi, length);
}

__rust_helper void rust_helper_skb_reserve(struct sk_buff *skb, int len)
{
	skb_reserve(skb, len);
}

__rust_helper int rust_helper_skb_tailroom(const struct sk_buff *skb)
{
	return skb_tailroom(skb);
}

__rust_helper void *rust_helper_skb_put(struct sk_buff *skb, unsigned int len)
{
	return skb_put(skb, len);
}

__rust_helper unsigned char *rust_helper_skb_data(const struct sk_buff *skb)
{
	return skb->data;
}

__rust_helper unsigned int rust_helper_skb_len(const struct sk_buff *skb)
{
	return skb->len;
}

__rust_helper void rust_helper_skb_set_protocol(struct sk_buff *skb, __be16 proto)
{
	skb->protocol = proto;
}

/* Miscellaneous. */

__rust_helper struct device_node *rust_helper_dev_of_node(struct device *dev)
{
	return dev->of_node;
}

__rust_helper u32 rust_helper_dev_read_u32_or(struct device *dev,
					      const char *name, u32 def)
{
	u32 v;

	if (of_property_read_u32(dev->of_node, name, &v))
		return def;
	return v;
}

__rust_helper void rust_helper_ethtool_drvinfo_set_driver(struct ethtool_drvinfo *info,
							  const char *name)
{
	strscpy(info->driver, name, sizeof(info->driver));
}

__rust_helper u32 rust_helper_ether_crc_le(int length, const unsigned char *data)
{
	return ether_crc_le(length, data);
}

__rust_helper int rust_helper_config_hz(void)
{
	return HZ;
}

__rust_helper void rust_helper_dev_consume_skb_any(struct sk_buff *skb)
{
	dev_consume_skb_any(skb);
}

__rust_helper void rust_helper_dev_kfree_skb_any(struct sk_buff *skb)
{
	dev_kfree_skb_any(skb);
}

/* Naming, interrupts and firmware-node helpers for multi-port drivers. */

__rust_helper void rust_helper_netdev_set_name(struct net_device *dev,
					       const char *name)
{
	strscpy(dev->name, name, sizeof(dev->name));
}

__rust_helper int rust_helper_fwnode_get_ethdev_address(struct fwnode_handle *fwnode,
							struct net_device *dev)
{
	return of_get_ethdev_address(to_of_node(fwnode), dev);
}

__rust_helper void rust_helper_netdev_set_fwnode(struct net_device *dev,
						 struct fwnode_handle *fwnode)
{
	device_set_node(&dev->dev, fwnode);
}

__rust_helper int rust_helper_netdev_request_irq(unsigned int irq,
						 irq_handler_t handler,
						 const char *name,
						 struct net_device *dev)
{
	return request_irq(irq, handler, 0, name, dev);
}

__rust_helper void rust_helper_netdev_free_irq(unsigned int irq,
					       struct net_device *dev)
{
	free_irq(irq, dev);
}

/*
 * net_device statistics. Updated without extra locking, as the C driver does
 * on the NAPI and transmit paths which the core serialises.
 */

#define NI_STAT_HELPER(name)						\
	__rust_helper void rust_helper_netdev_add_##name(		\
		struct net_device *dev, unsigned long n)		\
	{								\
		dev->stats.name += n;					\
	}

NI_STAT_HELPER(rx_packets)
NI_STAT_HELPER(rx_bytes)
NI_STAT_HELPER(rx_errors)
NI_STAT_HELPER(rx_dropped)
NI_STAT_HELPER(multicast)
NI_STAT_HELPER(tx_packets)
NI_STAT_HELPER(tx_bytes)
NI_STAT_HELPER(tx_dropped)
NI_STAT_HELPER(tx_errors)

#endif /* CONFIG_NET */
