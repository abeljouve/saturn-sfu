/* SPDX-License-Identifier: GPL-2.0-or-later WITH Linux-syscall-note */
/*
 * What the layer-3 engine of the Cortina Access CA8271x routed for each
 * station of the local network: generic netlink family "saturn-flow".
 *
 * Only the frames the engine routed are counted. What the CPU forwards is
 * not: the first packets of every connection, those the engine does not
 * take, and what the device itself sends or receives.
 *
 * Bytes are those of the IP packets, headers included. The Ethernet header,
 * a tag, and the outer header of an IPv4-in-IPv6 tunnel are taken out.
 *
 * A station is the Ethernet address a flow is sent to in the local network.
 * What is behind another router counts for that router. The first 128
 * stations that have flows are told apart. A station without flows keeps
 * its totals until its place is needed for another: they are then added to
 * those of no station, and start from zero when it comes back. Totals also
 * start from zero with the accounting.
 *
 * There is no way to change anything through this family. Reading needs
 * CAP_NET_ADMIN, for the answer names the stations of the network.
 */
#ifndef _UAPI_LINUX_SATURN_FLOW_H
#define _UAPI_LINUX_SATURN_FLOW_H

#include <linux/types.h>

#define SATURN_FLOW_FAMILY	"saturn-flow"
#define SATURN_FLOW_VERSION	1

enum {
	SATURN_FLOW_CMD_UNSPEC,
	/*
	 * No attribute. Reply: ENABLED, then with the accounting on
	 * UNATTRIBUTED and one STATION per station, in no order. One message
	 * carries all of them, of 8 KiB at most.
	 */
	SATURN_FLOW_CMD_GET_STATIONS,
};

enum {
	SATURN_FLOW_A_UNSPEC,
	SATURN_FLOW_A_ENABLED,		/* u8: the accounting is on */
	SATURN_FLOW_A_STATION,		/* struct saturn_flow_station */
	/*
	 * struct saturn_flow_counts: what was routed for flows that share an
	 * egress interface, those that enter a tunnel among them unless the
	 * driver may copy tunnels, for stations beyond the 128 and for those
	 * that lost their place. What comes from an address whose station is
	 * not known yet is told once it is, or here once its flows are gone.
	 */
	SATURN_FLOW_A_UNATTRIBUTED,

	__SATURN_FLOW_A_MAX,
};

#define SATURN_FLOW_A_MAX (__SATURN_FLOW_A_MAX - 1)

/*
 * Attributes are aligned on four bytes: copy these structures out before
 * reading their fields.
 */
struct saturn_flow_counts {
	__u64 down_bytes;	/* to the local network */
	__u64 down_packets;
	__u64 up_bytes;		/* from it */
	__u64 up_packets;
};

/* Some flows of the station were counted in UNATTRIBUTED, by way. */
#define SATURN_FLOW_DOWN_INCOMPLETE	(1 << 0)
#define SATURN_FLOW_UP_INCOMPLETE	(1 << 1)

struct saturn_flow_station {
	struct saturn_flow_counts counts;
	__u32 flows;		/* flows the engine has now, both ways */
	__u8 mac[6];
	__u8 incomplete;	/* SATURN_FLOW_*_INCOMPLETE */
	__u8 reserved[5];
};

#endif /* _UAPI_LINUX_SATURN_FLOW_H */
