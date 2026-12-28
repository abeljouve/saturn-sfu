// SPDX-License-Identifier: GPL-2.0

/*
 * Helpers for the flow offload abstractions.
 *
 * A flow rule is read through inline functions, a flexible array and unions
 * of anonymous structures, none of which a Rust caller can name. Several
 * flow tables may hold a device at a time, as one does while another is
 * being replaced: the callback of a bound block is given the device and the
 * block, which tells the tables apart. One list of bound blocks serves every
 * Rust driver. The statistics of a flow are dated in jiffies.
 */

#include <linux/jiffies.h>
#include <linux/netdevice.h>
#include <linux/slab.h>
#include <net/flow_offload.h>
#include <net/ip_tunnels.h>

#ifdef CONFIG_NET

/* What the callback of a bound block is given. */
struct rust_flow_bound {
	struct net_device *dev;
	const struct flow_block *block;
};

static LIST_HEAD(rust_flow_block_cb_list);

static void rust_flow_bound_release(void *cb_priv)
{
	kfree(cb_priv);
}

/*
 * Binds the block of a flow table to a device, or unbinds it. A table binds
 * a device once; another table may hold the device already.
 */
__rust_helper int rust_helper_net_flow_block_setup(struct flow_block_offload *f,
						   flow_setup_cb_t *cb,
						   struct net_device *dev)
{
	struct rust_flow_bound *bound;
	struct flow_block_cb *block_cb;

	f->driver_block_list = &rust_flow_block_cb_list;

	switch (f->command) {
	case FLOW_BLOCK_BIND:
		if (flow_block_cb_lookup(f->block, cb, dev))
			return -EBUSY;
		bound = kmalloc_obj(*bound);
		if (!bound)
			return -ENOMEM;
		bound->dev = dev;
		bound->block = f->block;
		block_cb = flow_block_cb_alloc(cb, dev, bound,
					       rust_flow_bound_release);
		if (IS_ERR(block_cb)) {
			kfree(bound);
			return PTR_ERR(block_cb);
		}
		flow_block_cb_add(block_cb, f);
		list_add_tail(&block_cb->driver_list, &rust_flow_block_cb_list);
		return 0;
	case FLOW_BLOCK_UNBIND:
		block_cb = flow_block_cb_lookup(f->block, cb, dev);
		if (!block_cb)
			return -ENOENT;
		flow_block_cb_remove(block_cb, f);
		list_del(&block_cb->driver_list);
		return 0;
	default:
		return -EOPNOTSUPP;
	}
}

__rust_helper struct net_device *rust_helper_net_flow_bound_dev(void *cb_priv)
{
	return ((struct rust_flow_bound *)cb_priv)->dev;
}

__rust_helper const struct flow_block *
rust_helper_net_flow_bound_block(void *cb_priv)
{
	return ((struct rust_flow_bound *)cb_priv)->block;
}

__rust_helper bool
rust_helper_flow_rule_match_key(const struct flow_rule *rule,
				enum flow_dissector_key_id key)
{
	return flow_rule_match_key(rule, key);
}

__rust_helper u16
rust_helper_net_flow_vlan_id(const struct flow_dissector_key_vlan *key)
{
	return key->vlan_id;
}

__rust_helper const struct flow_action_entry *
rust_helper_net_flow_action_entry(const struct flow_rule *rule, unsigned int i)
{
	return i < rule->action.num_entries ? &rule->action.entries[i] : NULL;
}

__rust_helper struct net_device *
rust_helper_net_flow_action_dev(const struct flow_action_entry *entry)
{
	return entry->dev;
}

__rust_helper u16
rust_helper_net_flow_action_vlan_vid(const struct flow_action_entry *entry)
{
	return entry->vlan.vid;
}

__rust_helper __be16
rust_helper_net_flow_action_vlan_proto(const struct flow_action_entry *entry)
{
	return entry->vlan.proto;
}

__rust_helper void
rust_helper_net_flow_action_mangle(const struct flow_action_entry *entry,
				   u32 *htype, u32 *offset, u32 *mask, u32 *val)
{
	*htype = entry->mangle.htype;
	*offset = entry->mangle.offset;
	*mask = entry->mangle.mask;
	*val = entry->mangle.val;
}

/*
 * The outer header of a tunnel encapsulation. An IPv4 address is the last
 * four bytes of its sixteen. "plain" tells an IP-in-IP encapsulation: no
 * key, no transport ports, no option.
 */
__rust_helper void
rust_helper_net_flow_action_tunnel(const struct flow_action_entry *entry,
				   bool *v6, u8 *src, u8 *dst, u8 *ttl,
				   bool *plain)
{
	const struct ip_tunnel_info *info = entry->tunnel;
	const struct ip_tunnel_key *key = &info->key;

	*v6 = ip_tunnel_info_af(info) == AF_INET6;
	memset(src, 0, 16);
	memset(dst, 0, 16);
	if (*v6) {
		memcpy(src, &key->u.ipv6.src, 16);
		memcpy(dst, &key->u.ipv6.dst, 16);
	} else {
		memcpy(src + 12, &key->u.ipv4.src, 4);
		memcpy(dst + 12, &key->u.ipv4.dst, 4);
	}
	*ttl = key->ttl;
	*plain = !key->tun_id && !key->tp_src && !key->tp_dst &&
		 ip_tunnel_flags_empty(key->tun_flags) && !info->options_len;
}

/*
 * Reports the use of a flow: frames and bytes since the last report, and
 * when "used" is set, that its last frame was seen "idle_ms" ago.
 */
__rust_helper void
rust_helper_net_flow_stats_update(struct flow_cls_offload *cls, u64 pkts,
				  u64 bytes, bool used, unsigned int idle_ms)
{
	u64 lastused = used ? jiffies - msecs_to_jiffies(idle_ms) : 0;

	flow_stats_update(&cls->stats, bytes, pkts, 0, lastused,
			  FLOW_ACTION_HW_STATS_DELAYED);
}

#endif /* CONFIG_NET */
