// SPDX-License-Identifier: GPL-2.0

/*
 * Helpers for the DMA buffers of the network abstractions.
 */

#include <linux/device.h>
#include <linux/dma-mapping.h>
#include <linux/string.h>

__rust_helper void *rust_helper_net_dma_alloc(struct device *dev, size_t size,
					      dma_addr_t *handle)
{
	return dma_alloc_coherent(dev, size, handle, GFP_KERNEL);
}

__rust_helper void rust_helper_net_dma_free(struct device *dev, size_t size,
					    void *cpu, dma_addr_t handle)
{
	dma_free_coherent(dev, size, cpu, handle);
}

static enum dma_data_direction net_dma_dir(bool to_device)
{
	return to_device ? DMA_TO_DEVICE : DMA_FROM_DEVICE;
}

__rust_helper void *rust_helper_net_dma_alloc_cached(struct device *dev,
						     size_t size,
						     dma_addr_t *handle,
						     bool to_device)
{
	return dma_alloc_noncoherent(dev, size, handle, net_dma_dir(to_device),
				     GFP_KERNEL);
}

__rust_helper void rust_helper_net_dma_free_cached(struct device *dev,
						   size_t size, void *cpu,
						   dma_addr_t handle,
						   bool to_device)
{
	dma_free_noncoherent(dev, size, cpu, handle, net_dma_dir(to_device));
}

__rust_helper void rust_helper_net_dma_sync_for_device(struct device *dev,
						       dma_addr_t addr,
						       size_t len,
						       bool to_device)
{
	dma_sync_single_for_device(dev, addr, len, net_dma_dir(to_device));
}

__rust_helper void rust_helper_net_dma_sync_for_cpu(struct device *dev,
						    dma_addr_t addr,
						    size_t len, bool to_device)
{
	dma_sync_single_for_cpu(dev, addr, len, net_dma_dir(to_device));
}

__rust_helper void rust_helper_net_dma_copy(void *dst, const void *src,
					    size_t len)
{
	memcpy(dst, src, len);
}

__rust_helper void rust_helper_net_dma_zero(void *dst, size_t len)
{
	memset(dst, 0, len);
}
