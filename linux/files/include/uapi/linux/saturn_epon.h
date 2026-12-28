/* SPDX-License-Identifier: GPL-2.0-or-later WITH Linux-syscall-note */
/*
 * Control interface of the EPON MAC of the Cortina Access CA8271x:
 * generic netlink family "saturn-epon".
 *
 * Reading the status and the counters needs no privilege. Every other
 * command needs CAP_NET_ADMIN and a session. A session belongs to the
 * netlink socket that opened it; its owner must send a command (the
 * keep-alive when it has nothing else to say) within the timeout it chose.
 * When it does not, or when its socket is released, the transmitter is
 * gated again and what the session had set up is undone: registration,
 * keys, FEC, user traffic.
 *
 * Commands that can lead to a transmission (arming registration, releasing
 * the transmitter, opening user traffic) are refused unless the kernel was
 * built with CONFIG_CORTINA_SATURN_EPON_TX, the PON port node of the device
 * tree has cortina,pon-tx-allowed, and the session was opened with the
 * station address of the unit in SATURN_EPON_A_UNLOCK_MAC. An unlock that
 * cannot be granted fails the opening of the session.
 */
#ifndef _UAPI_LINUX_SATURN_EPON_H
#define _UAPI_LINUX_SATURN_EPON_H

#define SATURN_EPON_FAMILY	"saturn-epon"
#define SATURN_EPON_VERSION	2
#define SATURN_EPON_GROUP	"events"

enum {
	SATURN_EPON_CMD_UNSPEC,
	/*
	 * Reply: UP to TX_ALLOWED, BOARD_GATES, MODULE, DETECTOR, FEC_UP,
	 * FEC_DOWN, UP_QUEUES.
	 */
	SATURN_EPON_CMD_GET_STATUS,
	/* Reply: STATS. */
	SATURN_EPON_CMD_GET_STATS,
	/* TIMEOUT_MS (optional, 500 to 10000, default 3000), UNLOCK_MAC. */
	SATURN_EPON_CMD_SESSION_OPEN,
	SATURN_EPON_CMD_KEEPALIVE,
	SATURN_EPON_CMD_SESSION_CLOSE,
	/* INDEX, ENABLE: arm or take back the MPCP registration. */
	SATURN_EPON_CMD_SET_REGISTRATION,
	/* ENABLE: 0 holds the transmitter off, 1 lets it burst in grants. */
	SATURN_EPON_CMD_SET_LASER,
	/* INDEX, KEY_NUMBER (0 or 1), KEY: a downstream decryption key. */
	SATURN_EPON_CMD_SET_KEY,
	/* INDEX, ENABLE: downstream decryption; disabling forgets the keys. */
	SATURN_EPON_CMD_SET_ENCRYPTION,
	/* INDEX, ENABLE: user traffic of a registered LLID index. */
	SATURN_EPON_CMD_SET_TRAFFIC,
	/* Notification on the "events" group: EVENT, INDEX, LLID, REASON. */
	SATURN_EPON_CMD_EVENT,
	/*
	 * FEC_UP, FEC_DOWN, each optional: the upstream FEC encoder and the
	 * downstream FEC decoder. The encoder is only switched on for a
	 * registered link. Both go back to their state of bring-up (encoder
	 * off, decoder on) when the transmitter is gated again.
	 */
	SATURN_EPON_CMD_SET_FEC,
	/*
	 * INDEX, THRESHOLDS: the thresholds of the queue sets of the REPORT
	 * frames of a registered LLID index, from the first set. Sets that
	 * are not given keep their threshold.
	 */
	SATURN_EPON_CMD_SET_REPORT_THRESHOLDS,
	/*
	 * INDEX, DYING_GASP: the frame the port sends when the supply of the
	 * unit fails, an OAMPDU of at most 64 bytes without its FCS; without
	 * DYING_GASP, none. It is sent only while the index may transmit, and
	 * forgotten when the session ends.
	 */
	SATURN_EPON_CMD_SET_DYING_GASP,
};

enum {
	SATURN_EPON_A_UNSPEC,
	SATURN_EPON_A_UP,		/* u8: the receiver was brought up */
	SATURN_EPON_A_LINK,		/* u8: receiver synchronised */
	SATURN_EPON_A_SIGNAL,		/* u8: optical signal present */
	SATURN_EPON_A_SERDES,		/* u32: status word of the serdes */
	SATURN_EPON_A_AUDIT,		/* u32: transmit gates open now */
	SATURN_EPON_A_TRIPPED,		/* u32: gates found open without cause */
	SATURN_EPON_A_SESSION,		/* u32: netlink port of the owner, 0 */
	SATURN_EPON_A_UNLOCKED,		/* u8 */
	SATURN_EPON_A_ARMED,		/* u8 */
	SATURN_EPON_A_LASER,		/* u8 */
	SATURN_EPON_A_REGISTERED,	/* u8 */
	SATURN_EPON_A_LLID,		/* u16 */
	SATURN_EPON_A_OLT_MAC,		/* 6 bytes */
	SATURN_EPON_A_ENCRYPTED,	/* u32: one bit per LLID index */
	SATURN_EPON_A_TRAFFIC,		/* u32: one bit per LLID index */
	SATURN_EPON_A_TX_BUILT,		/* u8: kernel built with transmit */
	SATURN_EPON_A_TX_ALLOWED,	/* u8: device tree allows transmit */
	SATURN_EPON_A_TIMEOUT_MS,	/* u32 */
	SATURN_EPON_A_UNLOCK_MAC,	/* 6 bytes */
	SATURN_EPON_A_INDEX,		/* u8: LLID index */
	SATURN_EPON_A_ENABLE,		/* u8 */
	SATURN_EPON_A_KEY_NUMBER,	/* u8 */
	SATURN_EPON_A_KEY,		/* 16 bytes, key exchange message order */
	SATURN_EPON_A_EVENT,		/* u8: SATURN_EPON_EV_* */
	SATURN_EPON_A_REASON,		/* u8: SATURN_EPON_DARK_*, or 1 = by OLT */
	SATURN_EPON_A_STATS,		/* SATURN_EPON_STAT_COUNT u32 words */
	SATURN_EPON_A_BOARD_GATES,	/* u32: gates that are not counted */
	SATURN_EPON_A_MODULE,		/* u8: SATURN_EPON_MODULE_* */
	SATURN_EPON_A_DETECTOR,		/* u8: SATURN_EPON_DETECTOR_* */
	SATURN_EPON_A_FEC_UP,		/* u8: upstream FEC encoder */
	SATURN_EPON_A_FEC_DOWN,		/* u8: downstream FEC decoder */
	/* 1 to SATURN_EPON_QUEUE_SETS u16 words, native byte order. */
	SATURN_EPON_A_THRESHOLDS,
	SATURN_EPON_A_UP_QUEUES,	/* u8: upstream queues per LLID index */
	SATURN_EPON_A_DYING_GASP,	/* binary: an OAMPDU, at most 64 bytes */
};

/* Queue sets a REPORT frame can hold. */
#define SATURN_EPON_QUEUE_SETS	4

/*
 * Bits of AUDIT and TRIPPED: one per transmit gate, in the order the driver
 * closes them, then, from bit 24, what the hardware did while gated.
 *
 * A gate is a field the driver writes in full and reads back. Most stop the
 * transmit path inside the SoC. Those of BOARD_GATES do not: an output
 * enable releases a signal instead of holding it inactive, and a dedicated
 * pin may not be routed to the optical module. What they do to the module
 * depends on the board; they are closed like the others and counted for
 * nothing.
 */
#define SATURN_EPON_GATE_OUTPUT_ENABLES	(1 << 0)	/* released, not held */
#define SATURN_EPON_GATE_OPTICAL_POWER	(1 << 1)	/* pin */
#define SATURN_EPON_GATE_POWER_DOWN_PIN	(1 << 2)	/* pin */
#define SATURN_EPON_GATE_SERDES_OUTPUT	(1 << 3)	/* released, not held */
#define SATURN_EPON_GATE_CONTINUOUS	(1 << 4)
#define SATURN_EPON_GATE_TX_1G		(1 << 5)
#define SATURN_EPON_GATE_TX_10G		(1 << 6)
#define SATURN_EPON_GATE_PCS_TESTS	(1 << 7)
#define SATURN_EPON_GATE_ETHERNET_MODE	(1 << 8)
#define SATURN_EPON_GATE_SERDES_MODES	(1 << 9)
#define SATURN_EPON_GATE_SERDES_PATTERN	(1 << 10)
#define SATURN_EPON_GATE_SERDES_TX_TEST	(1 << 11)
#define SATURN_EPON_GATE_BURST_POLARITY	(1 << 12)
#define SATURN_EPON_GATE_REG_START	(1 << 13)
#define SATURN_EPON_GATE_REG_PERMIT	(1 << 14)
#define SATURN_EPON_GATE_OFFLINE	(1 << 15)
#define SATURN_EPON_AUDIT_TX_COUNTER	(1 << 24)	/* MPCP frames of the MAC */
#define SATURN_EPON_AUDIT_REGISTERED	(1 << 25)
#define SATURN_EPON_AUDIT_BURST_COUNTER	(1 << 26)	/* upstream bursts */
#define SATURN_EPON_AUDIT_MPCP_TX	(1 << 27)	/* frames of the MPCP engine */
#define SATURN_EPON_AUDIT_LASER_STUCK	(1 << 28)	/* detector of the SoC */

/* Supply of the optical module. */
enum {
	/* Not controlled by the driver: the module may be powered. */
	SATURN_EPON_MODULE_NO_LINE,
	/*
	 * Held off: the device tree does not state that the module is dark
	 * while the outputs of the SoC are released, or the port is down.
	 */
	SATURN_EPON_MODULE_HELD_OFF,
	SATURN_EPON_MODULE_ON,
	/* Cut after something was found wrong. */
	SATURN_EPON_MODULE_CUT,
};

/* Detector of the SoC for a laser that stays on. */
enum {
	SATURN_EPON_DETECTOR_OFF,
	/* It fires with the module without supply: not watching the laser. */
	SATURN_EPON_DETECTOR_UNUSABLE,
	SATURN_EPON_DETECTOR_WATCHING,
};

enum {
	SATURN_EPON_EV_LINK_DOWN,
	SATURN_EPON_EV_LINK_UP,
	SATURN_EPON_EV_REGISTERED,
	SATURN_EPON_EV_DEREGISTERED,
	SATURN_EPON_EV_DARK,
	SATURN_EPON_EV_TRIPPED,
};

enum {
	SATURN_EPON_DARK_CLOSED,
	SATURN_EPON_DARK_DEAD_MAN,
	SATURN_EPON_DARK_OWNER_GONE,
	SATURN_EPON_DARK_DEREGISTERED,
	SATURN_EPON_DARK_SHUTDOWN,
};

/* Words of SATURN_EPON_A_STATS, native byte order. */
enum {
	SATURN_EPON_STAT_SERDES_STATUS,
	SATURN_EPON_STAT_MAC_STATUS,
	SATURN_EPON_STAT_LINK_10G,
	SATURN_EPON_STAT_MPCP_LOCAL_TIME,
	SATURN_EPON_STAT_MPCP_RX_FRAMES,
	SATURN_EPON_STAT_CTRL_RX_FRAMES,
	SATURN_EPON_STAT_CTRL_TX_FRAMES,
	SATURN_EPON_STAT_DOWNSTREAM_GOOD,
	SATURN_EPON_STAT_DOWNSTREAM_ERRORS,
	SATURN_EPON_STAT_FEC_GOOD,
	SATURN_EPON_STAT_FEC_ERRORS,
	SATURN_EPON_STAT_FEC_CORRECTED,
	SATURN_EPON_STAT_FEC_UNCORRECTED,
	/* Raw counter words 0 and 1 of the MAC, each packing several counts. */
	SATURN_EPON_STAT_PORT_RX_0,
	SATURN_EPON_STAT_PORT_RX_1,
	SATURN_EPON_STAT_PORT_TX_0,
	SATURN_EPON_STAT_PORT_TX_1,
	SATURN_EPON_STAT_LLID0_RX_0,
	SATURN_EPON_STAT_LLID0_RX_1,
	SATURN_EPON_STAT_LLID0_TX_0,
	SATURN_EPON_STAT_LLID0_TX_1,
	SATURN_EPON_STAT_LLID0_RX_ENCRYPTED,
	/* Upstream bursts built, MPCP frames sent by the engine. */
	SATURN_EPON_STAT_TX_BURSTS,
	SATURN_EPON_STAT_MPCP_TX_FRAMES,
	/* Pins of the optical module and their events, as the SoC sees them. */
	SATURN_EPON_STAT_MODULE_PINS,
	SATURN_EPON_STAT_MODULE_EVENTS,
	/* MPCP frames received with an unknown opcode, on LLID index 0. */
	SATURN_EPON_STAT_MPCP_RX_UNKNOWN,
	/* Grants dropped, eight counters of one byte. */
	SATURN_EPON_STAT_GRANT_DROP_0,
	SATURN_EPON_STAT_GRANT_DROP_1,
	SATURN_EPON_STAT_COUNT,
};

#endif /* _UAPI_LINUX_SATURN_EPON_H */
