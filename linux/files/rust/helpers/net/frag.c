// SPDX-License-Identifier: GPL-2.0

/*
 * Helpers for frame data that is not copied: receive buffers given to the
 * stack, and socket buffers the device reads where the stack put them.
 */

#include <linux/dma-mapping.h>
#include <linux/mm.h>
#include <linux/skbuff.h>

__rust_helper void *rust_helper_net_frag_alloc(struct device *dev, size_t size,
					       unsigned int align,
					       dma_addr_t *dma)
{
	void *va = netdev_alloc_frag_align(size, align);

	if (unlikely(!va))
		return NULL;

	*dma = dma_map_single(dev, va, size, DMA_FROM_DEVICE);
	if (unlikely(dma_mapping_error(dev, *dma))) {
		skb_free_frag(va);
		return NULL;
	}

	return va;
}

/* What was read of the buffer has been synchronised by the caller. */
__rust_helper void rust_helper_net_frag_unmap(struct device *dev,
					      dma_addr_t dma, size_t size)
{
	dma_unmap_single_attrs(dev, dma, size, DMA_FROM_DEVICE,
			       DMA_ATTR_SKIP_CPU_SYNC);
}

__rust_helper void rust_helper_skb_free_frag(void *va)
{
	skb_free_frag(va);
}

/* The whole fragment counts as memory of the socket buffer. */
__rust_helper bool rust_helper_net_frag_unmap_attach(struct device *dev,
						     struct sk_buff *skb,
						     void *va, dma_addr_t dma,
						     size_t size, size_t offset,
						     size_t len)
{
	struct page *page = virt_to_head_page(va);
	unsigned int nr = skb_shinfo(skb)->nr_frags;

	if (unlikely(nr >= MAX_SKB_FRAGS))
		return false;

	rust_helper_net_frag_unmap(dev, dma, size);
	skb_add_rx_frag(skb, nr, page,
			va - page_address(page) + offset, len, size);
	return true;
}

/*
 * Maps a socket buffer for the device, the head then the fragments, after
 * putting @hlen bytes of @hdr in front of the frame. Returns the number of
 * pieces, or 0 when the socket buffer has more than @max of them or cannot be
 * mapped or extended as it is: it is then as it was.
 */
__rust_helper unsigned int
rust_helper_net_skb_map(struct device *dev, struct sk_buff *skb,
			const void *hdr, unsigned int hlen,
			dma_addr_t *addr, u32 *len, unsigned int max)
{
	const struct skb_shared_info *info = skb_shinfo(skb);
	unsigned int n = 0, i;

	if (1 + info->nr_frags > max || skb_has_frag_list(skb))
		return 0;
	if (hlen) {
		if (skb_headroom(skb) < hlen || skb_header_cloned(skb))
			return 0;
		memcpy(__skb_push(skb, hlen), hdr, hlen);
	}

	len[n] = skb_headlen(skb);
	addr[n] = dma_map_single(dev, skb->data, len[n], DMA_TO_DEVICE);
	if (dma_mapping_error(dev, addr[n]))
		goto undo;
	n++;

	for (i = 0; i < info->nr_frags; i++) {
		const skb_frag_t *frag = &info->frags[i];

		len[n] = skb_frag_size(frag);
		addr[n] = skb_frag_dma_map(dev, frag, 0, len[n], DMA_TO_DEVICE);
		if (dma_mapping_error(dev, addr[n]))
			goto undo;
		n++;
	}

	return n;

undo:
	while (n--)
		dma_unmap_page(dev, addr[n], len[n], DMA_TO_DEVICE);
	if (hlen)
		__skb_pull(skb, hlen);
	return 0;
}

__rust_helper void rust_helper_net_skb_unmap(struct device *dev,
					     const dma_addr_t *addr,
					     const u32 *len, unsigned int n)
{
	while (n--)
		dma_unmap_page(dev, addr[n], len[n], DMA_TO_DEVICE);
}

/* The sender does not wait for the device to be done with its data. */
__rust_helper void rust_helper_skb_orphan(struct sk_buff *skb)
{
	skb_orphan(skb);
}

/*
 * The device gathers a frame from several pieces, and wants room in front of
 * it. The devices on top of it, VLANs and bridges, may do the same.
 */
__rust_helper void rust_helper_netdev_set_gather(struct net_device *dev,
						 unsigned int headroom)
{
	dev->features |= NETIF_F_SG;
	dev->hw_features |= NETIF_F_SG;
	dev->vlan_features |= NETIF_F_SG;
	dev->needed_headroom = headroom;
}
