// SPDX-License-Identifier: GPL-2.0-or-later

//! Register map of the network engine, as offsets into its 64 KiB window.
//!
//! Names follow the public register descriptions of the CA8271A; a name that
//! only says where a register is (`REG_xxx`) marks one whose role is not
//! established and which is programmed with the value the engine is known to
//! work with.

#![allow(dead_code)]

/// Size of the register window.
pub(crate) const NE_SIZE: usize = 0x10000;

pub(crate) const fn bit(n: u32) -> u32 {
    1 << n
}

/// A mask covering bits `hi` down to `lo`.
pub(crate) const fn mask(hi: u32, lo: u32) -> u32 {
    (((1u64 << (hi - lo + 1)) - 1) as u32) << lo
}

// Indirect table access, common to every table of the engine.
pub(crate) const TBL_START: u32 = bit(31);
pub(crate) const TBL_WRITE: u32 = bit(30);
pub(crate) const TBL_POLLS: u32 = 10_000;

// Logical ports.
pub(crate) const PORT_PON: u32 = 7;
pub(crate) const PORT_CPU0: u32 = 0x10;
/// The layer-3 engine as a destination of the layer-2 engine, for frames
/// that come from the WAN side and from the LAN side. Frames it hands back
/// carry the same numbers as their source.
pub(crate) const PORT_L3_WAN: u32 = 0x18;
pub(crate) const PORT_L3_LAN: u32 = 0x19;
/// Destination the layer-3 engine gives the frames it routes to LLID index
/// 0 of the PON. It is no port: the layer-2 engine, which gets these frames
/// back, turns it into the logical port of the index or into the sink (see
/// [`L2FE_DPB`]).
pub(crate) const PORT_PON_FWD: u32 = 0x1c;
/// A destination that leads nowhere.
pub(crate) const PORT_SINK: u32 = 0x1f;
/// Logical port of LLID index 0 of the PON; the others follow.
pub(crate) const PORT_PON_LLID0: u32 = 0x20;
/// Upstream queue, among the eight of an LLID index, of every frame the
/// CPU sends to the PON: the OAM of the link, and the user traffic of the
/// CPU.
pub(crate) const PON_CONTROL_QUEUE: u32 = 7;
pub(crate) const PORT_COUNT: u32 = 64;

// ---- Layer-2 forwarding engine (0x1000) ----

pub(crate) const L2FE_PIPELINE_CFG: usize = 0x1004;
pub(crate) const L2FE_PIPELINE_CYCLES: u32 = mask(5, 1);
pub(crate) const L2FE_PIPELINE_1P_IF_POP: u32 = bit(6);
/// Destinations that the table below is looked up for: those whose three
/// upper bits are this value.
pub(crate) const L2FE_DPB_CTRL: usize = 0x1104;
pub(crate) const DPB_CTRL_PATTERN: u32 = mask(2, 0);
pub(crate) const L2FE_NI2PP_CNT: usize = 0x11b8;
pub(crate) const L2FE_REG_1D4: usize = 0x11d4;
pub(crate) const L2FE_IPPB: usize = 0x11d8;
pub(crate) const L2FE_ILPB: usize = 0x11e0;
pub(crate) const L2FE_ILPB_WORDS: usize = 5;
/// ILPB word 1.
pub(crate) const ILPB1_SA_MOVE_DIS_FWD: u32 = bit(28);
pub(crate) const ILPB1_STATION_MOVE_EN: u32 = bit(29);
pub(crate) const ILPB1_STP_MODE: u32 = mask(31, 30);
pub(crate) const ILPB1_STP_FORWARD: u32 = 3 << 30;
pub(crate) const ILPB1_STP_FORWARD_NO_LEARN: u32 = 2 << 30;
/// ILPB word 4.
pub(crate) const ILPB4_WAN_IND: u32 = bit(10);
/// Behaviour by destination: what the engine does with a frame that comes
/// in with a destination already set, by the three lower bits of that
/// destination and the class of the frame. One data word.
pub(crate) const L2FE_DPB: usize = 0x11f8;
pub(crate) const DPB_COS: u32 = mask(2, 0);
pub(crate) const DPB_LDPID: u32 = mask(8, 3);
pub(crate) const DPB_LDPID_SHIFT: u32 = 3;
/// The frame skips the forwarding decision and goes to the destination and
/// the class of the entry.
pub(crate) const DPB_BYPASS: u32 = bit(9);

pub(crate) const L2FE_VLAN_FWD_CFG: usize = 0x1404;
pub(crate) const L2FE_UNKNOWN_VLAN_FWD_ENA: u32 = bit(1);
pub(crate) const L2FE_SA_LEARN_FWD_CFG: usize = 0x1408;
pub(crate) const L2FE_SA_LIMIT_FWD_CFG: usize = 0x140c;
pub(crate) const L2FE_LEARN_CFG: usize = 0x1410;
pub(crate) const L2FE_VLAN_MODE_CFG: usize = 0x1414;
pub(crate) const L2FE_ELPB: usize = 0x1420;
pub(crate) const ELPB_LAN: u32 = 0x18_0007;
pub(crate) const ELPB_WAN: u32 = 0x18_000f;
pub(crate) const L2FE_MEMSHIP_CFG: usize = 0x1500;
pub(crate) const L2FE_RX_UNKNOWN_VLAN_CFG: usize = 0x1508;
pub(crate) const L2FE_TX_UNKNOWN_VLAN_STP_CFG: usize = 0x150c;
pub(crate) const L2FE_TX_UNKNOWN_VLAN_CFG: usize = 0x1510;
pub(crate) const L2FE_MMSHP_CHK_ID_MAP: usize = 0x1554;
pub(crate) const L2FE_PORT_MMSHP_CHK: usize = 0x155c;
pub(crate) const L2FE_ARB_CTRL: usize = 0x1600;
pub(crate) const ARB_CTRL_DBUF_SEL: u32 = bit(1);
pub(crate) const ARB_CTRL_USE_HDR_A_DBUF_EN: u32 = bit(8);
pub(crate) const ARB_CTRL_PORT7_EMPTY_WAIT: u32 = mask(30, 26);
pub(crate) const ARB_CTRL_KEEP_O_LSPID_FOR_MC: u32 = bit(31);
pub(crate) const L2FE_ARB_MC_FIB: usize = 0x162c;
pub(crate) const MC_FIB3_COS1: u32 = 1 << 1;
pub(crate) const MC_FIB3_WAN_DST: u32 = bit(13);
pub(crate) const MC_FIB3_COS_CMD: u32 = bit(14);
pub(crate) const MC_FIB3_KEEP_O_LSPID: u32 = bit(15);
pub(crate) const L2FE_ARB_PDPID_MAP: usize = 0x1650;
pub(crate) const L2FE_REG_700: usize = 0x1700;
pub(crate) const L2FE_TX_TPID: usize = 0x1704;
pub(crate) const L2FE_PE2TM_CNT: usize = 0x1730;
pub(crate) const L2FE_REG_74C: usize = 0x174c;
pub(crate) const L2FE_PE_DROP_STTS: usize = 0x1750;
pub(crate) const L2FE_VLAN_FIB: [usize; 3] = [0x1a0c, 0x1a28, 0x1a44];
pub(crate) const VLAN_FIB_ENTRIES: u32 = 128;
pub(crate) const VLAN_FIB2_STP_FORWARD: u32 = 3 << 17;
pub(crate) const L2FE_FDB_CTRL: usize = 0x1c00;
/// Not the reset value: the settings of the software in service (CPU
/// option mode, overwrite on hash collision, station move window).
pub(crate) const FDB_CTRL_VENDOR: u32 = 0x8e9f_8ff9;
pub(crate) const FDB_CTRL_LRN_DIS: u32 = bit(22);
pub(crate) const L2FE_FDB_AGING_CFG: usize = 0x1c04;
/// Ageing start value of the entries software learns (bits 7:0), 2 at
/// reset. Not a learning mode.
pub(crate) const L2FE_FDB_SW_AGING_START: usize = 0x1cc0;

// ---- Layer-2 traffic manager (0x2000) ----

pub(crate) const L2TM_REG_010: usize = 0x2010;
pub(crate) const L2TM_QM_EQ_CFG: usize = 0x2208;
pub(crate) const L2TM_QM_THRESHOLD: usize = 0x2210;
pub(crate) const L2TM_QM_PRVT_PROFILE: usize = 0x2218;
pub(crate) const L2TM_QM_FREE_CNT: usize = 0x2234;
pub(crate) const L2TM_ES_CTRL: usize = 0x2300;
pub(crate) const L2TM_ES_PORT_VOQ_ENA: usize = 0x2304;
pub(crate) const L2TM_REG_418: usize = 0x2418;

// ---- Layer-3 engine (0x3000) ----
//
// Reading or writing any of these while the block is held in reset or
// powered down stalls the bus: see the two bits of the system controller at
// the end of this file.

/// Egress interfaces: three data words.
pub(crate) const L3FE_EGRESS_IF: usize = 0x3000;
/// One bit of the end-of-initialisation set of the layer-2 engine.
pub(crate) const L3FE_REG_0AC: usize = 0x30ac;
pub(crate) const L3FE_REG_0D4: usize = 0x30d4;
/// What the register takes for WAN port `wan`.
pub(crate) const fn l3fe_reg_0d4(wan: u32) -> u32 {
    wan << 17 | 0x81_3133
}
pub(crate) const L3FE_REG_0F4: usize = 0x30f4;
pub(crate) const L3FE_REG_0F4_VALUE: u32 = 0xa;
pub(crate) const L3FE_REG_0F8: usize = 0x30f8;
pub(crate) const L3FE_REG_0F8_VALUE: u32 = 0x600;
/// Keys of the classifier rules: eleven data words, 32 entries per
/// profile. A rule with a full key takes two entries, the first of which
/// has an even index.
pub(crate) const L3FE_CLS_KEY: usize = 0x3300;
pub(crate) const L3FE_CLS_RULES_PER_PROFILE: u32 = 32;
/// The results of the rule whose full key starts at entry `entry`: two of
/// the eight its two entries have.
pub(crate) const fn l3fe_cls_rule_fib(entry: u32) -> u32 {
    8 * (entry >> 1) + 4
}
/// Results of the classifier: seven data words. The results of the frames
/// no rule matches follow the 256 results of the rules, four per profile.
pub(crate) const L3FE_CLS_FIB: usize = 0x3330;
pub(crate) const fn l3fe_cls_default(profile: u32) -> u32 {
    0x100 | profile << 2
}
/// First stage: control, map from destination port to profile, the four
/// profiles (three words each) and the table that gives a source port its
/// profile (one data word).
pub(crate) const L3FE_STG0_CTRL: usize = 0x3380;
pub(crate) const L3FE_STG0_DEST_MAP: usize = 0x3384;
pub(crate) const fn l3fe_stg0_profile(p: usize) -> usize {
    0x3388 + 0xc * p
}
pub(crate) const L3FE_STG0_PROFILE_IDX: usize = 0x33b8;
/// The four MTUs of the packet editor, two per register (bits 13:0 and
/// 29:16), 1500 each at reset (read on the board). An egress interface or
/// an action may name one of them; a routed packet longer than the one it
/// is checked against is dropped (cause 47, "PE: MTU check fail"), and
/// nothing fragments it. Whether a packet whose egress interface and
/// action name none is checked, and against which, is not established.
pub(crate) const L3FE_PE_MTU: [usize; 2] = [0x3558, 0x355c];
pub(crate) const L3FE_PE_MTU_FIELDS: u32 = mask(29, 16) | mask(13, 0);
pub(crate) const L3FE_PE_MTU_MAX: u32 = mask(13, 0);
pub(crate) const fn l3fe_pe_mtu(mtu: u32) -> u32 {
    mtu << 16 | mtu
}
/// IPv4-in-IPv6 tunnels: ten data words.
pub(crate) const L3FE_TUNNEL: usize = 0x3594;
/// What left through egress interface `i`, for the first 64 of them, with
/// `i` as the index of the access: bytes of the frames without their FCS,
/// tag and outer header included (low word, high word), frames to one
/// station, frames to several, then bytes (two words) and frames dropped.
/// Reading clears nothing.
pub(crate) const L3FE_PE_TX_IFID_CNT: usize = 0x35fc;
pub(crate) const L3FE_PE_TX_IFID_CNT_WORDS: usize = 7;
/// Frames dropped, by cause: the access register takes the cause, the
/// count is read from the second data word.
pub(crate) const L3FE_DROP_PKT: usize = 0x35c0;
pub(crate) const L3FE_DROP_PKT_LO: usize = 0x35c8;
pub(crate) const L3FE_DROP_CAUSES: u32 = 64;

// Exact match table of the layer-3 engine.
/// Set: 2048 entries with actions of 192 bits. Clear: 1024 entries with
/// actions of 384 bits.
pub(crate) const L3FE_HL_SIZE: usize = 0x3d00;
pub(crate) const L3FE_HL_SIZE_2048: u32 = bit(0);
/// Profile `p`: number of key masks tried (3:0), one bit per mask whose
/// entries carry actions of the second type (15:8), and four default
/// actions (19:16 and up, four bits each), the first two for the first
/// type.
pub(crate) const fn l3fe_hl_profile_ctrl(p: usize) -> usize {
    0x3d04 + 0xc * p
}
pub(crate) const fn l3fe_hl_profile_ctrl_value(masks: u32, default: [u32; 4]) -> u32 {
    masks | default[0] << 16 | default[1] << 20 | default[2] << 24 | default[3] << 28
}
/// Profile `p`: index of the fifth to the eighth key mask tried, then of
/// the first four; one byte each.
pub(crate) const fn l3fe_hl_profile_masks_hi(p: usize) -> usize {
    0x3d08 + 0xc * p
}
pub(crate) const fn l3fe_hl_profile_masks_lo(p: usize) -> usize {
    0x3d0c + 0xc * p
}
/// Profile `p`: the groups its actions of the first and of the second type
/// are made of.
pub(crate) const fn l3fe_hl_profile_groups(p: usize) -> usize {
    0x3dac + 4 * p
}
pub(crate) const fn l3fe_hl_profile_groups_type1(p: usize) -> usize {
    0x3de4 + 4 * p
}
/// Groups of the actions of profile 14, which has no other register.
pub(crate) const L3FE_HL_PROFILE14_GROUPS: usize = 0x3e1c;
/// Groups default action `i` is made of.
pub(crate) const fn l3fe_hl_default_groups(i: usize) -> usize {
    0x3e20 + 4 * i
}
/// Period of the ageing of entries, in units of 0xe000 clock cycles.
pub(crate) const L3FE_HL_AGE_PERIOD: usize = 0x3e60;
/// The period the driver runs the table with. With it the age of an entry
/// no frame matches was seen to go down by three in ten seconds: an idle
/// entry that starts at [`HL_AGE_START`] dies after some 45 seconds, later
/// than a flow table gives up an idle flow.
pub(crate) const L3FE_HL_AGE_PERIOD_FLOWS: u32 = 0x4_0000;
/// Units in one second of a 250 MHz clock, rounded, and the largest period.
/// The software in service sets the period from a duration this way; the
/// age of an entry then goes down by one every eighteenth of that duration
/// or so.
pub(crate) const L3FE_HL_AGE_PERIOD_SECOND: u32 = 4360;
pub(crate) const L3FE_HL_AGE_PERIOD_MAX: u32 = mask(29, 0);
/// Access to the memories of the table: the memory, the half of a wide
/// entry and the index go with the usual start and write bits. Data word 0
/// is in the last of the six data registers.
pub(crate) const L3FE_HL_ACCESS: usize = 0x3e64;
pub(crate) const L3FE_HL_DATA0: usize = 0x3e7c;
pub(crate) const HL_MEM_KEY_MASK: u32 = 0x0000;
pub(crate) const HL_MEM_HASH: u32 = 0x1000;
pub(crate) const HL_MEM_ACTION: u32 = 0x3000;
pub(crate) const HL_MEM_DEFAULT_ACTION: u32 = 0x5000;
/// Ages of the sixteen ways of a bucket, four bits each, in two words. An
/// age of zero makes the entry invalid; 15 never ages.
pub(crate) const HL_MEM_AGE: u32 = 0x6000;
pub(crate) const HL_AGE_STATIC: u32 = 15;
/// Age of an entry that is meant to age: the one it starts with, and the
/// one the engine gives it back when a frame matches it.
pub(crate) const HL_AGE_START: u32 = 14;
pub(crate) const HL_SECOND_HALF: u32 = bit(10);
/// Clears the memories; the two bits read back as zero when done.
pub(crate) const L3FE_HL_MEM_INIT: usize = 0x3e80;
pub(crate) const L3FE_HL_MEM_INIT_START: u32 = 3;
pub(crate) const L3FE_HL_REG_E84: usize = 0x3e84;
pub(crate) const L3FE_HL_REG_E84_VALUE: u32 = 0xd0;
/// Written last.
pub(crate) const L3FE_HL_REG_E88: usize = 0x3e88;
pub(crate) const L3FE_HL_REG_E88_VALUE: u32 = 3;

// ---- Network interface block (0x4000) ----

pub(crate) const NI_INIT_DONE: usize = 0x4004;
pub(crate) const NI_INIT_DONE_BIT: u32 = bit(1);
pub(crate) const NI_INTF_RST: usize = 0x4008;
pub(crate) const NI_STATIC_CFG: usize = 0x400c;
pub(crate) const NI_PKT_LEN_CFG: usize = 0x4020;
pub(crate) const NI_PKT_STORE_CFG: usize = 0x4024;
pub(crate) const NI_MAX_PKT: u32 = 12000;
pub(crate) const NI_MIN_PKT: u32 = 64;
pub(crate) const NI_RXMUX_CTRL: usize = 0x40a4;
pub(crate) const NI_RXMUX_FC_THRESHOLD: usize = 0x40b8;
pub(crate) const NI_INTERNAL_PORT_ID_CFG: usize = 0x41c8;
pub(crate) const NI_L3FE_DEMUX_48_63: usize = 0x41d8;
pub(crate) const NI_L3FE_DQ_DEMUX_48_63: usize = 0x41e8;
pub(crate) const NI_REG_1F8: usize = 0x41f8;
pub(crate) const NI_MCE: usize = 0x4ac4;
pub(crate) const NI_MCE_ENTRIES: u32 = 256;

/// XFI PCS reset bit of `NI_INTF_RST` for XFI port `x` (0 or 1).
pub(crate) const fn ni_xfi_pcs_rst(x: u32) -> u32 {
    bit(17 - x)
}

// XGE MAC, one per XFI port.
pub(crate) const fn xge(x: u32) -> usize {
    0x4b80 + 0x100 * x as usize
}
pub(crate) const XGE_CMN_CONFIG: usize = 0x00;
pub(crate) const XGE_CMN_IN_SERVICE: u32 = 0x14;
/// Stopping a MAC is holding it in reset: its state and counters are lost.
pub(crate) const XGE_CMN_RX_RESET: u32 = bit(14);
pub(crate) const XGE_CMN_TX_RESET: u32 = bit(15);
pub(crate) const XGE_RX_CONFIG: usize = 0x04;
pub(crate) const XGE_RX_PROMISC: u32 = bit(0);
pub(crate) const XGE_RX_DROP_SHORT: u32 = bit(1);
pub(crate) const XGE_RX_LEN_CHK_EN: u32 = bit(6);
pub(crate) const XGE_RX_LEN_CHK_EN_PAD: u32 = bit(8);
pub(crate) const XGE_RX_FCS_CHK_EN: u32 = bit(9);
pub(crate) const XGE_MAC_ADDR0: usize = 0x14;
pub(crate) const XGE_FRAME_LEN_MAX: usize = 0x30;
pub(crate) const XGE_MISC_CONFIG: usize = 0xa8;
pub(crate) const XGE_MISC_10G: u32 = 0xff;
pub(crate) const XGE_MISC_LOWRATE: u32 = 0x8000_00ff;

// ---- XFI PCS (0x5000), one per XFI port ----

pub(crate) const fn pcs(x: u32) -> usize {
    0x5000 + 0x800 * x as usize
}
pub(crate) const PCS_SPEED_CTRL: usize = 0x000;
pub(crate) const PCS_SPEED_CODE: u32 = mask(2, 0);
/// Named "auto-negotiation complete"; cleared then set after the speed
/// code, which is what makes the PCS take the code.
pub(crate) const PCS_SPEED_AN_COMPLETE: u32 = bit(15);
/// Serdes lines the PCS drives from this register: the reset of the bit
/// error counter and that of the out-of-band detector are taken under
/// register control, then the latter is released.
pub(crate) const PCS_SERDES_LINES: usize = 0x00c;
pub(crate) const PCS_LINES_TAKEN: u32 = 0x1800;
pub(crate) const PCS_LINES_OOB_RELEASED: u32 = 0x3800;
pub(crate) const PCS_SXG_INTR_CFG: usize = 0x01c;
pub(crate) const PCS_SXG_INTR_CFG_B31: u32 = bit(31);
pub(crate) const PCS_LINKSPDCTL: usize = 0x05c;
/// Enable of the 1G PCS; with bit 4, its 2.5 Gbit/s variant.
pub(crate) const PCS_LINKSPDCTL_1G: u32 = bit(0);
pub(crate) const PCS_LINKSPDCTL_1G_HISGMII: u32 = 0x11;
/// Reset of the 1G PCS, set at reset and left set at 10 Gbit/s.
pub(crate) const PCS_LINKSPDCTL_PCS1G_RESET: u32 = bit(31);
pub(crate) const PCS_STS_204: usize = 0x204;
pub(crate) const PCS_STATUS_10G: usize = 0x280;
pub(crate) const PCS_STATUS_10G_LINK: u32 = bit(12);
pub(crate) const PCS_STATUS_1G: usize = 0x404;
pub(crate) const PCS_STATUS_1G_LINK: u32 = bit(2);
pub(crate) const PCS_MODE_45C: usize = 0x45c;
pub(crate) const PCS_MODE_45C_2G5: u32 = 0x14;

// ---- Queue manager of the CPU ports (0x7000) ----

pub(crate) const QM_GLB: usize = 0x7000;
pub(crate) const QM_RMU0_CTRL: usize = 0x7104;
pub(crate) const QM_RMU0_RX_EN: u32 = bit(31);
pub(crate) const QM_ES_CTRL: usize = 0x7108;
pub(crate) const QM_ES_ENABLE: u32 = bit(31) | 0xff00;
pub(crate) const QM_EPP_INT_EN: usize = 0x710c;
pub(crate) const QM_REFILL_INT_EN: usize = 0x7114;
/// Pool profile `n`: the two pools a destination port takes its buffers
/// from, four bits each.
pub(crate) const fn qm_eq_profile(n: usize) -> usize {
    0x7124 + 4 * n
}
/// Pool profile of each of the sixteen destination ports: the eight CPU
/// ports, then the eight through which frames leave for the front ports.
pub(crate) const QM_DEST_PORT_EQ_CFG: usize = 0x7144;
pub(crate) const QM_DEST_PORTS_CPU: core::ops::Range<usize> = 0..8;
pub(crate) const QM_DEST_PORTS_FRONT: core::ops::Range<usize> = 8..16;
pub(crate) const QM_PORT_HEAD_ROOM: usize = 0x7184;
pub(crate) const fn qm_eq(e: u32) -> usize {
    0x71a4 + 0x14 * e as usize
}
pub(crate) const QM_EQ_CFG0: usize = 0x00;
pub(crate) const QM_EQ_CFG0_EN: u32 = bit(0);
/// Start of the memory of a pool the hardware manages itself.
pub(crate) const QM_EQ_CFG0_ADDR: u32 = mask(31, 7);
pub(crate) const QM_EQ_CFG1: usize = 0x04;
/// Number of buffers, and the first buffer identifier.
pub(crate) const QM_EQ_CFG1_COUNT_SHIFT: u32 = 16;
pub(crate) const QM_EQ_CFG2: usize = 0x08;
pub(crate) const QM_EQ_CFG2_CPU_EQ: u32 = bit(3);
pub(crate) const QM_EQ_CFG2_SIZE_2048: u32 = 5;
pub(crate) const QM_EQ_CFG3: usize = 0x0c;
pub(crate) const QM_EQ_CFG3_AXI: u32 = 0x2000_0020;
pub(crate) const QM_EQ_CFG4: usize = 0x10;
pub(crate) const QM_INACTIVE_BID: usize = 0x72e4;
pub(crate) const QM_INACTIVE_BID_VALID: u32 = bit(31);
pub(crate) const QM_INACTIVE_BID_COUNT: u32 = mask(13, 0);
pub(crate) const QM_PUSH_STATUS: usize = 0x7324;
pub(crate) const QM_PUSH_READY: u32 = bit(31);
pub(crate) const QM_PUSH: usize = 0x7328;
pub(crate) const QM_EQ_LOAD: usize = 0x7364;
pub(crate) const QM_ES_VOQ_ENA: usize = 0x7380;
pub(crate) const QM_ES_VOQ_ENA_COUNT: usize = 48;
pub(crate) const QM_CPU_EPP_CFG: usize = 0x74cc;
pub(crate) const QM_REG_4EC: usize = 0x74ec;
pub(crate) const QM_EPP_FIFO_PROFILE: usize = 0x74f0;
pub(crate) const QM_EPP_FIFO_STATUS: usize = 0x7510;
pub(crate) const QM_EPP_FIFO_CFG: usize = 0x7518;
pub(crate) const QM_LOAD_KEY: usize = 0x7648;
pub(crate) const QM_LOAD_KEY_VALUE: u32 = 0x0510_2013;
/// State of pool `e`: three words.
pub(crate) const fn qm_eq_monitor(e: u32) -> usize {
    0x764c + 0x10 * e as usize
}
pub(crate) const QM_RX_PKT_CNT: usize = 0x774c;
pub(crate) const QM_TX_PKT_CNT: usize = 0x7758;
pub(crate) const QM_NO_BUF_DROP_CNT: usize = 0x778c;
pub(crate) const QM_FE_DROP_CNT: usize = 0x7790;
pub(crate) const QM_INIT_STATUS: usize = 0x77a8;
pub(crate) const QM_INIT_DONE: u32 = bit(30);
pub(crate) const QM_FIFO_WRPTR: usize = 0x8000;
pub(crate) const QM_FIFO_RDPTR: usize = 0x8100;
pub(crate) const QM_FIFO_PADDR_START: usize = 0x8200;
pub(crate) const QM_FIFO_PTR: u32 = mask(23, 0);

/// Receive descriptor: one little-endian word per buffer.
pub(crate) const RXD_ADDR: u32 = mask(31, 7);
pub(crate) const RXD_EOP: u32 = bit(6);
pub(crate) const RXD_SOP: u32 = bit(4);
pub(crate) const RXD_EQID: u32 = mask(3, 0);

// ---- Buffer manager (0x9000) ----

pub(crate) const FBM_CTRL: usize = 0x9000;
pub(crate) const FBM_REG_004: usize = 0x9004;
pub(crate) const FBM_REG_00C: usize = 0x900c;
pub(crate) const FBM_REG_010: usize = 0x9010;

// ---- CPU transmit DMA (0xa000) ----

pub(crate) const LSO_CTRL: usize = 0xa000;
pub(crate) const LSO_AXI_USER_SEL0: usize = 0xa014;
pub(crate) const LSO_AXI_USER_PAT: usize = 0xa018;
pub(crate) const fn lso_vp(vp: u32) -> usize {
    0xa100 + 0xa0 * vp as usize
}
pub(crate) const LSO_VP_CONTROL: usize = 0x00;
pub(crate) const LSO_VP_TXQ_ACCESS: usize = 0x04;
pub(crate) const LSO_VP_TXQ_DATA1: usize = 0x08;
pub(crate) const LSO_VP_TXQ_DATA0: usize = 0x0c;
pub(crate) const LSO_VP_TXQ_WRPTR: usize = 0x18;
pub(crate) const LSO_VP_TXQ_RDPTR: usize = 0x1c;
pub(crate) const LSO_VP_REG_060: usize = 0x60;
pub(crate) const LSO_VP_REG_06C: usize = 0x6c;
pub(crate) const LSO_VP_REG_074: usize = 0x74;
pub(crate) const LSO_SS_CTRL: usize = 0xa900;
pub(crate) const LSO_AXIM2_CONFIG: usize = 0xad80;
pub(crate) const LSO_REG_E04: usize = 0xae04;

/// Transmit descriptor, word 1.
pub(crate) const TXD_HEADER_BLOCK: u32 = 0x4100_0000 | (16 << 8);
pub(crate) const TXD_LAST: u32 = bit(29);

/// CPU tag, word 1.
pub(crate) const TAG1_COS: u32 = mask(2, 0);
pub(crate) const TAG1_LDPID_SHIFT: u32 = 3;
pub(crate) const TAG1_LSPID_SHIFT: u32 = 9;
pub(crate) const TAG1_PORT: u32 = 0x3f;
pub(crate) const TAG1_PKT_SIZE_SHIFT: u32 = 15;
pub(crate) const TAG1_PKT_SIZE: u32 = 0x3fff;
pub(crate) const TAG1_FE_BYPASS: u32 = bit(29);
/// CPU tag, word 0.
pub(crate) const TAG0_CPU_FLG: u32 = bit(31);
/// Upstream queue of a frame sent to the PON, and its valid bit.
pub(crate) const TAG0_PON_FLOW_SHIFT: u32 = 18;
pub(crate) const TAG0_PON_FLOW_VALID: u32 = bit(16);

// ---- XFI serdes (0xc000), one per XFI port ----

pub(crate) const fn serdes(x: u32) -> usize {
    0xc000 + 0x1000 * x as usize
}
pub(crate) const SERDES_SIZE: u32 = 0x1000;
pub(crate) const SERDES_RG_028: usize = 0x028;
/// Enable of a clock amplifier, cleared once the lane runs.
pub(crate) const SERDES_RG_028_CLK_AMP_EN: u32 = bit(15);
pub(crate) const SERDES_RG_104: usize = 0x104;
pub(crate) const SERDES_RG_104_RX_EN: u32 = bit(19);
/// What a table may set in the register: everything below the receiver
/// enable, the receiver idle override (20) and the serdes power (21).
pub(crate) const SERDES_RG_104_TABLE_MASK: u32 = 0x37_ffff;
pub(crate) const SERDES_RG_STATUS: usize = 0x11c;
/// Clock of the lane ready. It is with a link and without one: it tells a
/// dead lane, not a working one.
pub(crate) const SERDES_CLK_RDY: u32 = bit(2);
/// No signal at the receiver.
pub(crate) const SERDES_RXIDLE: u32 = bit(1);
pub(crate) const SERDES_RG_134: usize = 0x134;
/// Equalisers: the decision feedback one (bit 24) first, then the linear
/// one (bit 25) with it.
pub(crate) const SERDES_RG_134_DFE: u32 = 0x0103_0c00;
pub(crate) const SERDES_RG_134_DFE_LEQ: u32 = 0x0303_0c00;

// ---- System controller, outside the window ----

/// Block resets: the layer-3 engine is held in reset while its bit is set.
pub(crate) const SOC_BLOCK_RESET: u32 = 0x28;
pub(crate) const SOC_BLOCK_RESET_L3FE: u32 = bit(3);
/// The layer-3 engine is powered down while its bit is set.
pub(crate) const SOC_CONFIG: u32 = 0x48;
pub(crate) const SOC_CONFIG_L3FE_PD: u32 = bit(18);
