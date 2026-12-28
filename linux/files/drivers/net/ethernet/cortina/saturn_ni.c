// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Cortina Access CA8271x network interface, management path.
 *
 * The network interface block (NI) can hand the frames of one gigabit MAC
 * to the CPU through a small memory, the XRAM, without involving the
 * forwarding engine, the queue manager or the DMA engine of the SoC. This
 * is the path a bootloader uses. It is slow (every frame is copied word by
 * word through uncached memory, one frame at a time on transmit) but needs
 * nothing besides the NI block itself, which makes it the first Ethernet
 * path to bring up and a usable management interface.
 *
 * The XRAM is addressed in units of eight bytes, two 32-bit little-endian
 * words. The receive area and the transmit area are rings of units; the
 * hardware and the driver each own one pointer per ring. A frame is:
 *
 *   unit 0, word 1   header: next frame unit, valid bytes, ownership
 *   unit 1           receive: status word; transmit: 8-byte CPU tag (zero)
 *   unit 2...        frame data in wire order, FCS included
 *
 * Register layout and frame format after the Cortina Access network driver
 * of U-Boot (drivers/net/cortina_ni.c).
 */

#include <linux/bitfield.h>
#include <linux/bits.h>
#include <linux/crc32.h>
#include <linux/etherdevice.h>
#include <linux/if_vlan.h>
#include <linux/ethtool.h>
#include <linux/interrupt.h>
#include <linux/io.h>
#include <linux/iopoll.h>
#include <linux/mfd/syscon.h>
#include <linux/module.h>
#include <linux/netdevice.h>
#include <linux/of.h>
#include <linux/of_mdio.h>
#include <linux/of_net.h>
#include <linux/phy.h>
#include <linux/platform_device.h>
#include <linux/regmap.h>
#include <linux/reset.h>
#include <linux/timer.h>
#include <linux/unaligned.h>

/* Global registers of the NI block. */
#define NI_INIT_DONE		0x004
#define NI_INIT_DONE_BIT	BIT(1)
#define NI_INTF_RST		0x008
#define NI_INTF_RST_PORT(p)	(BIT(p) | BIT((p) + 5) | BIT((p) + 10))
#define NI_STATIC_CFG		0x00c
#define NI_STATIC_PORT_TO_CPU	GENMASK(3, 0)
#define NI_STATIC_MIB_MODES	GENMASK(17, 16)
#define NI_MAC_ADDR0		0x010
#define NI_MAC_ADDR1		0x014

/* Per-port registers of a gigabit MAC. */
#define NI_PORT(p)		(0x3a0 + 0xa0 * (p))
#define PT_STATIC_CFG		0x00
#define PT_STATIC_INT_CFG	GENMASK(3, 0)
#define PT_INT_CFG_GMII		0
#define PT_INT_CFG_MII		1
#define PT_STATIC_MAC_ADDR6	GENMASK(31, 24)
#define PT_GLB_CFG		0x04
#define PT_GLB_SPEED_10		BIT(0)
#define PT_GLB_HALF_DUPLEX	BIT(1)
#define PT_RXMAC_CFG		0x08
#define PT_RXMAC_RX_EN		BIT(0)
#define PT_TXMAC_CFG		0x14
#define PT_TXMAC_TX_EN		BIT(0)

/* XRAM control. */
#define XRAM_ADRCFG_RX		0xa80
#define XRAM_ADRCFG_TX		0xa84
#define XRAM_CFG		0xa88
#define XRAM_CFG_RX_DIS		BIT(0)
#define XRAM_CFG_TX_DIS		BIT(9)
#define XRAM_CFG_PROMISC	GENMASK(15, 14)
#define XRAM_PROMISC_OWN	0	/* broadcast and own address */
#define XRAM_PROMISC_ALL	3
#define XRAM_RX_RD_PTR		0xa8c	/* driver */
#define XRAM_RX_WR_PTR		0xa90	/* hardware */
#define XRAM_TX_WR_PTR		0xaa4	/* driver */
#define XRAM_TX_RD_PTR		0xaa8	/* hardware */
#define XRAM_PTR		GENMASK(9, 0)

#define XRAM_RX_BASE		0x000
#define XRAM_RX_TOP		0x2ff
#define XRAM_TX_BASE		0x300
#define XRAM_TX_TOP		0x3ff
#define XRAM_SIZE		0x2000

/* Frame header, word 1 of the first unit. */
#define XRAM_HDR_NEXT		GENMASK(9, 0)
#define XRAM_HDR_BYTES_VALID	GENMASK(13, 10)
#define XRAM_HDR_OWNER		BIT(31)
#define XRAM_HDR_INVALID	0xffffffff

/* Receive status, word 0 of the second unit. */
#define XRAM_RXS_SIZE		GENMASK(13, 0)
#define XRAM_RXS_VALID		BIT(19)
#define XRAM_RXS_DROP		BIT(20)
#define XRAM_RXS_RUNT		BIT(21)
#define XRAM_RXS_OVERSIZE	BIT(22)
#define XRAM_RXS_JUMBO		BIT(23)
#define XRAM_RXS_JABBER		BIT(25)
#define XRAM_RXS_CRC_ERROR	BIT(26)
#define XRAM_RXS_MULTICAST	BIT(30)

/* Pad drive control in the SoC control block. */
#define GLOBAL_IO_DRIVE		0x54
#define GLOBAL_IO_DRIVE_GMAC	GENMASK(8, 0)
#define GLOBAL_IO_DRIVE_GMAC_V	0x89

#define NI_MAX_TX_LEN		2032
#define NI_MAX_RX_LEN		(VLAN_ETH_FRAME_LEN + ETH_FCS_LEN)
#define NI_INIT_TIMEOUT_US	500000
#define NI_POLL_JIFFIES		max(HZ / 100, 1)
#define NI_SAFETY_JIFFIES	HZ
#define NI_TX_TIMEOUT		(2 * HZ)

enum {
	NI_STAT_RX_NOT_VALID,
	NI_STAT_RX_DROP,
	NI_STAT_RX_RUNT,
	NI_STAT_RX_OVERSIZE,
	NI_STAT_RX_JABBER,
	NI_STAT_RX_CRC,
	NI_STAT_RX_XRAM_ERROR,
	NI_STAT_TX_BUSY,
	NI_STAT_IRQ_MISSED,
	NI_STAT_COUNT,
};

static const char ni_stat_names[NI_STAT_COUNT][ETH_GSTRING_LEN] = {
	"rx_not_valid",
	"rx_dropped_by_mac",
	"rx_runt",
	"rx_oversize",
	"rx_jabber",
	"rx_crc_errors",
	"rx_xram_errors",
	"tx_busy",
	"irq_missed",
};

struct saturn_ni {
	struct net_device *ndev;
	struct device *dev;
	void __iomem *ni;
	void __iomem *pt;
	void __iomem *xram;
	struct napi_struct napi;
	struct timer_list poll_timer;
	spinlock_t tx_lock;
	unsigned int port;
	int irq_rx;
	int irq_tx;
	bool irq_masked;
	bool tx_pending;
	int link, speed, duplex;
	u64 stats[NI_STAT_COUNT];
	u32 txbuf[(NI_MAX_TX_LEN + 24) / 4];
};

/* Word n of the XRAM, n counted in 32-bit words from its start. */
static u32 xram_rd(struct saturn_ni *ni, unsigned int word)
{
	return readl(ni->xram + 4 * word);
}

static void xram_wr(struct saturn_ni *ni, unsigned int word, u32 val)
{
	writel(val, ni->xram + 4 * word);
}

/* Next word in a ring bounded by two units, both included. */
static unsigned int xram_next(unsigned int word, unsigned int base,
			      unsigned int top)
{
	return word == 2 * top + 1 ? 2 * base : word + 1;
}

static void saturn_ni_rmw(void __iomem *reg, u32 clear, u32 set)
{
	writel((readl(reg) & ~clear) | set, reg);
}

/* Restart one direction of the XRAM after an error. */
static void saturn_ni_xram_kick(struct saturn_ni *ni, u32 dis)
{
	saturn_ni_rmw(ni->ni + XRAM_CFG, 0, dis);
	saturn_ni_rmw(ni->ni + XRAM_CFG, dis, 0);
}

static void saturn_ni_irq_enable(struct saturn_ni *ni)
{
	if (ni->irq_rx <= 0 || !ni->irq_masked)
		return;

	ni->irq_masked = false;
	enable_irq(ni->irq_rx);
	if (ni->irq_tx > 0)
		enable_irq(ni->irq_tx);
}

static void saturn_ni_irq_disable(struct saturn_ni *ni)
{
	if (ni->irq_rx <= 0 || ni->irq_masked)
		return;

	ni->irq_masked = true;
	disable_irq_nosync(ni->irq_rx);
	if (ni->irq_tx > 0)
		disable_irq_nosync(ni->irq_tx);
}

static bool saturn_ni_rx_one(struct saturn_ni *ni)
{
	struct net_device *ndev = ni->ndev;
	unsigned int rd, wr, next, word, size, len, i;
	struct sk_buff *skb;
	u32 hdr, status;
	u8 *data;

	rd = readl(ni->ni + XRAM_RX_RD_PTR) & XRAM_PTR;
	wr = readl(ni->ni + XRAM_RX_WR_PTR) & XRAM_PTR;
	if (rd == wr)
		return false;

	hdr = xram_rd(ni, 2 * rd + 1);
	next = FIELD_GET(XRAM_HDR_NEXT, hdr);
	if (hdr == XRAM_HDR_INVALID || rd > XRAM_RX_TOP || next > XRAM_RX_TOP) {
		ni->stats[NI_STAT_RX_XRAM_ERROR]++;
		ndev->stats.rx_errors++;
		saturn_ni_xram_kick(ni, XRAM_CFG_RX_DIS);
		return false;
	}
	/* The hardware is still writing this frame. */
	if (hdr & XRAM_HDR_OWNER)
		return false;

	word = xram_next(2 * rd + 1, XRAM_RX_BASE, XRAM_RX_TOP);
	status = xram_rd(ni, word);
	size = FIELD_GET(XRAM_RXS_SIZE, status);

	if (!(status & XRAM_RXS_VALID))
		ni->stats[NI_STAT_RX_NOT_VALID]++;
	else if (status & XRAM_RXS_DROP)
		ni->stats[NI_STAT_RX_DROP]++;
	else if (status & XRAM_RXS_RUNT || size < ETH_ZLEN + ETH_FCS_LEN)
		ni->stats[NI_STAT_RX_RUNT]++;
	else if (status & (XRAM_RXS_OVERSIZE | XRAM_RXS_JUMBO) ||
		 size > NI_MAX_RX_LEN)
		ni->stats[NI_STAT_RX_OVERSIZE]++;
	else if (status & XRAM_RXS_JABBER)
		ni->stats[NI_STAT_RX_JABBER]++;
	else if (status & XRAM_RXS_CRC_ERROR)
		ni->stats[NI_STAT_RX_CRC]++;
	else
		goto good;

	ndev->stats.rx_errors++;
	goto done;

good:
	len = size - ETH_FCS_LEN;
	skb = napi_alloc_skb(&ni->napi, round_up(len, 4));
	if (!skb) {
		ndev->stats.rx_dropped++;
		goto done;
	}

	/* The frame starts after the second word of the status unit. */
	word = xram_next(word, XRAM_RX_BASE, XRAM_RX_TOP);
	data = skb->data;
	for (i = 0; i < len; i += 4) {
		word = xram_next(word, XRAM_RX_BASE, XRAM_RX_TOP);
		put_unaligned_le32(xram_rd(ni, word), data + i);
	}
	skb_put(skb, len);
	skb->protocol = eth_type_trans(skb, ndev);

	ndev->stats.rx_packets++;
	ndev->stats.rx_bytes += len;
	if (status & XRAM_RXS_MULTICAST)
		ndev->stats.multicast++;
	napi_gro_receive(&ni->napi, skb);

done:
	/* Moving the read pointer gives the space back to the hardware. */
	writel(next, ni->ni + XRAM_RX_RD_PTR);
	return true;
}

static bool saturn_ni_rx_pending(struct saturn_ni *ni)
{
	return (readl(ni->ni + XRAM_RX_RD_PTR) & XRAM_PTR) !=
	       (readl(ni->ni + XRAM_RX_WR_PTR) & XRAM_PTR);
}

static bool saturn_ni_tx_idle(struct saturn_ni *ni)
{
	return (readl(ni->ni + XRAM_TX_RD_PTR) & XRAM_PTR) ==
	       (readl(ni->ni + XRAM_TX_WR_PTR) & XRAM_PTR);
}

static void saturn_ni_tx_done(struct saturn_ni *ni)
{
	unsigned long flags;

	spin_lock_irqsave(&ni->tx_lock, flags);
	if (ni->tx_pending && saturn_ni_tx_idle(ni)) {
		ni->tx_pending = false;
		netif_wake_queue(ni->ndev);
	}
	spin_unlock_irqrestore(&ni->tx_lock, flags);
}

static int saturn_ni_poll(struct napi_struct *napi, int budget)
{
	struct saturn_ni *ni = container_of(napi, struct saturn_ni, napi);
	int work = 0;

	saturn_ni_tx_done(ni);

	while (work < budget && saturn_ni_rx_one(ni))
		work++;

	if (work < budget && napi_complete_done(napi, work)) {
		saturn_ni_irq_enable(ni);
		/* A frame may have come in before the interrupt was back. */
		if (ni->irq_rx > 0 && saturn_ni_rx_pending(ni))
			napi_schedule(napi);
	}

	return work;
}

static irqreturn_t saturn_ni_irq(int irq, void *data)
{
	struct saturn_ni *ni = data;

	saturn_ni_irq_disable(ni);
	napi_schedule(&ni->napi);
	return IRQ_HANDLED;
}

/*
 * Without interrupts this timer drives the driver. With interrupts it is a
 * slow safety net: work found here means an interrupt did not arrive.
 */
static void saturn_ni_poll_timer(struct timer_list *t)
{
	struct saturn_ni *ni = timer_container_of(ni, t, poll_timer);
	bool work = saturn_ni_rx_pending(ni) ||
		    (ni->tx_pending && saturn_ni_tx_idle(ni));

	if (work) {
		if (ni->irq_rx > 0 && !ni->irq_masked)
			ni->stats[NI_STAT_IRQ_MISSED]++;
		napi_schedule(&ni->napi);
	}

	mod_timer(&ni->poll_timer, jiffies +
		  (ni->irq_rx > 0 ? NI_SAFETY_JIFFIES : NI_POLL_JIFFIES));
}

static netdev_tx_t saturn_ni_start_xmit(struct sk_buff *skb,
					struct net_device *ndev)
{
	struct saturn_ni *ni = netdev_priv(ndev);
	unsigned int len, total, wr, next, word, i;
	unsigned long flags;
	u8 *buf = (u8 *)ni->txbuf;

	if (skb->len > NI_MAX_TX_LEN) {
		ndev->stats.tx_dropped++;
		dev_kfree_skb_any(skb);
		return NETDEV_TX_OK;
	}

	spin_lock_irqsave(&ni->tx_lock, flags);

	/* One frame at a time: the previous one must have left the XRAM. */
	if (!saturn_ni_tx_idle(ni)) {
		ni->stats[NI_STAT_TX_BUSY]++;
		ni->tx_pending = true;
		netif_stop_queue(ndev);
		spin_unlock_irqrestore(&ni->tx_lock, flags);
		return NETDEV_TX_BUSY;
	}

	/*
	 * Layout in the XRAM after the header unit: a zero CPU tag, the frame
	 * padded with zeroes so that frame plus FCS fills whole units, the
	 * FCS.
	 */
	len = max_t(unsigned int, skb->len, ETH_ZLEN);
	len = round_up(len + ETH_FCS_LEN, 8) - ETH_FCS_LEN;
	total = len + ETH_FCS_LEN;

	memset(buf, 0, 8 + total);
	skb_copy_bits(skb, 0, buf + 8, skb->len);
	put_unaligned_le32(~ether_crc_le(len, buf + 8), buf + 8 + len);

	wr = readl(ni->ni + XRAM_TX_WR_PTR) & XRAM_PTR;
	if (wr < XRAM_TX_BASE)
		wr = XRAM_TX_BASE;
	next = wr + (total + 15) / 8 + 1;
	if (next > XRAM_TX_TOP)
		next = XRAM_TX_BASE + next - (XRAM_TX_TOP + 1);

	word = 2 * wr + 1;
	xram_wr(ni, word, XRAM_HDR_OWNER |
		FIELD_PREP(XRAM_HDR_BYTES_VALID, total % 8) | next);
	for (i = 0; i < (8 + total) / 4; i++) {
		word = xram_next(word, XRAM_TX_BASE, XRAM_TX_TOP);
		xram_wr(ni, word, get_unaligned_le32(buf + 4 * i));
	}

	/* Moving the write pointer starts the transmission. */
	writel(next, ni->ni + XRAM_TX_WR_PTR);

	ndev->stats.tx_packets++;
	ndev->stats.tx_bytes += skb->len;
	netif_trans_update(ndev);
	ni->tx_pending = true;
	netif_stop_queue(ndev);
	spin_unlock_irqrestore(&ni->tx_lock, flags);

	dev_consume_skb_any(skb);

	/* Without a transmit interrupt, look for the completion soon. */
	if (ni->irq_tx <= 0)
		mod_timer(&ni->poll_timer, jiffies + 1);

	return NETDEV_TX_OK;
}

static void saturn_ni_tx_timeout(struct net_device *ndev, unsigned int txqueue)
{
	struct saturn_ni *ni = netdev_priv(ndev);
	unsigned long flags;

	ndev->stats.tx_errors++;
	spin_lock_irqsave(&ni->tx_lock, flags);
	saturn_ni_xram_kick(ni, XRAM_CFG_TX_DIS);
	ni->tx_pending = false;
	spin_unlock_irqrestore(&ni->tx_lock, flags);
	netif_wake_queue(ndev);
}

static void saturn_ni_mac_enable(struct saturn_ni *ni, bool on)
{
	saturn_ni_rmw(ni->pt + PT_RXMAC_CFG, PT_RXMAC_RX_EN,
		      on ? PT_RXMAC_RX_EN : 0);
	saturn_ni_rmw(ni->pt + PT_TXMAC_CFG, PT_TXMAC_TX_EN,
		      on ? PT_TXMAC_TX_EN : 0);
}

static void saturn_ni_adjust_link(struct net_device *ndev)
{
	struct saturn_ni *ni = netdev_priv(ndev);
	struct phy_device *phy = ndev->phydev;

	if (phy->link == ni->link && phy->speed == ni->speed &&
	    phy->duplex == ni->duplex)
		return;

	ni->link = phy->link;
	ni->speed = phy->speed;
	ni->duplex = phy->duplex;

	saturn_ni_mac_enable(ni, false);
	if (phy->link) {
		saturn_ni_rmw(ni->pt + PT_STATIC_CFG, PT_STATIC_INT_CFG,
			      phy->speed == SPEED_1000 ? PT_INT_CFG_GMII :
							 PT_INT_CFG_MII);
		saturn_ni_rmw(ni->pt + PT_GLB_CFG,
			      PT_GLB_SPEED_10 | PT_GLB_HALF_DUPLEX,
			      (phy->speed == SPEED_10 ? PT_GLB_SPEED_10 : 0) |
			      (phy->duplex == DUPLEX_HALF ?
			       PT_GLB_HALF_DUPLEX : 0));
		saturn_ni_mac_enable(ni, true);
	}

	phy_print_status(phy);
}

static void saturn_ni_set_mac(struct saturn_ni *ni)
{
	const u8 *m = ni->ndev->dev_addr;

	writel(m[0] << 24 | m[1] << 16 | m[2] << 8 | m[3],
	       ni->ni + NI_MAC_ADDR0);
	writel(m[4], ni->ni + NI_MAC_ADDR1);
	saturn_ni_rmw(ni->pt + PT_STATIC_CFG, PT_STATIC_MAC_ADDR6,
		      FIELD_PREP(PT_STATIC_MAC_ADDR6, m[5]));
}

static int saturn_ni_set_mac_address(struct net_device *ndev, void *addr)
{
	int ret = eth_mac_addr(ndev, addr);

	if (!ret)
		saturn_ni_set_mac(netdev_priv(ndev));
	return ret;
}

/*
 * The hardware filter knows two useful settings: broadcast plus the
 * station address, or everything. Multicast needs the second one.
 */
static void saturn_ni_set_rx_mode(struct net_device *ndev)
{
	struct saturn_ni *ni = netdev_priv(ndev);
	bool all = ndev->flags & (IFF_PROMISC | IFF_ALLMULTI) ||
		   !netdev_mc_empty(ndev) || netdev_uc_count(ndev) > 0;

	saturn_ni_rmw(ni->ni + XRAM_CFG, XRAM_CFG_PROMISC,
		      FIELD_PREP(XRAM_CFG_PROMISC, all ? XRAM_PROMISC_ALL :
							 XRAM_PROMISC_OWN));
}

static int saturn_ni_open(struct net_device *ndev)
{
	struct saturn_ni *ni = netdev_priv(ndev);
	int ret;

	writel(XRAM_RX_TOP << 16 | XRAM_RX_BASE, ni->ni + XRAM_ADRCFG_RX);
	writel(XRAM_TX_TOP << 16 | XRAM_TX_BASE, ni->ni + XRAM_ADRCFG_TX);
	/* The new bounds are taken when the paths are re-enabled. */
	saturn_ni_xram_kick(ni, XRAM_CFG_RX_DIS | XRAM_CFG_TX_DIS);
	saturn_ni_set_rx_mode(ndev);

	ni->link = 0;
	ni->speed = SPEED_UNKNOWN;
	ni->duplex = DUPLEX_UNKNOWN;
	ni->tx_pending = false;
	ni->irq_masked = false;

	napi_enable(&ni->napi);

	if (ni->irq_rx > 0) {
		ret = request_irq(ni->irq_rx, saturn_ni_irq, 0, "saturn-ni-rx",
				  ni);
		if (ret)
			goto err_napi;
	}
	if (ni->irq_tx > 0) {
		ret = request_irq(ni->irq_tx, saturn_ni_irq, 0, "saturn-ni-tx",
				  ni);
		if (ret)
			goto err_irq_rx;
	}

	phy_start(ndev->phydev);
	netif_start_queue(ndev);
	mod_timer(&ni->poll_timer, jiffies + NI_POLL_JIFFIES);
	return 0;

err_irq_rx:
	if (ni->irq_rx > 0)
		free_irq(ni->irq_rx, ni);
err_napi:
	napi_disable(&ni->napi);
	return ret;
}

static int saturn_ni_stop(struct net_device *ndev)
{
	struct saturn_ni *ni = netdev_priv(ndev);

	netif_stop_queue(ndev);
	phy_stop(ndev->phydev);
	timer_delete_sync(&ni->poll_timer);
	if (ni->irq_tx > 0)
		free_irq(ni->irq_tx, ni);
	if (ni->irq_rx > 0)
		free_irq(ni->irq_rx, ni);
	napi_disable(&ni->napi);

	saturn_ni_mac_enable(ni, false);
	saturn_ni_rmw(ni->ni + XRAM_CFG, 0, XRAM_CFG_RX_DIS | XRAM_CFG_TX_DIS);
	return 0;
}

static const struct net_device_ops saturn_ni_netdev_ops = {
	.ndo_open		= saturn_ni_open,
	.ndo_stop		= saturn_ni_stop,
	.ndo_start_xmit		= saturn_ni_start_xmit,
	.ndo_tx_timeout		= saturn_ni_tx_timeout,
	.ndo_set_rx_mode	= saturn_ni_set_rx_mode,
	.ndo_set_mac_address	= saturn_ni_set_mac_address,
	.ndo_validate_addr	= eth_validate_addr,
	.ndo_eth_ioctl		= phy_do_ioctl_running,
};

static void saturn_ni_get_drvinfo(struct net_device *ndev,
				  struct ethtool_drvinfo *info)
{
	strscpy(info->driver, "saturn-ni", sizeof(info->driver));
}

static int saturn_ni_get_sset_count(struct net_device *ndev, int sset)
{
	return sset == ETH_SS_STATS ? NI_STAT_COUNT : -EOPNOTSUPP;
}

static void saturn_ni_get_strings(struct net_device *ndev, u32 sset, u8 *data)
{
	if (sset == ETH_SS_STATS)
		memcpy(data, ni_stat_names, sizeof(ni_stat_names));
}

static void saturn_ni_get_ethtool_stats(struct net_device *ndev,
					struct ethtool_stats *stats, u64 *data)
{
	struct saturn_ni *ni = netdev_priv(ndev);

	memcpy(data, ni->stats, sizeof(ni->stats));
}

static const struct ethtool_ops saturn_ni_ethtool_ops = {
	.get_drvinfo		= saturn_ni_get_drvinfo,
	.get_link		= ethtool_op_get_link,
	.get_link_ksettings	= phy_ethtool_get_link_ksettings,
	.set_link_ksettings	= phy_ethtool_set_link_ksettings,
	.nway_reset		= phy_ethtool_nway_reset,
	.get_sset_count		= saturn_ni_get_sset_count,
	.get_strings		= saturn_ni_get_strings,
	.get_ethtool_stats	= saturn_ni_get_ethtool_stats,
};

static int saturn_ni_hw_init(struct saturn_ni *ni, struct reset_control *rst)
{
	struct regmap *global;
	u32 val;
	int ret;

	/* Pulse the reset of the NI block and wait for its self-init. */
	ret = reset_control_assert(rst);
	if (ret)
		return ret;
	ret = reset_control_deassert(rst);
	if (ret)
		return ret;

	ret = readl_poll_timeout(ni->ni + NI_INIT_DONE, val,
				 val & NI_INIT_DONE_BIT, 100,
				 NI_INIT_TIMEOUT_US);
	if (ret)
		return dev_err_probe(ni->dev, ret,
				     "block did not come out of reset\n");

	/* Release the interface and the MAC of the port, route it to the CPU. */
	saturn_ni_rmw(ni->ni + NI_INTF_RST, NI_INTF_RST_PORT(ni->port), 0);
	saturn_ni_rmw(ni->ni + NI_STATIC_CFG, NI_STATIC_PORT_TO_CPU,
		      ni->port | NI_STATIC_MIB_MODES);

	global = syscon_regmap_lookup_by_phandle_optional(ni->dev->of_node,
							  "cortina,syscon");
	if (IS_ERR(global))
		return PTR_ERR(global);
	if (global)
		regmap_update_bits(global, GLOBAL_IO_DRIVE,
				   GLOBAL_IO_DRIVE_GMAC,
				   GLOBAL_IO_DRIVE_GMAC_V);

	saturn_ni_mac_enable(ni, false);
	saturn_ni_rmw(ni->ni + XRAM_CFG, 0, XRAM_CFG_RX_DIS | XRAM_CFG_TX_DIS);
	return 0;
}

static int saturn_ni_probe(struct platform_device *pdev)
{
	struct device *dev = &pdev->dev;
	struct reset_control *rst;
	struct net_device *ndev;
	struct phy_device *phy;
	struct saturn_ni *ni;
	u32 port = 3;
	int ret;

	ndev = devm_alloc_etherdev(dev, sizeof(*ni));
	if (!ndev)
		return -ENOMEM;
	SET_NETDEV_DEV(ndev, dev);
	platform_set_drvdata(pdev, ndev);

	ni = netdev_priv(ndev);
	ni->ndev = ndev;
	ni->dev = dev;
	spin_lock_init(&ni->tx_lock);

	of_property_read_u32(dev->of_node, "cortina,port", &port);
	if (port != 3 && port != 4)
		return dev_err_probe(dev, -EINVAL,
				     "only ports 3 and 4 reach the CPU\n");
	ni->port = port;

	ni->ni = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(ni->ni))
		return PTR_ERR(ni->ni);
	ni->pt = ni->ni + NI_PORT(port);
	ni->xram = devm_platform_ioremap_resource(pdev, 1);
	if (IS_ERR(ni->xram))
		return PTR_ERR(ni->xram);

	rst = devm_reset_control_get_optional_exclusive(dev, NULL);
	if (IS_ERR(rst))
		return dev_err_probe(dev, PTR_ERR(rst), "no reset\n");

	/* Both optional: without them the driver polls. */
	ni->irq_rx = platform_get_irq_byname_optional(pdev, "rx");
	ni->irq_tx = platform_get_irq_byname_optional(pdev, "tx");
	if (ni->irq_rx == -EPROBE_DEFER || ni->irq_tx == -EPROBE_DEFER)
		return -EPROBE_DEFER;

	ret = saturn_ni_hw_init(ni, rst);
	if (ret)
		return ret;

	ret = of_get_ethdev_address(dev->of_node, ndev);
	if (ret == -EPROBE_DEFER)
		return ret;
	if (ret)
		eth_hw_addr_random(ndev);
	saturn_ni_set_mac(ni);

	ndev->netdev_ops = &saturn_ni_netdev_ops;
	ndev->ethtool_ops = &saturn_ni_ethtool_ops;
	ndev->watchdog_timeo = NI_TX_TIMEOUT;
	ndev->min_mtu = ETH_MIN_MTU;
	ndev->max_mtu = ETH_DATA_LEN;
	netif_napi_add(ndev, &ni->napi, saturn_ni_poll);
	timer_setup(&ni->poll_timer, saturn_ni_poll_timer, 0);

	phy = of_phy_get_and_connect(ndev, dev->of_node,
				     saturn_ni_adjust_link);
	if (!phy)
		return dev_err_probe(dev, -EPROBE_DEFER, "no PHY\n");
	phy_set_max_speed(phy, SPEED_1000);
	phy_attached_info(phy);

	ret = register_netdev(ndev);
	if (ret) {
		phy_disconnect(phy);
		return ret;
	}

	dev_info(dev, "port %u through the XRAM, %s\n", ni->port,
		 ni->irq_rx > 0 ? "interrupt driven" : "polled");
	return 0;
}

static void saturn_ni_remove(struct platform_device *pdev)
{
	struct net_device *ndev = platform_get_drvdata(pdev);

	unregister_netdev(ndev);
	phy_disconnect(ndev->phydev);
}

static const struct of_device_id saturn_ni_of_match[] = {
	{ .compatible = "cortina,ca8271a-ni" },
	{ /* sentinel */ }
};
MODULE_DEVICE_TABLE(of, saturn_ni_of_match);

static struct platform_driver saturn_ni_driver = {
	.probe = saturn_ni_probe,
	.remove = saturn_ni_remove,
	.driver = {
		.name = "saturn-ni",
		.of_match_table = saturn_ni_of_match,
	},
};
module_platform_driver(saturn_ni_driver);

MODULE_DESCRIPTION("Cortina Access CA8271x network interface, management path");
MODULE_LICENSE("GPL");
