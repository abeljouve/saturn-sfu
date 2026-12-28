// SPDX-License-Identifier: GPL-2.0-or-later

//! EPON MAC of the CA8271x: transmit gates, receive-only bring-up and the
//! control state machine.
//!
//! A PON is a shared medium: an ONU that transmits outside the windows the
//! OLT grants it disturbs every other subscriber of the splitter. No hardware
//! switch independent of the SoC is known to hold the laser of the optical
//! module off on the boards this driver was written for: the restraint is
//! made of registers. Everything here is therefore organised around one
//! rule: **the port comes up dark, stays dark, and falls back to dark**.
//!
//! "Dark" is defined by the [`GATES`] table. Every gate is a field the
//! driver imposes in full, writes to its closed value and reads back; none
//! is left to a reset value or to a serdes profile. What closing a gate
//! achieves differs ([`Hold`]), and only the first kind is counted as a
//! restraint:
//!
//! - *logic*: the transmit path is stopped at its source, inside the SoC.
//!   Two independent levels are made of such gates, each enough on its own:
//!   the **transmitter** (both MAC transmitters off, no loopback, no
//!   continuous laser, no test pattern or test mode in the MAC, the PCS or
//!   the serdes, polarities of the laser control as in service) and **MPCP**
//!   (registration never started and not permitted, grants not honoured,
//!   every LLID index offline: an ONU that is not registered is never
//!   granted a window);
//! - *released output*: an output enable. Closed, the SoC stops driving the
//!   burst-enable or transmit-disable signal; it does not hold it inactive.
//!   What the optical module then sees is set by pull resistors of the
//!   board and of the module;
//! - *pin*: a level on a dedicated pin of the SoC, which a board may or may
//!   not route to the module.
//!
//! The last two are closed like the others, but they are no restraint
//! until someone has measured what they do on a given board, and the driver
//! says so wherever it reports its gates.
//!
//! Outside the SoC:
//!
//! - the transmit-disable pin of the optical module, on boards that route
//!   it to a GPIO, is held asserted;
//! - the supply of the module is the last thing switched on, after every
//!   gate has been written and read back, and only on a board whose
//!   description states that the module stays dark while the outputs of the
//!   SoC are released ([`Config::dark_when_released`]). Without that
//!   statement the default is a module without supply: a state that depends
//!   on no pull resistor, and in which nothing is received either. The
//!   supply is cut again if a gate is ever found open without cause.
//!
//! A watch runs beside the gates ([`Pon::tick`]): three independent
//! counters of what the MAC transmits, the registration map, and, where a
//! board wires it, the detector of the SoC for a laser that stays on. Any of
//! them moving while nothing is armed trips the port. The counters count
//! what the MAC builds, gated or not: when a registration ends, the MAC
//! still answers the grants it had been given, behind the closed gates, and
//! the counters are given a bounded time to come to rest before they are
//! watched again.
//!
//! The light itself is watched too, on the line by which the optical module
//! tells that it transmits. An ONU in service lights its laser in short
//! bursts, inside its grants; one that holds it on jams the PON for every
//! other subscriber. A sampler outside this file reads the line about a
//! thousand times a second and reports a run of samples that lasts longer
//! than a limit ([`LaserRun`]): the port then trips, armed or not, as soon
//! as it is told ([`Pon::laser_check`]) and at the latest at the next tick.
//! The sampler must be running for anything to be armed ([`LaserWatch`]):
//! a port that is armed when it stops goes dark.
//!
//! Another gate, outside the MAC, belongs to the forwarding engine: the
//! logical PON port of an LLID index is routed to a sink until the index is
//! registered, and again as soon as the port goes dark. While it is
//! registered the OAM frames of the link must reach the MAC; whether
//! anything else may is the switch of the user traffic. The network device
//! of the port obeys it ([`Pon::user_traffic`]), and so does the forwarding
//! engine for the frames it routes to the index by itself, through a switch
//! of its own ([`Hw::forward`]): open only while the index is registered
//! with its user traffic open, closed before the route whenever the port
//! goes dark.
//!
//! Both switches of the forwarding engine are read back after every write
//! and by every audit ([`Hw::routes`]), and compared with what the state
//! allows. A switch that does not read back closed when it was closed takes
//! the whole port dark, the route behind it included; a port that still
//! cannot show both closed trips. One the state does not know of, opened
//! from outside the driver, trips the port as a gate would.
//!
//! The gates are only lifted by [`Pon::arm`], [`Pon::laser`] and
//! [`Pon::set_traffic`], which do not exist unless the kernel is built with
//! `CONFIG_CORTINA_SATURN_EPON_TX`, and which then need, all at once: the
//! board description to allow it, a live control session that proved it knows
//! which unit it is talking to, and a clean record. The session is a dead
//! man's switch: when its owner stops showing up or goes away, the port goes
//! dark again.
//!
//! Arming also sets up what a registration needs to hold: the framing of the
//! upstream transmitter, and the upstream controller, which queues the
//! frames of the link, builds its bursts inside the grants of the MPCP engine
//! and fills its REPORT frames. None of that is a gate: without a grant the
//! controller sends nothing. It is undone, by the reset of the controller,
//! whenever the port goes dark.
//!
//! This file depends on nothing but `core`. The hardware is reached through
//! the [`Hw`] trait, so that the same code runs in the kernel and, with a
//! simulated register file that can fail at any point, on a build machine
//! (`rustc --test epon_core.rs`).

#[cfg(test)]
#[path = "epon_core_test.rs"]
mod tests;

// ---- Registers ----

/// A register: an offset in the EPON block, or in the SoC control block.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reg {
    Epon(u32),
    Soc(u32),
}

impl core::fmt::Debug for Reg {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Epon(off) => write!(f, "EPON+{off:#06x}"),
            Soc(off) => write!(f, "SoC+{off:#06x}"),
        }
    }
}
use Reg::{Epon, Soc};

/// Size of the EPON block, from the global registers to the PON serdes.
pub(crate) const EPON_SIZE: usize = 0xb000;

const fn bit(n: u32) -> u32 {
    1 << n
}

const fn mask(hi: u32, lo: u32) -> u32 {
    (u32::MAX >> (31 - hi)) & !(bit(lo) - 1)
}

// SoC control block.
pub(crate) const SOC_EPON_CNTL: u32 = 0x004;
const EPON_CNTL_RESETS: u32 = mask(3, 0) | mask(6, 5) | mask(11, 8);
const EPON_CNTL_CORESEC_RESETS: u32 = mask(6, 5);
const EPON_CNTL_ONU_MODE: u32 = mask(17, 16);
const EPON_CNTL_ETHERNET_MODE: u32 = bit(18);
/// Dedicated lines of the optical module: a power-down output and a
/// detector of a laser that stays on. The pin function they need is not
/// selected at reset, and nothing tells which pins of a board they reach.
pub(crate) const SOC_OPT_CTRL: u32 = 0x010;
const OPT_TX_POWER_DOWN: u32 = bit(0);
const OPT_STUCK_DETECT: u32 = bit(1);
/// Lets the hardware act on its own when the detector fires. What it then
/// does is not established and its name can be read both ways: never set.
const OPT_STUCK_HW_ACTION: u32 = bit(2);
/// Interrupt status of the optical module lines, write 1 to clear.
pub(crate) const SOC_OPT_INTERRUPT: u32 = 0x018;
const OPT_INT_STUCK_ON: u32 = bit(8);
const OPT_INT_STUCK_OFF: u32 = bit(9);
const SOC_OPT_INT_ENABLE: u32 = 0x01c;
/// Levels of the status pins of the optical module.
pub(crate) const SOC_OPT_STATUS: u32 = 0x020;
/// The module says it transmits (transmit signal detect). High in short
/// bursts while registered, low otherwise.
pub(crate) const OPT_STATUS_TX_DETECT: u32 = bit(1);
pub(crate) const SOC_PON_CNTL: u32 = 0x024;
const PON_CNTL_EPON_MODE: u32 = bit(0);
const PON_CNTL_SERDES_RST_N: u32 = bit(1);
const PON_CNTL_SERDES_REG_RST_N: u32 = bit(2);
const PON_CNTL_PTP_RST_N: u32 = bit(3);
/// Upstream and downstream controllers. A set bit lets the controller run,
/// as the software that drives this hardware uses them.
const PON_CNTL_PUC_RUN: u32 = bit(8);
const PON_CNTL_PDC_RUN: u32 = bit(9);
pub(crate) const SOC_CLOCK_PON: u32 = 0x9004;
/// Output enable of the burst-enable signal of the serdes. At 0 the output
/// is not driven.
const CLOCK_PON_BEN_OEN: u32 = bit(4);
/// Supply of the analog part of the serdes.
const CLOCK_PON_SERDES_POWER: u32 = bit(5);

// Global registers of the EPON block.
pub(crate) const GLB_STATUS: u32 = 0x0010;
const STATUS_PCS_SYNC_XG: u32 = bit(1);
const GLB_STATIC_CFG: u32 = 0x0014;
const STATIC_LASER_ALWAYS_ON: u32 = bit(1);
/// Polarity of the laser control of the MAC. Clear at reset and in service.
const STATIC_LASER_POLARITY: u32 = bit(2);
const STATIC_PDC_THROTTLE_DIS: u32 = bit(20);
const GLB_ONU_MAC_HI: u32 = 0x0018;
const GLB_ONU_MAC_LO: u32 = 0x001c;
const GLB_CORESEC10_CFG: u32 = 0x0020;
const CORESEC_RX_MODE: u32 = mask(1, 0);
const CORESEC_RX_AES_CTR: u32 = 1;
const CORESEC_RX_OFF: u32 = 3;
/// FEC of the 10G PCS: transmit encoder off, mode of the receive decoder.
const GLB_XGPCS_FEC_CFG: u32 = 0x0024;
const XGPCS_FEC_TX_OFF: u32 = bit(0);
const XGPCS_FEC_RX_MODE: u32 = mask(5, 4);
const XGPCS_FEC_RX_OFF: u32 = 1 << 4;
const XGPCS_FEC_RX_ON: u32 = 2 << 4;
/// Upstream bursts built by the upstream controller.
pub(crate) const GLB_BURST_COUNT: u32 = 0x0058;
const GLB_LLID_TABLE: u32 = 0x0064;
const LLID_ENTRIES: u32 = 63;
const LLID_VALUE: u32 = mask(15, 0);
const LLID_FLAG: u32 = bit(22);
const LLID_VALID: u32 = bit(23);
const GLB_LLID_CMD_DATA: u32 = 0x0164;
const GLB_LLID_CMD: u32 = 0x0168;
const GLB_BC_LLID_CFG: u32 = 0x0170;
const GLB_MISC_CTRL: u32 = 0x0180;
/// Output enables of the burst-enable and transmit-disable signals, active
/// low: at 1 the output is released, not driven inactive.
const MISC_TX_BURST_OEN: u32 = bit(0);
const MISC_TX_DIS_OEN: u32 = bit(1);
const MISC_OUTPUTS_RELEASED: u32 = MISC_TX_BURST_OEN | MISC_TX_DIS_OEN;
/// Power-down of the optical transmitter and its polarity: one field. The
/// polarity is 1 at reset and 0 in service.
const MISC_DIS_OPT_POWER: u32 = bit(4);
const MISC_DIS_OPT_POWER_POLARITY: u32 = bit(5);
const MISC_OPT_POWER: u32 = MISC_DIS_OPT_POWER | MISC_DIS_OPT_POWER_POLARITY;

// Counters, indirect.
const MIB_CTL: u32 = 0x0604;
const MIB_RX_CMD: u32 = 0x0608;
const MIB_RX_DATA: u32 = 0x060c;
const MIB_TX_CMD: u32 = 0x0620;
const MIB_TX_DATA: u32 = 0x0624;
const MIB_GO: u32 = bit(31);
/// Index of the counters of the port, after those of the 32 LLID indexes.
const MIB_PORT: u32 = 32;

// 1G MAC: the upstream transmitter in 10G down / 1G up mode.
const MAC1G_TX_CFG: u32 = 0x0834;
const MAC1G_TX_ENA: u32 = bit(0);
/// Empties the transmit FIFO instead of sending it. Clear in service.
const MAC1G_TX_DRAIN: u32 = bit(3);
/// Polarity of the laser control of the 1G MAC. Clear at reset and in
/// service.
const MAC1G_LASER_POLARITY: u32 = bit(18);

// Fixed settings of the time block.
const TIME_RTT_COMP_RX: u32 = 0x0f08;
const TIME_RTT_COMP_TX: u32 = 0x0f0c;

// 10G MAC.
const XMAC_TX_CFG: u32 = 0x1004;
const XMAC_TX_ENA: u32 = bit(3);
/// Inter-packet gap, in bytes, and its two short-gap flags.
#[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
const XMAC_TX_IPG: u32 = mask(18, 12);
const XMAC_RX2TX_LOOPBACK: u32 = bit(7);
/// Test modes of the burst generator.
const XMAC_TX_BURST_TEST: u32 = bit(25) | bit(31);
const XMAC_RX_CFG: u32 = 0x10b4;
const XMAC_RX_ENA: u32 = bit(7);
const XMAC_RX_FLOWCTRL: u32 = bit(9);
const XMAC_RX_PSIZE_MAX: u32 = mask(30, 17);
const XMAC_RX_TIME_ADJUST: u32 = 0x10bc;
const XMAC_RX_DROP: u32 = 0x1250;
/// Every receive filter but the one tied to the key exchange mode.
const XMAC_RX_DROP_ALL: u32 = mask(19, 13) | mask(27, 26) | bit(29);
const XMAC_RX_DROP_OAM_SEC: u32 = bit(28);
/// Control words of the two counters of MPCP frames: an LLID to match, a
/// latch, a clear and the match enable.
const XMAC_RX_COUNT_CTRL: u32 = 0x1288;
pub(crate) const XMAC_CTRL_FRAMES_RX: u32 = 0x128c;
const XMAC_TX_COUNT_CTRL: u32 = 0x12a0;
pub(crate) const XMAC_CTRL_FRAMES_TX: u32 = 0x12a4;
const COUNT_LLID: u32 = mask(15, 0);
const COUNT_LATCH: u32 = bit(16);
const COUNT_CLEAR: u32 = bit(17);
const COUNT_MATCH: u32 = bit(18);

// 10G PCS.
const XGPCS_TX_CTRL: u32 = 0x130c;
/// Forced line codes, transmit loopback, error injection and the test
/// patterns of the 10G PCS transmitter.
const XGPCS_TX_TESTS: u32 = mask(1, 0) | bit(5) | mask(14, 7);
#[cfg(any(test, CONFIG_CORTINA_SATURN_EPON_TX))]
const XGPCS_TX_BUS_SWAP: u32 = bit(2);
#[cfg(any(test, CONFIG_CORTINA_SATURN_EPON_TX))]
const XGPCS_TX_LASER_DELAY: u32 = mask(20, 16);
/// Polarity of the laser control of the 10G PCS: set in service, clear at
/// reset.
const XGPCS_TX_LASER_POLARITY: u32 = bit(24);
/// Seed of the transmit scrambler pattern.
const XGPCS_TX_SEED_1: u32 = 0x132c;
const XGPCS_TX_SEED_0: u32 = 0x1330;
const XGPCS_RX_CTRL: u32 = 0x137c;
pub(crate) const XGPCS_FEC_GOOD: u32 = 0x1384;
pub(crate) const XGPCS_FEC_ERR: u32 = 0x1388;
pub(crate) const XGPCS_FEC_CORR: u32 = 0x1398;
pub(crate) const XGPCS_FEC_UNCORR: u32 = 0x139c;
const XGPCS_LINK_DETECT_CFG: u32 = 0x13cc;
pub(crate) const XGPCS_LINK_STATUS: u32 = 0x13d0;

// 10G encryption core, receive side.
const SEC_SA_READY: u32 = 0x1434;
const SEC_RX_SA_CMD: u32 = 0x1438;
const SEC_RX_SA_KEY0: u32 = 0x143c;
const SEC_RX_SA_KEY1: u32 = 0x145c;
const SEC_RX_SA_CTRL: u32 = 0x1484;
const SEC_RX_SA_WRITE_MASK: u32 = 0x1488;
const SEC_RX_GLB_CFG: u32 = 0x14d0;
const SEC_KEY_EXCHANGE_MODE: u32 = bit(1);
const SEC_RX_LLID_SA_CMD: u32 = 0x14ec;
const SEC_RX_LLID_SA_DATA: u32 = 0x14f0;
const SEC_RX_STATS_CMD: u32 = 0x14f4;
const SEC_RX_PKT_ENCRYPTED: u32 = 0x151c;

// MPCP engine.
const MPCP_IRQ_STATUS: u32 = 0x2000;
/// A REGISTER frame was received, whatever it says.
const MPCP_IRQ_REGISTER_RX: u32 = bit(1);
const MPCP_IRQ_GATE_TIMEOUT: u32 = bit(2);
const MPCP_IRQ_MPCP_TIMEOUT: u32 = bit(3);
const MPCP_IRQ_TIME_DRIFT: u32 = bit(6);
const MPCP_IRQ_ENABLE: u32 = 0x2004;
#[cfg(any(test, CONFIG_CORTINA_SATURN_EPON_TX))]
const MPCP_REG_INDEX: u32 = 0x2008;
const MPCP_REG_START: u32 = 0x200c;
const MPCP_REG_BITMAP: u32 = 0x2014;
const MPCP_CFG0: u32 = 0x2020;
const MPCP_CFG1: u32 = 0x2024;
/// Registration started by the engine itself when it comes up.
const CFG1_REGISTRATION_INIT: u32 = bit(0);
const CFG1_DIRECT_REGISTRATION: u32 = bit(1);
/// Grants are not honoured.
const CFG1_DIS_GRANTING: u32 = bit(7);
const CFG1_DEREG_EN: u32 = mask(18, 16);
const CFG1_CLR_PERMIT: u32 = bit(30);
const CFG1_LLID_EN: u32 = bit(31);
const MPCP_GRANT_CFG_1G: u32 = 0x2028;
const MPCP_GRANT_CFG_10G: u32 = 0x202c;
const MPCP_LASER_TIME: u32 = 0x203c;
const MPCP_TIMER_THRESHOLDS: u32 = 0x204c;
const MPCP_REGISTER_TIMER: u32 = 0x2050;
pub(crate) const MPCP_LOCAL_TIME: u32 = 0x209c;
const MPCP_OLT_MAC_HI: u32 = 0x20a0;
const MPCP_OLT_MAC_LO: u32 = 0x20a4;
/// Synchronisation times. A transmit parameter: only written when a
/// registration is armed.
#[cfg(any(test, CONFIG_CORTINA_SATURN_EPON_TX))]
const MPCP_SYNC_TIME_CFG: u32 = 0x20d0;
const MPCP_OFFLINE: u32 = 0x20e0;
/// Grants the engine dropped, eight counters of one byte.
pub(crate) const MPCP_GRANT_DROP_0: u32 = 0x20bc;
pub(crate) const MPCP_GRANT_DROP_1: u32 = 0x20c0;
pub(crate) const MPCP_RX_PKTS: u32 = 0x2100;
/// MPCP frames sent by the engine.
pub(crate) const MPCP_TX_PKTS: u32 = 0x2104;

// ---- Registers of the transmit path ----

/// What only a kernel built to transmit writes: the framing of the 1G
/// transmitter, its FEC, and the upstream controller.
#[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
mod txreg {
    use super::{bit, mask};

    /// The 1G transmitter encodes FEC.
    pub(super) const MISC_TX_FEC_1G: u32 = bit(19);

    /// FEC of the 1G MAC: decoder and encoder enables.
    pub(super) const MAC1G_FEC_CTRL: u32 = 0x0810;
    pub(super) const FEC_1G_DECODE: u32 = bit(0);
    pub(super) const FEC_1G_ENCODE: u32 = bit(1);

    /// Framing of the 1G transmitter: eight-byte preamble, inter-packet gap (0
    /// is 12 bytes), order of the preamble CRC, regeneration of the frame
    /// check sequence switched off, frames limited to the maximum size.
    pub(super) const MAC1G_TX_FRAMING: u32 =
        bit(1) | mask(21, 20) | mask(23, 22) | bit(25) | MAC1G_TX_SIZE_LIMIT;
    pub(super) const MAC1G_TX_SIZE_LIMIT: u32 = bit(30);
    /// Maximum frame sizes of the 1G MAC, receive above transmit.
    pub(super) const MAC1G_FRAME_SIZE: u32 = 0x0838;
    pub(super) const MAC1G_RX_CFG: u32 = 0x088c;
    /// The maximum size grows by the length of the tags of a frame.
    pub(super) const MAC1G_MAX_SIZE_WITH_TAGS: u32 = bit(8);

    // Upstream controller: the queues of each LLID index, the bursts built
    // from them inside the grants and the content of the REPORT frames. Its
    // reset is its own, and takes all of this back to reset values.
    /// Queue table, one entry per LLID index, indirect: command, then five
    /// data words. Per queue a byte (valid bit and upstream queue number) in
    /// the two last words and a weight byte in the three first; the third from
    /// last also holds the scheduling mode and the valid bit of the entry.
    pub(super) const PUC_QUEUES_CMD: u32 = 0x8000;
    pub(super) const PUC_QUEUES_DATA_4: u32 = 0x8004;
    pub(super) const PUC_QUEUES_DATA_3: u32 = 0x8008;
    pub(super) const PUC_QUEUES_DATA_2: u32 = 0x800c;
    pub(super) const PUC_QUEUES_DATA_1: u32 = 0x8010;
    pub(super) const PUC_QUEUES_DATA_0: u32 = 0x8014;
    pub(super) const PUC_QUEUES_WEIGHTED: u32 = bit(0);
    pub(super) const PUC_QUEUES_VALID: u32 = bit(4);
    pub(super) const PUC_QUEUE_VALID: u32 = bit(7);
    /// Busy flag and write flag of the indirect accesses of the controller.
    pub(super) const PUC_GO: u32 = bit(31);
    pub(super) const PUC_WRITE: u32 = bit(30);
    /// How LLID indexes and queues share the upstream queues: 2 is eight
    /// queues for each of sixteen indexes.
    pub(super) const PUC_QUEUE_LAYOUT: u32 = 0x804c;
    /// Burst builder: per-frame overhead, scheduling mode, word alignment,
    /// overhead of the 1G FEC in the payload, smallest window left worth
    /// using.
    pub(super) const PUC_BURST_CFG: u32 = 0x8050;
    pub(super) const BURST_FRAME_OVERHEAD: u32 = mask(5, 0);
    pub(super) const BURST_SCHEDULE_MODE: u32 = bit(8);
    pub(super) const BURST_WORD_ALIGNED: u32 = bit(12);
    pub(super) const BURST_FEC_1G: u32 = bit(20);
    pub(super) const BURST_MIN_WINDOW: u32 = mask(31, 27);
    /// REPORT frames: number of queue sets less one, which sets hold totals,
    /// the two other report formats, overhead of the 1G FEC.
    pub(super) const PUC_REPORT_CFG: u32 = 0x8054;
    pub(super) const REPORT_QUEUE_SETS: u32 = mask(1, 0);
    pub(super) const REPORT_FEC_1G: u32 = bit(20);
    pub(super) const REPORT_FIRST_SET_TOTAL: u32 = bit(24);
    pub(super) const REPORT_LAST_SET_TOTAL: u32 = bit(28);
    pub(super) const REPORT_OTHER_FORMATS: u32 = bit(30) | bit(31);
    /// Thresholds of the queue sets of a REPORT: sets 1 and 2, then 3 and 4.
    pub(super) const PUC_REPORT_THRESHOLDS: u32 = 0x8078;
    /// The buffer memory of the controller is initialised.
    pub(super) const PUC_BUFFERS_STATUS: u32 = 0x8088;
    pub(super) const PUC_BUFFERS_READY: u32 = bit(0);
    /// What the controller checks and counts.
    pub(super) const PUC_CFG: u32 = 0x808c;
    pub(super) const PUC_CFG_CRC: u32 = mask(1, 0);
    pub(super) const PUC_CFG_COUNT: u32 = mask(18, 16);
    /// Which of the three buffer limits each upstream queue obeys, two bits
    /// per queue, sixteen queues per word; then the three limits.
    pub(super) const PUC_LIMIT_SELECT: u32 = 0x8090;
    pub(super) const PUC_LIMITS: u32 = 0x80a0;
    /// Backpressure towards the queue manager of the forwarding engine:
    /// enable, drop instead, threshold.
    pub(super) const PUC_BACKPRESSURE: u32 = 0x80b4;
    pub(super) const BACKPRESSURE_ENABLE: u32 = bit(0);
    pub(super) const BACKPRESSURE_DROP: u32 = bit(4);
    pub(super) const BACKPRESSURE_THRESHOLD: u32 = mask(30, 16);
    /// Queue of the forwarding engine each upstream queue holds back,
    /// indirect.
    pub(super) const PUC_BACKPRESSURE_MAP_CMD: u32 = 0x80b8;
    pub(super) const PUC_BACKPRESSURE_MAP_DATA: u32 = 0x80bc;
    pub(super) const PUC_BACKPRESSURE_MAP_ENTRIES: u32 = 64;
    pub(super) const PUC_IRQ_ENABLE: u32 = 0x80c4;
    /// The shaper of the controller is initialised.
    pub(super) const PUC_STATUS: u32 = 0x8110;
    pub(super) const PUC_SHAPER_READY: u32 = bit(31);

    /// The buffer limits of the upstream queues, in buffers, and the limit
    /// each queue of an index obeys, from its lowest queue: the values of the
    /// software in service.
    pub(super) const UPSTREAM_LIMITS: [u32; 3] = [0x5000, 0x800, 0x400];
    pub(super) const UPSTREAM_LIMIT_OF_QUEUE: [u32; 8] = [1, 2, 2, 2, 2, 3, 3, 3];

    /// What the counters of the downstream controller count.
    pub(super) const PDC_COUNT_CFG: u32 = 0x9000;
}
#[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
use txreg::*;

/// Upstream queues of an LLID index.
pub(crate) const UPSTREAM_QUEUES: u8 = 8;
/// Queue sets a REPORT can hold, each with its threshold.
pub(crate) const REPORT_QUEUE_SET_MAX: usize = 4;
// Downstream controller.
pub(crate) const PDC_GOOD_PKTS: u32 = 0x9004;
pub(crate) const PDC_ERROR_PKTS: u32 = 0x9008;
const PDC_CTRL: u32 = 0x9014;
const PDC_MAP_CMD: u32 = 0x9020;
const PDC_MAP_DATA_0: u32 = 0x9024;
const PDC_MAP_DATA_1: u32 = 0x9028;
const PDC_MAP_ENTRIES: u32 = 128;

// PON serdes. Its registers have a reset of their own and are 16 bits wide.
const PSDS_PAGE: u32 = 0xa000;
/// End of the analog registers, the only ones a profile may write.
const PSDS_PROFILE_END: u32 = 0x200;
/// Transmitter settings: among them test enables, a laser control override
/// and a forced connection, which stay clear.
const PSDS_TX_ANALOG: u32 = 0x08c;
const PSDS_TX_ANALOG_TESTS: u32 = bit(2) | bit(3) | bit(5) | bit(11);
/// Burst-enable output stage: drive, output type and a two-bit polarity
/// select. The whole register belongs to the driver.
const PSDS_BURST_STAGE: u32 = 0x090;
const PSDS_BURST_STAGE_ALL: u32 = mask(5, 0);
/// Drive and output type of the stage, as at reset and in service.
const PSDS_BURST_STAGE_FIXED: u32 = bit(2) | 1;
const PSDS_BURST_SELECT_SHIFT: u32 = 4;
/// Offset calibration of the receiver equaliser. It runs on its own once
/// the lane leaves reset; the driver then freezes what it found (see
/// [`Pon::serdes_calibrate`]).
///
/// Calibration control: the mode of the calibration loop and the code it
/// starts from.
const PSDS_CAL_CTRL: u32 = 0xa100;
const CAL_MODE: u32 = mask(5, 4);
/// The loop holds the start code.
const CAL_MODE_HOLD: u32 = 1 << 4;
/// The loop is stopped on the frozen values.
const CAL_MODE_FROZEN: u32 = 3 << 4;
const CAL_START: u32 = mask(11, 8);
/// Offset of the summer, then of the six samplers, two per register.
const PSDS_OFFSET_SUMMER: u32 = 0xa128;
const OFFSET_SUMMER: u32 = mask(7, 0);
const PSDS_OFFSET_SAMPLERS: u32 = 0xa12c;
const OFFSET_SAMPLER_EVEN: u32 = mask(12, 8);
const OFFSET_SAMPLER_ODD: u32 = mask(4, 0);
/// Which offsets are taken from the registers above instead of the loop:
/// one bit per sampler, then the summer offset.
const PSDS_OFFSET_CTRL: u32 = 0xa138;
const OFFSET_MANUAL_SAMPLER: u32 = bit(8);
const OFFSET_MANUAL_SUMMER: u32 = bit(14);
const PSDS_SUMMER_CTRL: u32 = 0xa14c;
const SUMMER_MANUAL: u32 = bit(15);
/// Selector of the value shown by the coefficient monitor, and a second
/// field the start code is read back from.
const PSDS_COEF_SELECT: u32 = 0xa1b0;
const COEF_SELECT: u32 = mask(5, 0);
const COEF_SELECT_START: u32 = 0x0d;
const COEF_SELECT_SUMMER: u32 = 0x0e;
const COEF_SELECT_SAMPLER: u32 = 0x22;
const COEF_START_SHIFT: u32 = 8;
/// Coefficient monitor: the value the selector names, read only.
const PSDS_COEF_MONITOR: u32 = 0xa260;
const COEF_DATA_SHIFT: u32 = 5;
const COEF_DATA: u32 = 0xff;
/// End of the control registers a list of settings may write, after the
/// analog ones: enables, receiver control, bit orders, monitor.
const PSDS_CONTROL_END: u32 = 0x238;
/// Receiver control: power-down and enable.
const PSDS_RX_CTRL: u32 = 0xa208;
const PSDS_RX_POWER_DOWN: u32 = bit(11);
const PSDS_RX_ENABLE: u32 = bit(15);
/// Settings that are given time after they are written, by offset in the
/// page: the gains of the recovery loop, the receiver and lane controls,
/// the gearbox.
const PSDS_SLOW_SETTINGS: core::ops::RangeInclusive<u32> = 0x200..=0x218;
const PSDS_SLOW_SETTLE_MS: u32 = 100;
/// Time the supply of the serdes is given before its lanes are enabled.
const PSDS_POWER_SETTLE_MS: u32 = 50;
/// Enables of the lanes: zero while the serdes is powered up, then the
/// value of the settings in service.
const PSDS_LANE_CTRL: u32 = 0xa20c;
pub(crate) const PSDS_STATUS: u32 = 0xa214;
const PSDS_LOS: u32 = bit(0);
const PSDS_CLK_RX: u32 = bit(10);
const PSDS_CLK_TX: u32 = bit(11);
const PSDS_CLK_RDY: u32 = mask(12, 10);
/// Set while a signal is detected. It follows the loss-of-signal input and
/// does not tell that the data is recovered.
const PSDS_BER_NOTIFY: u32 = bit(15);
/// Gearbox: bit orders, and transmit test modes that stay off: the pattern
/// generator, two loopbacks and the continuous mode of the laser.
const PSDS_GEARBOX: u32 = 0xa218;
const GEARBOX_RX_ORDER_SHIFT: u32 = 4;
const GEARBOX_TX_TESTS: u32 = bit(1) | bit(13) | bit(14) | bit(15);
/// Pattern generator: transmit mode and error injection.
const PSDS_PATTERN_CTRL: u32 = 0xa21c;
const PATTERN_TX: u32 = mask(6, 0);
/// Clock enables of the monitor of the serdes.
const PSDS_MONITOR_CTRL: u32 = 0xa234;
const MONITOR_CLK156: u32 = bit(0);

/// Ticks the MAC is given to drop a registration that was taken back, and
/// its transmit counters to come to rest.
const LINGER_TICKS: u32 = 50;
/// Consecutive ticks without a transmit counter moving after which the MAC
/// is taken to be at rest.
const QUIET_TICKS: u32 = 5;

/// Ticks between two readings of the receive counters: a second.
const COUNT_TICKS: u32 = 10;
/// Readings between two reports of MPCP frames nobody knows: a minute.
const UNKNOWN_REPORT: u32 = 60;

/// Receive counters that restart from zero each time they are read.
pub(crate) const RX_RESTARTING: [u32; 7] = [
    MPCP_RX_PKTS,
    PDC_GOOD_PKTS,
    PDC_ERROR_PKTS,
    XGPCS_FEC_GOOD,
    XGPCS_FEC_ERR,
    XGPCS_FEC_CORR,
    XGPCS_FEC_UNCORR,
];

/// Reads allowed before an indirect access is declared stuck.
const POLL_TRIES: u32 = 1000;

/// Ticks a signal is given to settle before the receiver of the serdes is
/// restarted on it, and ticks between two restarts after that.
const RESTART_SETTLE_TICKS: u32 = 3;
const RESTART_RETRY_TICKS: u32 = 30;

/// Number of LLID indexes of the MAC.
pub(crate) const LLID_INDEXES: u8 = 32;

// ---- Transmit gates ----

/// Which of the two independent restraints a gate belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Level {
    /// The transmit path: MAC, PCS, serdes and the lines to the module.
    Transmitter,
    /// The MPCP engine: no registration, no grant, no burst.
    Mpcp,
}

/// What closing a gate does, which decides whether it counts as a
/// restraint.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Hold {
    /// Logic of the SoC: the transmit path is stopped at its source,
    /// whatever the board.
    Logic,
    /// A level driven on a dedicated pin. Whether that pin is routed to the
    /// optical module, and with which polarity, is board wiring: not
    /// counted.
    Pin,
    /// An output enable. Closed, the signal is released, not driven
    /// inactive: what the module then sees is set by the pull resistors of
    /// the board and of the module. Not counted.
    Released,
}

/// When a gate may hold another value than its dark one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Open {
    /// Never: these bits are the same dark and transmitting.
    Never,
    /// While a registration is armed and the transmitter is released, in
    /// the mode given or in both.
    Laser(u32, Option<Mode>),
    /// While a registration is armed.
    Armed(u32),
    /// While a registration is armed: every index offline but that one.
    ArmedIndex,
}

/// One transmit gate: the bits of a register and the value that keeps the
/// transmitter off. Every bit of the mask is imposed by the driver, dark or
/// not: none is left to its reset value or to a serdes profile.
pub(crate) struct Gate {
    pub(crate) reg: Reg,
    pub(crate) mask: u32,
    pub(crate) dark: u32,
    pub(crate) open: Open,
    pub(crate) level: Level,
    pub(crate) hold: Hold,
    pub(crate) name: &'static str,
}

/// The transmit gates, in the order they are closed: the lines to the
/// module first, then the sources of the transmit path, then MPCP.
pub(crate) const GATES: [Gate; 16] = [
    Gate {
        reg: Epon(GLB_MISC_CTRL),
        mask: MISC_OUTPUTS_RELEASED,
        dark: MISC_OUTPUTS_RELEASED,
        open: Open::Laser(0, None),
        level: Level::Transmitter,
        hold: Hold::Released,
        name: "burst-enable and transmit-disable outputs",
    },
    Gate {
        // Power-down asserted with the polarity of the configuration in
        // service: with the polarity of reset, the same two bits would
        // describe the level that powers the transmitter.
        reg: Epon(GLB_MISC_CTRL),
        mask: MISC_OPT_POWER,
        dark: MISC_DIS_OPT_POWER,
        open: Open::Laser(0, None),
        level: Level::Transmitter,
        hold: Hold::Pin,
        name: "optical transmitter power",
    },
    Gate {
        reg: Soc(SOC_OPT_CTRL),
        mask: OPT_TX_POWER_DOWN | OPT_STUCK_HW_ACTION,
        dark: OPT_TX_POWER_DOWN,
        open: Open::Laser(0, None),
        level: Level::Transmitter,
        hold: Hold::Pin,
        name: "optical power-down pin",
    },
    Gate {
        reg: Soc(SOC_CLOCK_PON),
        mask: CLOCK_PON_BEN_OEN,
        dark: 0,
        open: Open::Laser(CLOCK_PON_BEN_OEN, None),
        level: Level::Transmitter,
        hold: Hold::Released,
        name: "serdes burst-enable output",
    },
    Gate {
        reg: Epon(GLB_STATIC_CFG),
        mask: STATIC_LASER_ALWAYS_ON | STATIC_LASER_POLARITY,
        dark: 0,
        open: Open::Never,
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "continuous laser",
    },
    Gate {
        reg: Epon(MAC1G_TX_CFG),
        mask: MAC1G_TX_ENA | MAC1G_TX_DRAIN | MAC1G_LASER_POLARITY,
        dark: 0,
        open: Open::Laser(MAC1G_TX_ENA, Some(Mode::Down10Up1)),
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "1G transmitter",
    },
    Gate {
        reg: Epon(XMAC_TX_CFG),
        mask: XMAC_TX_ENA | XMAC_RX2TX_LOOPBACK | XMAC_TX_BURST_TEST,
        dark: 0,
        open: Open::Laser(XMAC_TX_ENA, Some(Mode::Sym10)),
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "10G transmitter",
    },
    Gate {
        reg: Epon(XGPCS_TX_CTRL),
        mask: XGPCS_TX_TESTS | XGPCS_TX_LASER_POLARITY,
        dark: XGPCS_TX_LASER_POLARITY,
        open: Open::Never,
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "10G PCS transmit tests",
    },
    Gate {
        reg: Soc(SOC_EPON_CNTL),
        mask: EPON_CNTL_ETHERNET_MODE,
        dark: 0,
        open: Open::Never,
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "Ethernet mode",
    },
    Gate {
        reg: Epon(PSDS_GEARBOX),
        mask: GEARBOX_TX_TESTS,
        dark: 0,
        open: Open::Never,
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "serdes continuous and test modes",
    },
    Gate {
        reg: Epon(PSDS_PATTERN_CTRL),
        mask: PATTERN_TX,
        dark: 0,
        open: Open::Never,
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "serdes pattern generator",
    },
    Gate {
        reg: Epon(PSDS_PAGE + PSDS_TX_ANALOG),
        mask: PSDS_TX_ANALOG_TESTS,
        dark: 0,
        open: Open::Never,
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "serdes transmitter tests",
    },
    Gate {
        // The polarity select of the board is added to `dark`.
        reg: Epon(PSDS_PAGE + PSDS_BURST_STAGE),
        mask: PSDS_BURST_STAGE_ALL,
        dark: PSDS_BURST_STAGE_FIXED,
        open: Open::Never,
        level: Level::Transmitter,
        hold: Hold::Logic,
        name: "serdes burst-enable polarity",
    },
    Gate {
        reg: Epon(MPCP_REG_START),
        mask: bit(0),
        dark: 0,
        open: Open::Armed(bit(0)),
        level: Level::Mpcp,
        hold: Hold::Logic,
        name: "registration start",
    },
    Gate {
        reg: Epon(MPCP_CFG1),
        mask: CFG1_LLID_EN
            | CFG1_CLR_PERMIT
            | CFG1_DIS_GRANTING
            | CFG1_DIRECT_REGISTRATION
            | CFG1_REGISTRATION_INIT,
        dark: CFG1_CLR_PERMIT | CFG1_DIS_GRANTING,
        open: Open::Armed(CFG1_LLID_EN),
        level: Level::Mpcp,
        hold: Hold::Logic,
        name: "registration permit",
    },
    Gate {
        reg: Epon(MPCP_OFFLINE),
        mask: u32::MAX,
        dark: u32::MAX,
        open: Open::ArmedIndex,
        level: Level::Mpcp,
        hold: Hold::Logic,
        name: "offline map",
    },
];

/// Number of gates that hold a level whatever the board, and of gates whose
/// effect on the optical module depends on the board.
pub(crate) const fn gate_counts() -> (usize, usize) {
    let mut held = 0;
    let mut n = 0;
    while n < GATES.len() {
        if matches!(GATES[n].hold, Hold::Logic) {
            held += 1;
        }
        n += 1;
    }
    (held, GATES.len() - held)
}

/// Bits of the audit word of the gates whose effect depends on the board.
pub(crate) const fn board_gates() -> u32 {
    let mut word = 0;
    let mut n = 0;
    while n < GATES.len() {
        if !matches!(GATES[n].hold, Hold::Logic) {
            word |= 1 << n;
        }
        n += 1;
    }
    word
}

/// Bits of the audit word for what the hardware did while gated. Each of
/// the three counters is enough to notice a transmission, and none of them
/// is known to count on every board revision: that is why there are three.
/// The counter of MPCP frames of the MAC moved.
pub(crate) const AUDIT_TX_COUNTER: u32 = bit(24);
/// The MAC registered without being asked to.
pub(crate) const AUDIT_REGISTERED: u32 = bit(25);
/// The upstream controller built a burst.
pub(crate) const AUDIT_BURST_COUNTER: u32 = bit(26);
/// The MPCP engine sent a frame.
pub(crate) const AUDIT_MPCP_TX: u32 = bit(27);
/// The detector of the SoC saw the laser stay on.
pub(crate) const AUDIT_LASER_STUCK: u32 = bit(28);
/// The forwarding engine routes to the PON, or lets the frames it routes
/// by itself reach it, otherwise than the state allows, or its switches
/// could not be read back.
pub(crate) const AUDIT_ENGINE: u32 = bit(29);

// The gates have the low bits of the audit word to themselves.
const _: () = assert!(GATES.len() <= 24);

/// The switches of the forwarding engine towards the PON, as read back.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Routes {
    /// LLID indexes whose logical port is routed anywhere but to the sink,
    /// one bit each.
    pub(crate) egress: u32,
    /// LLID indexes that the frames the engine routes by itself can reach,
    /// even through one entry of the switch only.
    pub(crate) forward: u32,
    /// An entry holds a value the driver never writes, or the entries of
    /// one switch disagree.
    pub(crate) stray: bool,
}

impl Routes {
    const CLOSED: Routes = Routes {
        egress: 0,
        forward: 0,
        stray: false,
    };
}

/// The transmit-detect line of the optical module stayed high longer than
/// a burst can last.
pub(crate) const AUDIT_TX_DETECT: u32 = bit(30);

/// What the sampler of the transmit-detect line reports.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct LaserWatch {
    /// It sampled the line less than [`LASER_WATCH_STALE_MS`] ago.
    pub(crate) alive: bool,
    /// Since it was last asked, it saw the line high in a run of samples
    /// longer than its limit.
    pub(crate) held_on: bool,
}

/// A sampler that has not sampled for this long is not watching. Samples
/// are at most 1.5 ms apart; the margin is for the latency of interrupts.
pub(crate) const LASER_WATCH_STALE_MS: u32 = 50;
/// Default and greatest time the line may stay high, in milliseconds. A
/// burst lasts at most the longest grant of EPON, about 1 ms, but the line
/// does not come down between two grants that follow one another, and a
/// sample every millisecond misses the short gaps of a busy link: a unit
/// that sends all a line of 840 Mbit/s takes shows runs of up to 133
/// samples all high. A laser held on shows nothing else. The default is
/// more than twenty times the longest run seen, and still short for a
/// fault that lasts until someone comes.
pub(crate) const LASER_LIMIT_DEFAULT_MS: u32 = 3_000;
pub(crate) const LASER_LIMIT_MAX_MS: u32 = 10_000;

/// The current run of samples of the transmit-detect line found high.
///
/// The samples are meant to be taken at irregular intervals of about a
/// millisecond: a sampler in step with the cycle of the OLT could fall in
/// every burst of a busy link and see a line that never comes down.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct LaserRun {
    /// Consecutive samples found high.
    pub(crate) samples: u32,
    /// Time of the first of them, in milliseconds.
    pub(crate) since_ms: u32,
}

impl LaserRun {
    /// Adds a sample taken at `now_ms`. True when the line has been high
    /// in every sample for `limit_ms` at least, with more than one sample
    /// per two milliseconds of it, so that a sampler that was held up does
    /// not count a gap as light. A limit of zero: the first sample found
    /// high.
    pub(crate) fn sample(&mut self, high: bool, now_ms: u32, limit_ms: u32) -> bool {
        if !high {
            self.samples = 0;
            return false;
        }
        if self.samples == 0 {
            self.since_ms = now_ms;
        }
        self.samples = self.samples.saturating_add(1);
        now_ms.wrapping_sub(self.since_ms) >= limit_ms && self.samples > limit_ms / 2
    }
}

/// A line of the board.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pin {
    /// Transmit disable of the optical module. Asserted = laser off.
    TxDisable,
    /// Supply of the optical module. Asserted = powered.
    ModulePower,
}

/// The hardware under the state machine.
pub(crate) trait Hw {
    fn rd(&mut self, reg: Reg) -> u32;
    fn wr(&mut self, reg: Reg, value: u32);
    fn sleep_ms(&mut self, ms: u32);
    /// Drives a line of the board. Returns false when the board has no such
    /// line under software control.
    fn pin(&mut self, pin: Pin, asserted: bool) -> bool;
    /// Routes the logical PON port of an LLID index to the PON MAC (`open`)
    /// or to the sink of the forwarding engine. Every entry is written,
    /// whatever happens to the others, then read back: true when all of
    /// them read back as asked.
    fn egress(&mut self, index: u8, open: bool) -> bool;
    /// Lets the forwarding engine send the frames it routes by itself to
    /// the logical PON port of an LLID index (`open`), or makes it send
    /// them to its sink. What the CPU sends does not depend on it. Written
    /// and read back as [`Hw::egress`].
    fn forward(&mut self, index: u8, open: bool) -> bool;
    /// Reads both switches back, or `None` when they cannot be read.
    fn routes(&mut self) -> Option<Routes>;
    /// The user traffic of these LLID indexes is open from now on. Only for
    /// whoever watches the state from the side of the hardware: the order
    /// in which the switches and the user traffic move.
    fn traffic(&mut self, _open: u32) {}
    /// What the sampler of the transmit-detect line of the optical module
    /// saw since it was last asked.
    fn laser_watch(&mut self) -> LaserWatch;
}

fn rmw(hw: &mut impl Hw, reg: Reg, clear: u32, set: u32) {
    let v = hw.rd(reg);
    hw.wr(reg, (v & !clear) | set);
}

/// Waits for the bits of `busy` to clear in `reg`.
fn wait_clear(hw: &mut impl Hw, reg: Reg, busy: u32) -> Result<(), Error> {
    for _ in 0..POLL_TRIES {
        if hw.rd(reg) & busy == 0 {
            return Ok(());
        }
    }
    Err(Error::Timeout(reg))
}

/// The station address the MPCP engine puts in its frames.
fn station_write(hw: &mut impl Hw, m: &[u8; 6]) {
    rmw(
        hw,
        Epon(GLB_ONU_MAC_HI),
        mask(15, 0),
        (m[0] as u32) << 8 | m[1] as u32,
    );
    hw.wr(
        Epon(GLB_ONU_MAC_LO),
        u32::from_be_bytes([m[2], m[3], m[4], m[5]]),
    );
}

/// Takes the upstream controller through its reset: its queues are emptied
/// and its registers go back to their reset values, in which no queue of
/// any LLID index is valid.
fn upstream_reset(hw: &mut impl Hw) {
    rmw(hw, Soc(SOC_PON_CNTL), PON_CNTL_PUC_RUN, 0);
    hw.sleep_ms(10);
    rmw(hw, Soc(SOC_PON_CNTL), 0, PON_CNTL_PUC_RUN);
    hw.sleep_ms(10);
}

/// Whether the EPON block is out of reset. Its registers are left alone
/// while it is not: they will hold their reset values when it comes out,
/// which only [`Pon::bring_up`] does, closing the gates at once.
fn block_live(hw: &mut impl Hw) -> bool {
    hw.rd(Soc(SOC_EPON_CNTL)) & EPON_CNTL_RESETS == EPON_CNTL_RESETS
}

/// Whether the registers of the serdes are out of reset. In reset they hold
/// their reset values, which enable no test mode.
fn serdes_regs_live(hw: &mut impl Hw) -> bool {
    hw.rd(Soc(SOC_PON_CNTL)) & PON_CNTL_SERDES_REG_RST_N != 0
}

/// Whether the registers of the serdes can be read: out of reset, and the
/// serdes powered. Before that they take writes only.
fn serdes_readable(hw: &mut impl Hw) -> bool {
    serdes_regs_live(hw) && hw.rd(Soc(SOC_CLOCK_PON)) & CLOCK_PON_SERDES_POWER != 0
}

/// Whether the serdes gives its three clocks, which most of the MAC runs on.
fn clocks_ready(hw: &mut impl Hw) -> bool {
    serdes_readable(hw) && hw.rd(Epon(PSDS_STATUS)) & PSDS_CLK_RDY == PSDS_CLK_RDY
}

/// The registers of the MAC that answer as soon as the block is out of
/// reset, as found on a board. Any other one is taken to be in a clock
/// domain of the serdes.
const BUS_REGISTERS: [u32; 6] = [
    GLB_STATIC_CFG,
    GLB_MISC_CTRL,
    MPCP_REG_START,
    MPCP_REG_BITMAP,
    MPCP_CFG1,
    MPCP_OFFLINE,
];

/// First register of the upstream controller, then of the downstream one.
const PUC_PAGE: u32 = 0x8000;
const PDC_PAGE: u32 = 0x9000;

/// Whether the register at `off` of the EPON block answers now. An access
/// to one that does not stops the bus, and the system with it: a block in
/// reset, a register of the MAC while the serdes gives no clock, a register
/// of the serdes read before the serdes is powered. The driver never makes
/// such an access; what it would have read or written is then left as it
/// is, which for a gate is its reset value.
pub(crate) fn reachable(hw: &mut impl Hw, off: u32, write: bool) -> bool {
    if off >= PSDS_PAGE {
        return if write {
            serdes_regs_live(hw)
        } else {
            serdes_readable(hw)
        };
    }
    if !block_live(hw) {
        return false;
    }
    if off >= PDC_PAGE {
        return hw.rd(Soc(SOC_PON_CNTL)) & PON_CNTL_PDC_RUN != 0;
    }
    if off >= PUC_PAGE {
        return hw.rd(Soc(SOC_PON_CNTL)) & PON_CNTL_PUC_RUN != 0;
    }
    BUS_REGISTERS.contains(&off) || clocks_ready(hw)
}

/// Whether the register of a gate can be read and written now.
fn gate_live(hw: &mut impl Hw, g: &Gate) -> bool {
    match g.reg {
        Soc(_) => true,
        Epon(off) => reachable(hw, off, false),
    }
}

/// The burst-enable output stage of the serdes for a polarity select.
const fn burst_stage(select: u8) -> u32 {
    PSDS_BURST_STAGE_FIXED | ((select as u32 & 3) << PSDS_BURST_SELECT_SHIFT)
}

/// The dark value of a gate. `select` is the polarity select of the board,
/// when it is known.
fn dark_value(g: &Gate, select: Option<u8>) -> Option<u32> {
    match (g.reg, select) {
        (Epon(off), Some(s)) if off == PSDS_PAGE + PSDS_BURST_STAGE => Some(burst_stage(s)),
        (Epon(off), None) if off == PSDS_PAGE + PSDS_BURST_STAGE => None,
        _ => Some(g.dark),
    }
}

/// Closes every gate. Never fails and never waits: these are plain writes,
/// one per register, in the order of the table.
fn close_gates(hw: &mut impl Hw, select: Option<u8>) {
    hw.pin(Pin::TxDisable, true);
    for (n, g) in GATES.iter().enumerate() {
        if GATES[..n].iter().any(|earlier| earlier.reg == g.reg) || !gate_live(hw, g) {
            continue;
        }
        let (mut clear, mut set) = (0, 0);
        for same in GATES.iter().filter(|same| same.reg == g.reg) {
            if let Some(dark) = dark_value(same, select) {
                clear |= same.mask;
                set |= dark;
            }
        }
        if clear != 0 {
            rmw(hw, g.reg, clear, set);
        }
    }
}

/// Closes what can be closed before anything is known of the board: the
/// lines of the module, the serdes, and the gates. For a driver that is
/// about to give up on the port, or has not started with it yet.
pub(crate) fn quiesce(hw: &mut impl Hw) {
    hw.pin(Pin::TxDisable, true);
    hw.pin(Pin::ModulePower, false);
    // The gates of the MAC first, while the serdes still clocks them.
    close_gates(hw, None);
    // Then the serdes: in reset its registers enable no test mode, and its
    // polarity select does not matter.
    rmw(
        hw,
        Soc(SOC_PON_CNTL),
        PON_CNTL_SERDES_RST_N | PON_CNTL_SERDES_REG_RST_N,
        0,
    );
    if !block_live(hw) {
        // Not running, or half out of reset: hold all of it in reset.
        rmw(hw, Soc(SOC_EPON_CNTL), EPON_CNTL_RESETS, 0);
    }
    close_gates(hw, None);
    // The detector is not left running without anyone to listen to it.
    rmw(hw, Soc(SOC_OPT_CTRL), OPT_STUCK_DETECT, 0);
}

// ---- The switches of the forwarding engine, as read back ----

/// The entries of the forwarding engine that make its switches towards the
/// PON, as the register map of its layer-2 engine describes them, and what
/// they let through. The driver of the engine writes and reads them; their
/// judgement is here, with the rest of what keeps the fibre silent.
pub(crate) mod switch {
    use super::Routes;

    /// Traffic-manager port of the PON MAC, and of the sink.
    pub(crate) const ROUTE_OPEN: u32 = 7;
    pub(crate) const ROUTE_SINK: u32 = 0xf;
    /// Sets of the map from logical to traffic-manager port, LLID indexes
    /// of the PON, classes of a destination in the table of behaviours by
    /// destination.
    pub(crate) const SETS: usize = 4;
    pub(crate) const INDEXES: usize = 32;
    pub(crate) const CLASSES: usize = 8;
    /// An entry of that table: skip the forwarding decision, logical
    /// destination port, class.
    pub(crate) const BYPASS: u32 = 1 << 9;
    pub(crate) const LDPID: u32 = 0x3f << 3;
    pub(crate) const LDPID_SHIFT: u32 = 3;
    pub(crate) const CLASS: u32 = 7;
    /// Logical port of the first LLID index; the destination that leads
    /// nowhere.
    pub(crate) const LLID0: u32 = 0x20;
    pub(crate) const SINK: u32 = 0x1f;
    /// Egress entry of a logical PON port that the table sends to.
    pub(crate) const EGRESS_OPEN: u32 = 0x18_000f;

    /// The entry of the table for the frames routed to the PON: to
    /// upstream queue `to.1` of LLID index `to.0`, or to the sink.
    pub(crate) const fn word(to: Option<(u32, u32)>) -> u32 {
        match to {
            Some((index, queue)) => {
                BYPASS | (LLID0 + (index & 0x1f)) << LDPID_SHIFT | (queue & CLASS)
            }
            None => BYPASS | SINK << LDPID_SHIFT,
        }
    }

    /// What the forwarding engine holds for the PON, read back.
    pub(crate) struct Tables {
        /// Traffic-manager port of the logical port of each LLID index, in
        /// every set of the map.
        pub(crate) route: [[u32; SETS]; INDEXES],
        /// The same for the destination that stands for the PON in the
        /// layer-3 engine: the sink, always.
        pub(crate) route_fwd: [u32; SETS],
        /// Behaviour of that destination, by class.
        pub(crate) dpb: [u32; CLASSES],
        /// Egress entry of the logical port of each LLID index.
        pub(crate) elpb: [u32; INDEXES],
    }

    impl Tables {
        /// Everything closed, as the driver writes it.
        pub(crate) const CLOSED: Tables = Tables {
            route: [[ROUTE_SINK; SETS]; INDEXES],
            route_fwd: [ROUTE_SINK; SETS],
            dpb: [word(None); CLASSES],
            elpb: [0; INDEXES],
        };

        /// What the tables let through. Whatever is not exactly closed
        /// counts as open; whatever is neither closed nor open as the
        /// driver opens it, or open in part, is stray.
        pub(crate) fn routes(&self) -> Routes {
            let mut r = Routes::default();
            for (i, sets) in self.route.iter().enumerate() {
                if sets.iter().any(|&v| v != ROUTE_SINK) {
                    r.egress |= 1 << i;
                }
                if !sets.iter().all(|&v| v == ROUTE_SINK) && !sets.iter().all(|&v| v == ROUTE_OPEN) {
                    r.stray = true;
                }
            }
            if self.route_fwd.iter().any(|&v| v != ROUTE_SINK) {
                r.stray = true;
            }
            // The entries of the table: all closed, or all open to one
            // index, whatever their class.
            let mut to = 0u32;
            let mut open = 0;
            for &w in self.dpb.iter() {
                if w == word(None) {
                    continue;
                }
                open += 1;
                let ldpid = (w & LDPID) >> LDPID_SHIFT;
                if w & !(LDPID | CLASS) == BYPASS && (LLID0..LLID0 + INDEXES as u32).contains(&ldpid) {
                    to |= 1 << (ldpid - LLID0);
                } else {
                    r.stray = true;
                }
            }
            if open != 0 && (open != CLASSES || to.count_ones() != 1) {
                r.stray = true;
            }
            // The egress entry of a logical port is filled exactly while
            // the table sends to it.
            let mut filled = 0u32;
            for (i, &e) in self.elpb.iter().enumerate() {
                if e != 0 {
                    filled |= 1 << i;
                    if e != EGRESS_OPEN {
                        r.stray = true;
                    }
                }
            }
            if filled != to {
                r.stray = true;
            }
            r.forward = to | filled;
            r
        }
    }
}

// ---- Errors, configuration, state ----

/// Why a command that could lead to a transmission was refused. Which of
/// these can happen depends on whether transmit support is built.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Denied {
    /// The kernel was built without transmit support.
    NotBuilt,
    /// The board description does not allow transmission.
    Board,
    /// No control session, or it expired.
    NoSession,
    /// The session belongs to someone else.
    NotOwner,
    /// The session did not unlock transmission.
    Locked,
    /// The unlock did not name this unit, or the unit has no address yet.
    WrongUnit,
    /// A gate was found open without cause; transmission stays locked until
    /// the driver is bound again.
    Tripped,
    /// Nothing samples the transmit-detect line of the optical module.
    LaserWatch,
}

#[cfg_attr(not(CONFIG_CORTINA_SATURN_EPON_TX), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Error {
    /// An indirect access or a status never completed.
    Timeout(Reg),
    /// A gate did not read back closed: the audit word.
    Gate(u32),
    /// A serdes profile holds something it may not write: the offset.
    Profile(u32),
    Denied(Denied),
    /// Another session is alive.
    Busy,
    Invalid,
    /// The receiver is not synchronised.
    NoLink,
    /// The port is not in a state that allows the command.
    State,
    /// A switch of the forwarding engine did not read back as it was set.
    Engine,
}

/// Line rates of the PON.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// 10G downstream, 1G upstream.
    Down10Up1,
    /// 10G both ways.
    Sym10,
}

/// What the MPCP engine holds while the unit has no station address: an
/// address for documentation, enough to listen.
pub(crate) const NO_STATION: [u8; 6] = [0x00, 0x00, 0x5e, 0x00, 0x53, 0x01];

pub(crate) struct Config {
    pub(crate) mode: Mode,
    /// Station address of the ONU, used by the MPCP engine. Until one is
    /// given, here or by [`Pon::set_station`], nothing can be transmitted.
    pub(crate) mac: Option<[u8; 6]>,
    /// Polarity select of the burst-enable output of the serdes, 0 to 3:
    /// board wiring.
    pub(crate) burst_select: u8,
    /// The board description states that the optical module stays dark
    /// while the SoC releases its burst-enable and transmit-disable
    /// outputs. Without it the module gets no supply from this driver.
    pub(crate) dark_when_released: bool,
    /// Use the detector of the SoC for a laser that stays on.
    pub(crate) detector: bool,
    /// LLID index the broadcast LLIDs are attached to.
    pub(crate) broadcast_index: u8,
    /// The board description allows transmission.
    pub(crate) tx_allowed: bool,
}

/// Supply of the optical module, as far as the driver knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Module {
    /// The board gives the driver no control of it: it may well be powered.
    #[default]
    NoLine,
    /// Held off: nothing says that the module is dark with the outputs of
    /// the SoC released, or the port is down.
    HeldOff,
    /// Switched on, after the gates were closed and read back.
    On,
    /// Cut because something was found wrong.
    Cut,
}

/// The detector of the SoC for a laser that stays on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Detector {
    /// Not used.
    #[default]
    Off,
    /// It fired with the module without supply: whatever it watches on this
    /// board is not the laser.
    Unusable,
    /// Watching: if it fires, the port trips.
    Watching,
}

/// Bounds of the dead man's timeout of a session, in milliseconds.
pub(crate) const TIMEOUT_MIN_MS: u32 = 500;
pub(crate) const TIMEOUT_MAX_MS: u32 = 10_000;
pub(crate) const TIMEOUT_DEFAULT_MS: u32 = 3_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Session {
    owner: u32,
    timeout_ms: u32,
    last_seen: u64,
    unlocked: bool,
}

/// Why the port went dark.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Reason {
    /// The session owner asked for it or closed its session.
    Closed,
    /// The session owner stopped showing up.
    DeadMan,
    /// The session owner went away without closing.
    OwnerGone,
    /// The MAC lost its registration.
    Deregistered,
    /// The driver is going away.
    Shutdown,
    /// The sampler of the transmit-detect line stopped.
    LaserWatch,
}

/// What the MAC and the serdes showed when a registration was found lost.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Loss {
    /// The interrupt status of the MPCP engine since the registration.
    pub(crate) status: u32,
    /// A signal comes in, and the 10G PCS is synchronised on it.
    pub(crate) signal: bool,
    pub(crate) sync: bool,
}

impl Loss {
    /// The causes the MPCP engine latched, for a log. A REGISTER frame is
    /// how an OLT takes a registration back.
    pub(crate) fn causes(&self) -> impl Iterator<Item = &'static str> + '_ {
        [
            (MPCP_IRQ_REGISTER_RX, " REGISTER"),
            (MPCP_IRQ_GATE_TIMEOUT, " GATE-timeout"),
            (MPCP_IRQ_MPCP_TIMEOUT, " MPCP-timeout"),
            (MPCP_IRQ_TIME_DRIFT, " time-drift"),
        ]
        .into_iter()
        .filter(|(b, _)| self.status & b != 0)
        .map(|(_, name)| name)
    }

    /// The OLT took the registration back: it said so, on a line that still
    /// carries its signal.
    pub(crate) fn remote(&self) -> bool {
        self.status & MPCP_IRQ_REGISTER_RX != 0 && self.signal && self.sync
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Event {
    Link(bool),
    Registered { index: u8, llid: u16 },
    Deregistered { index: u8, loss: Loss },
    /// MPCP frames whose opcode the MAC does not know came in for the link:
    /// how many since the last report.
    UnknownMpcp(u32),
    Dark(Reason),
    /// The audit word that tripped the port.
    Tripped(u32),
}

/// Events produced by one call, in order.
pub(crate) struct Events {
    n: usize,
    items: [Option<Event>; 8],
}

impl Events {
    pub(crate) const fn new() -> Self {
        Self {
            n: 0,
            items: [None; 8],
        }
    }

    fn push(&mut self, e: Event) {
        if self.n < self.items.len() {
            self.items[self.n] = Some(e);
            self.n += 1;
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Event> + '_ {
        self.items[..self.n].iter().flatten().copied()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// Nothing is known of the hardware, or bring-up failed: gates closed,
    /// module not powered by the driver.
    Down,
    /// Receiving.
    Listening,
}

/// A snapshot for the control interface.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Status {
    pub(crate) up: bool,
    pub(crate) link: bool,
    pub(crate) signal: bool,
    pub(crate) serdes: u32,
    pub(crate) audit: u32,
    pub(crate) tripped: u32,
    pub(crate) session: u32,
    pub(crate) unlocked: bool,
    pub(crate) armed: bool,
    pub(crate) laser: bool,
    pub(crate) registered: bool,
    pub(crate) llid: u16,
    pub(crate) olt: [u8; 6],
    pub(crate) encrypted: u32,
    pub(crate) traffic: u32,
    pub(crate) module: Module,
    pub(crate) detector: Detector,
    /// The upstream encoder and the downstream decoder of FEC are on.
    pub(crate) fec_up: bool,
    pub(crate) fec_down: bool,
}

/// The three counters that tell a transmission.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct TxWatch {
    ctrl_frames: u32,
    bursts: u32,
    mpcp_frames: u32,
}

/// The PON port.
pub(crate) struct Pon {
    cfg: Config,
    phase: Phase,
    session: Option<Session>,
    /// LLID index whose registration is armed.
    armed: Option<u8>,
    /// The laser gates are open.
    laser: bool,
    /// Registration map of the MAC as last seen.
    reg_map: u32,
    llid: u16,
    olt: [u8; 6],
    /// LLID indexes with decryption enabled, with user traffic open, whose
    /// logical port the forwarding engine routes to the MAC, and to which
    /// it may send the frames it routes by itself.
    encrypted: u32,
    traffic: u32,
    egress: u32,
    forward: u32,
    link: bool,
    /// Audit word that tripped the port, kept until the driver is bound
    /// again.
    tripped: u32,
    /// Transmit counters as last read, to notice that one moved.
    watch: TxWatch,
    /// Audit bits of counters that moved when something else than the
    /// watch read them: the watch judges them at its next tick.
    unjudged: u32,
    /// Bursts built and MPCP frames sent since bring-up. The counters of
    /// the MAC restart from zero each time they are read.
    bursts: u32,
    mpcp_frames: u32,
    /// The counters of [`RX_RESTARTING`], and the encrypted frames of LLID
    /// index 0, since bring-up.
    received: [u32; RX_RESTARTING.len()],
    received_encrypted: u32,
    count_ticks: u32,
    /// MPCP frames with an unknown opcode, as the register held them when
    /// they were last looked at, not reported yet, and the readings before
    /// the next report.
    unknown_seen: u16,
    unknown: u32,
    unknown_wait: u32,
    module: Module,
    detector: Detector,
    /// Consecutive ticks with a signal and no synchronisation.
    unsynced: u32,
    /// LLID indexes whose registration was just taken back, and the ticks
    /// the MAC still has to show them unregistered.
    linger: u32,
    linger_ticks: u32,
    /// Ticks the transmit counters still have to come to rest after the
    /// gates were closed on an armed port, and the consecutive ticks they
    /// have been at rest for.
    settle_ticks: u32,
    quiet_ticks: u32,
    /// FEC as a session left it: the upstream encoder, off unless the OLT
    /// asked for it, and the downstream decoder, on from bring-up.
    fec_up: bool,
    fec_down: bool,
}

impl Pon {
    pub(crate) const fn new(cfg: Config) -> Self {
        Self {
            cfg,
            phase: Phase::Down,
            session: None,
            armed: None,
            laser: false,
            reg_map: 0,
            llid: 0,
            olt: [0; 6],
            encrypted: 0,
            traffic: 0,
            egress: 0,
            forward: 0,
            link: false,
            tripped: 0,
            watch: TxWatch {
                ctrl_frames: 0,
                bursts: 0,
                mpcp_frames: 0,
            },
            unjudged: 0,
            bursts: 0,
            mpcp_frames: 0,
            received: [0; RX_RESTARTING.len()],
            received_encrypted: 0,
            count_ticks: 0,
            unknown_seen: 0,
            unknown: 0,
            unknown_wait: 0,
            module: Module::NoLine,
            detector: Detector::Off,
            unsynced: 0,
            linger: 0,
            linger_ticks: 0,
            settle_ticks: 0,
            quiet_ticks: 0,
            fec_up: false,
            fec_down: false,
        }
    }

    // ---- Gates ----

    /// The value a gate may legitimately hold besides its dark one.
    fn open_value(&self, g: &Gate) -> Option<u32> {
        let index = self.armed?;
        match g.open {
            Open::Never => None,
            Open::Laser(value, mode) => {
                (self.laser && mode.map_or(true, |m| m == self.cfg.mode)).then_some(value)
            }
            Open::Armed(value) => Some(value),
            Open::ArmedIndex => Some(!bit(index as u32)),
        }
    }

    fn dark_value(&self, g: &Gate) -> u32 {
        dark_value(g, Some(self.cfg.burst_select)).unwrap_or(g.dark)
    }

    /// Reads every gate back. Bit n of the result is set when gate n holds
    /// neither its dark value nor the one the current state allows;
    /// [`AUDIT_ENGINE`] when the switches of the forwarding engine are not
    /// read back as the state set them.
    pub(crate) fn audit(&self, hw: &mut impl Hw) -> u32 {
        let mut bad = 0;
        for (n, g) in GATES.iter().enumerate() {
            if !gate_live(hw, g) {
                continue;
            }
            let v = hw.rd(g.reg) & g.mask;
            if v != self.dark_value(g) && Some(v) != self.open_value(g) {
                bad |= bit(n as u32);
            }
        }
        bad | self.audit_engine(hw)
    }

    /// Reads the switches of the forwarding engine back and compares them
    /// with the state: each route and each switch open exactly where the
    /// state opened it, nothing else.
    fn audit_engine(&self, hw: &mut impl Hw) -> u32 {
        let expected = Routes {
            egress: self.egress,
            forward: self.forward,
            stray: false,
        };
        // An access that fails is not a table that reads wrong: the tables
        // are read once more before the port is tripped for it. What was
        // read and differs is not read again.
        let read = hw.routes().or_else(|| hw.routes());
        if read == Some(expected) {
            0
        } else {
            AUDIT_ENGINE
        }
    }

    /// After a switch of the engine did not read back as it was asked to:
    /// nothing more when the engine now reads back as the state set it;
    /// otherwise the port goes dark, which trips it unless everything then
    /// reads back closed.
    fn engine_check(&mut self, hw: &mut impl Hw, reason: Reason, ev: &mut Events) -> Result<(), Error> {
        if self.audit_engine(hw) == 0 {
            return Ok(());
        }
        self.go_dark(hw, reason, ev);
        Err(Error::Engine)
    }

    /// Records the user traffic of every LLID index at once.
    fn set_traffic_map(&mut self, hw: &mut impl Hw, open: u32) {
        self.traffic = open;
        hw.traffic(open);
    }

    /// Closes what the engine sends to the PON: what it routes by itself
    /// first, then the routes. Closes what the state had opened and
    /// whatever the engine is read back to hold open, every index when it
    /// cannot be read; a switch that does not read back closed is tried
    /// once more. Never stops half way. True when the engine then reads
    /// back closed.
    fn close_engine(&mut self, hw: &mut impl Hw) -> bool {
        let (mut forward, mut egress) = match hw.routes() {
            Some(r) if r == Routes::CLOSED && self.forward | self.egress == 0 => return true,
            // A stray entry is in the switch of the routed frames or a
            // route: closing the switch of the first index rewrites all of
            // the former.
            Some(r) => (self.forward | r.forward | r.stray as u32, self.egress | r.egress),
            None => (u32::MAX, u32::MAX),
        };
        // The state is closed from here on, whatever the engine says.
        self.forward = 0;
        self.egress = 0;
        for _ in 0..2 {
            for index in 0..LLID_INDEXES {
                if forward & bit(index as u32) != 0 && hw.forward(index, false) {
                    forward &= !bit(index as u32);
                }
            }
        }
        // The route even under a switch that did not close.
        for _ in 0..2 {
            for index in 0..LLID_INDEXES {
                if egress & bit(index as u32) != 0 && hw.egress(index, false) {
                    egress &= !bit(index as u32);
                }
            }
        }
        forward | egress == 0 && hw.routes() == Some(Routes::CLOSED)
    }

    fn close_gates(&self, hw: &mut impl Hw) {
        close_gates(hw, Some(self.cfg.burst_select));
    }

    /// Cuts the supply of the module, or says that it cannot.
    fn cut_power(&mut self, hw: &mut impl Hw, why: Module) {
        self.module = if hw.pin(Pin::ModulePower, false) {
            why
        } else {
            Module::NoLine
        };
    }

    /// Closes every gate and forgets what was open. Never stops half way:
    /// whether the switches of the engine closed is for the audit that
    /// follows to tell.
    fn darken(&mut self, hw: &mut impl Hw) {
        self.close_gates(hw);
        self.close_tables(hw);
    }

    /// The slow part of going dark, after the gates: what the engine routes
    /// by itself first, then the route, then the user traffic.
    fn close_tables(&mut self, hw: &mut impl Hw) {
        self.close_engine(hw);
        self.set_traffic_map(hw, 0);
        self.armed = None;
        self.laser = false;
    }

    /// A gate is open without cause, or would not close: closes everything,
    /// cuts the supply of the module and locks transmission.
    fn trip(&mut self, hw: &mut impl Hw, audit: u32, ev: &mut Events) {
        // The supply of the module goes right after the gates: a laser that
        // no longer obeys them must not wait for the table accesses, which
        // are many and may each time out.
        self.close_gates(hw);
        self.cut_power(hw, Module::Cut);
        self.close_tables(hw);
        if self.tripped == 0 {
            ev.push(Event::Tripped(audit));
        }
        self.tripped |= audit;
        self.session = None;
        self.phase = Phase::Down;
    }

    /// Goes dark and undoes what a session had set up. The slow part (table
    /// accesses) comes after the gates are closed and may fail without
    /// consequence for the fibre.
    fn go_dark(&mut self, hw: &mut impl Hw, reason: Reason, ev: &mut Events) {
        let was_open = self.armed.is_some() || self.traffic != 0 || self.encrypted != 0;
        let was_armed = self.armed.is_some();
        if let Some(index) = self.armed {
            // The MAC needs a moment to notice that it is offline, and goes
            // on counting what it builds for the grants it still holds.
            self.linger |= bit(index as u32);
            self.linger_ticks = LINGER_TICKS;
            self.settle_ticks = LINGER_TICKS;
            self.quiet_ticks = 0;
        }
        self.darken(hw);
        if self.phase == Phase::Listening {
            let _ = self.cleanup(hw, was_armed);
            // What the counters showed before the gates closed says nothing
            // of what happens behind them.
            self.watch = self.sample(hw);
        }
        let audit = self.audit(hw);
        if audit != 0 {
            self.trip(hw, audit, ev);
            return;
        }
        if was_open || reason != Reason::Closed {
            ev.push(Event::Dark(reason));
        }
    }

    /// Forgets registration, keys, FEC settings and queued upstream frames.
    /// `was_armed`: the upstream controller had been set up.
    fn cleanup(&mut self, hw: &mut impl Hw, was_armed: bool) -> Result<(), Error> {
        let mut result = Ok(());
        self.fec_defaults(hw);
        for index in 0..LLID_INDEXES {
            if self.encrypted & bit(index as u32) != 0 {
                self.encrypted &= !bit(index as u32);
                result = result.and(self.decrypt_off(hw, index));
            }
        }
        if self.reg_map != 0 || self.llid != 0 {
            for index in 0..LLID_INDEXES {
                if self.reg_map & bit(index as u32) != 0 {
                    result = result.and(llid_delete(hw, index));
                }
            }
            // Reset of the encryption core.
            rmw(hw, Soc(SOC_EPON_CNTL), EPON_CNTL_CORESEC_RESETS, 0);
            hw.sleep_ms(1);
            rmw(hw, Soc(SOC_EPON_CNTL), 0, EPON_CNTL_CORESEC_RESETS);
        }
        if was_armed || self.reg_map != 0 || self.llid != 0 {
            // The upstream controller goes back to its reset values: its
            // queues are emptied and none of them is valid any more.
            upstream_reset(hw);
        }
        self.reg_map = 0;
        self.llid = 0;
        self.olt = [0; 6];
        result
    }

    // ---- Bring-up, receive only ----

    /// Brings the MAC and the serdes up in receive-only mode. `profile` is
    /// the list of analog settings of the serdes, as pairs of offset and
    /// value. On any failure the port is left dark and the module without
    /// supply.
    pub(crate) fn bring_up(&mut self, hw: &mut impl Hw, profile: &[u32]) -> Result<(), Error> {
        let result = self.bring_up_steps(hw, profile);
        match result {
            Ok(()) => self.phase = Phase::Listening,
            Err(_) => {
                self.phase = Phase::Down;
                self.darken(hw);
                let why = if self.module == Module::On {
                    Module::Cut
                } else {
                    Module::HeldOff
                };
                self.cut_power(hw, why);
            }
        }
        result
    }

    fn bring_up_steps(&mut self, hw: &mut impl Hw, profile: &[u32]) -> Result<(), Error> {
        profile_check(profile, self.cfg.burst_select)?;
        self.phase = Phase::Down;

        // Before anything else, what can be closed from outside the block:
        // the pin of the module, its supply, the serdes, which goes back to
        // reset, and the gates of the SoC control block. The module gets no
        // supply before the very end.
        hw.pin(Pin::TxDisable, true);
        self.cut_power(hw, Module::HeldOff);
        rmw(
            hw,
            Soc(SOC_PON_CNTL),
            PON_CNTL_SERDES_RST_N | PON_CNTL_SERDES_REG_RST_N,
            0,
        );

        // The MAC is held in reset and told its mode. Most of its registers
        // are in the clock domains of the serdes and stop the bus without
        // them: it leaves reset only once the serdes runs.
        rmw(hw, Soc(SOC_EPON_CNTL), EPON_CNTL_RESETS, 0);
        self.close_gates(hw);
        hw.sleep_ms(100);
        let onu_mode = match self.cfg.mode {
            Mode::Down10Up1 => 2,
            Mode::Sym10 => 3,
        };
        rmw(
            hw,
            Soc(SOC_EPON_CNTL),
            EPON_CNTL_ONU_MODE | EPON_CNTL_ETHERNET_MODE,
            onu_mode << 16,
        );
        rmw(hw, Soc(SOC_PON_CNTL), 0, PON_CNTL_EPON_MODE);

        // The serdes, with its own test modes closed and read back. Its
        // burst-enable output stays released, and nothing in the MAC can
        // ask for a burst: it is in reset.
        self.serdes_init(hw, profile)?;

        // The MAC leaves reset with its clocks present. The registers hold
        // their reset values from the release to the next statement.
        rmw(hw, Soc(SOC_EPON_CNTL), 0, EPON_CNTL_RESETS);
        self.close_gates(hw);
        hw.sleep_ms(100);
        self.check_dark(hw)?;

        // Upstream and downstream controllers running.
        rmw(
            hw,
            Soc(SOC_PON_CNTL),
            0,
            PON_CNTL_PTP_RST_N | PON_CNTL_PUC_RUN | PON_CNTL_PDC_RUN,
        );
        hw.sleep_ms(100);

        self.mac_init(hw);
        self.mpcp_init(hw);
        self.pdc_init(hw)?;
        self.close_gates(hw);
        self.check_dark(hw)?;

        // The 10G receiver, and nothing else.
        rmw(hw, Epon(XMAC_RX_CFG), 0, XMAC_RX_ENA);
        self.close_gates(hw);
        self.check_dark(hw)?;

        // The detector is armed and judged while the module has no supply:
        // what it reports now cannot be light.
        self.detector_arm(hw);
        hw.sleep_ms(100);
        self.detector_qualify(hw)?;
        self.watch = self.sample(hw);

        // Only now may the module get its supply, on a board that is known
        // to keep it dark while the outputs of the SoC are released.
        self.module = if !self.cfg.dark_when_released {
            self.module
        } else if hw.pin(Pin::ModulePower, true) {
            Module::On
        } else {
            Module::NoLine
        };
        hw.sleep_ms(100);
        let mut audit = self.audit(hw);
        if self.laser_stuck(hw) {
            audit |= AUDIT_LASER_STUCK;
        }
        let watch = self.sample(hw);
        audit |= watch.moved(&self.watch);
        self.watch = watch;
        if audit != 0 {
            return Err(Error::Gate(audit));
        }

        self.reg_map = 0;
        self.unsynced = 0;
        self.link = false;
        self.fec_up = false;
        self.fec_down = true;
        Ok(())
    }

    fn check_dark(&self, hw: &mut impl Hw) -> Result<(), Error> {
        match self.audit(hw) {
            0 => Ok(()),
            bad => Err(Error::Gate(bad)),
        }
    }

    /// Starts the detector of the SoC for a laser that stays on.
    fn detector_arm(&mut self, hw: &mut impl Hw) {
        self.detector = Detector::Off;
        if !self.cfg.detector {
            rmw(hw, Soc(SOC_OPT_CTRL), OPT_STUCK_DETECT, 0);
            return;
        }
        // Polled, never an interrupt.
        hw.wr(Soc(SOC_OPT_INT_ENABLE), 0);
        rmw(hw, Soc(SOC_OPT_CTRL), 0, OPT_STUCK_DETECT);
        hw.wr(Soc(SOC_OPT_INTERRUPT), OPT_INT_STUCK_ON | OPT_INT_STUCK_OFF);
    }

    /// Decides whether the detector can be trusted on this board: one that
    /// fires while the driver holds the supply of the module off is not
    /// watching the laser.
    fn detector_qualify(&mut self, hw: &mut impl Hw) -> Result<(), Error> {
        if !self.cfg.detector {
            return Ok(());
        }
        if hw.rd(Soc(SOC_OPT_INTERRUPT)) & OPT_INT_STUCK_ON == 0 {
            self.detector = Detector::Watching;
            return Ok(());
        }
        if self.module != Module::HeldOff {
            // The module may have a supply the driver does not control:
            // this may be light.
            return Err(Error::Gate(AUDIT_LASER_STUCK));
        }
        self.detector = Detector::Unusable;
        rmw(hw, Soc(SOC_OPT_CTRL), OPT_STUCK_DETECT, 0);
        Ok(())
    }

    fn laser_stuck(&self, hw: &mut impl Hw) -> bool {
        self.detector == Detector::Watching
            && hw.rd(Soc(SOC_OPT_INTERRUPT)) & OPT_INT_STUCK_ON != 0
    }

    /// Receive side of the MAC: sizes, filters, counters. No transmit
    /// parameter is written.
    fn mac_init(&self, hw: &mut impl Hw) {
        rmw(hw, Epon(XGPCS_LINK_DETECT_CFG), 0, mask(13, 8));
        // Receive bus not swapped. Bit 3 would switch the descrambler off,
        // and with it the whole receiver: it stays clear.
        hw.wr(Epon(XGPCS_RX_CTRL), 0x5000);
        hw.wr(Epon(TIME_RTT_COMP_RX), 0x0059_0048);
        hw.wr(Epon(TIME_RTT_COMP_TX), 0x0018_0016);
        rmw(hw, Epon(XMAC_RX_TIME_ADJUST), mask(16, 0), 0x1_0006);
        // The counters of MPCP frames: cleared once, then counting the
        // frames of every LLID. The clear bit is not left set: held, it may
        // keep them at zero.
        for reg in [XMAC_RX_COUNT_CTRL, XMAC_TX_COUNT_CTRL] {
            rmw(
                hw,
                Epon(reg),
                COUNT_LLID | COUNT_LATCH | COUNT_MATCH,
                COUNT_CLEAR,
            );
            rmw(hw, Epon(reg), COUNT_CLEAR, 0);
        }
        rmw(
            hw,
            Epon(XMAC_RX_CFG),
            XMAC_RX_ENA | XMAC_RX_PSIZE_MAX,
            XMAC_RX_FLOWCTRL | 0x3000 << 17,
        );
        rmw(hw, Epon(XMAC_RX_DROP), XMAC_RX_DROP_OAM_SEC, XMAC_RX_DROP_ALL);
        // Counters are not cleared when read.
        rmw(hw, Epon(MIB_CTL), bit(0), 0);

        // Downstream FEC decoder on, upstream encoder off; no decryption.
        rmw(
            hw,
            Epon(GLB_XGPCS_FEC_CFG),
            XGPCS_FEC_RX_MODE,
            XGPCS_FEC_RX_ON | XGPCS_FEC_TX_OFF,
        );
        rmw(hw, Epon(GLB_CORESEC10_CFG), CORESEC_RX_MODE, CORESEC_RX_OFF);
        rmw(hw, Epon(SEC_RX_GLB_CFG), SEC_KEY_EXCHANGE_MODE, 0);
    }

    /// The MPCP engine: station address, timers, single LLID. Registration
    /// stays forbidden.
    fn mpcp_init(&self, hw: &mut impl Hw) {
        station_write(hw, &self.cfg.mac.unwrap_or(NO_STATION));
        // Four pending grants, grant FIFO cleared on deregistration, drift
        // threshold of 8, single LLID, first report format.
        rmw(
            hw,
            Epon(MPCP_CFG0),
            mask(3, 0) | mask(10, 7) | mask(18, 13) | mask(30, 29),
            4 | bit(7) | 8 << 13,
        );
        rmw(hw, Epon(MPCP_GRANT_CFG_1G), mask(15, 0), 0x0f << 8 | 0x2a);
        rmw(hw, Epon(MPCP_GRANT_CFG_10G), mask(15, 8), 0x0c << 8);
        rmw(
            hw,
            Epon(MPCP_TIMER_THRESHOLDS),
            mask(29, 16) | mask(13, 0),
            500 << 16 | 5000,
        );
        rmw(hw, Epon(MPCP_REGISTER_TIMER), mask(19, 0), bit(31) | 0xffff);
        rmw(
            hw,
            Epon(MPCP_LASER_TIME),
            mask(23, 16) | mask(7, 0),
            0x20 << 16 | 0x20,
        );
        let bc = self.cfg.broadcast_index as u32 & 0x3f;
        rmw(
            hw,
            Epon(GLB_BC_LLID_CFG),
            mask(21, 16) | mask(5, 0),
            bc << 16 | bit(7) | bc,
        );
        // Deregistration on the watchdogs, no interrupt: the state is polled.
        rmw(hw, Epon(MPCP_CFG1), 0, CFG1_DEREG_EN);
        hw.wr(Epon(MPCP_IRQ_ENABLE), 0);
    }

    /// The downstream controller: every LLID index enters the forwarding
    /// engine as its own logical port, 0x20 + index.
    fn pdc_init(&self, hw: &mut impl Hw) -> Result<(), Error> {
        rmw(hw, Epon(GLB_STATIC_CFG), STATIC_PDC_THROTTLE_DIS, 0);
        rmw(hw, Epon(PDC_CTRL), 0, mask(2, 0));
        for entry in 0..PDC_MAP_ENTRIES {
            let index = entry & 0x3f;
            let (lspid, policer) = if index < LLID_INDEXES as u32 {
                (0x20 + index, 1 << 2 | index << 4)
            } else {
                (0x20, 0)
            };
            hw.wr(Epon(PDC_MAP_DATA_0), policer);
            hw.wr(Epon(PDC_MAP_DATA_1), lspid << 9);
            hw.wr(Epon(PDC_MAP_CMD), bit(31) | bit(30) | entry);
            wait_clear(hw, Epon(PDC_MAP_CMD), bit(31))?;
        }
        Ok(())
    }

    /// The serdes: register reset, gates, analog profile, clocks, lane
    /// reset, calibration, bit order. Its burst-enable output stays
    /// released, and the polarity select, the output stage and the test
    /// modes are the driver's: a profile cannot change them.
    fn serdes_init(&self, hw: &mut impl Hw, profile: &[u32]) -> Result<(), Error> {
        rmw(hw, Soc(SOC_PON_CNTL), PON_CNTL_SERDES_REG_RST_N, 0);
        hw.sleep_ms(1);
        rmw(hw, Soc(SOC_PON_CNTL), 0, PON_CNTL_SERDES_REG_RST_N);
        hw.sleep_ms(100);

        // Until the serdes is powered its registers take writes and cannot
        // be read: the output stage is written whole, the settings follow.
        // The other gates of this page hold their reset values, which are
        // dark, and are closed and read back once the clocks are there.
        hw.wr(
            Epon(PSDS_PAGE + PSDS_BURST_STAGE),
            burst_stage(self.cfg.burst_select),
        );
        hw.sleep_ms(1);
        for pair in profile.chunks_exact(2) {
            let v = profile_word(pair[0], pair[1], self.cfg.burst_select);
            hw.wr(Epon(PSDS_PAGE + pair[0]), v);
            // The loop, receiver and lane controls are left to settle.
            hw.sleep_ms(if PSDS_SLOW_SETTINGS.contains(&pair[0]) {
                PSDS_SLOW_SETTLE_MS
            } else {
                1
            });
        }

        // Power: off with the lanes disabled and the receiver off, then on,
        // the lanes and the receiver enabled as the settings ask once the
        // supply has settled: the clock units start when the lanes are
        // enabled. Nothing of the serdes is read from the moment the
        // receiver is switched off to the moment it is enabled. Without
        // these two settings the serdes is only powered, as it is at reset.
        let lanes = profile_value(profile, PSDS_LANE_CTRL);
        let receiver = profile_value(profile, PSDS_RX_CTRL);
        rmw(hw, Soc(SOC_CLOCK_PON), CLOCK_PON_SERDES_POWER, 0);
        hw.sleep_ms(1);
        if let (Some(_), Some(rx)) = (lanes, receiver) {
            hw.wr(Epon(PSDS_LANE_CTRL), 0);
            hw.sleep_ms(1);
            hw.wr(Epon(PSDS_RX_CTRL), rx & !PSDS_RX_ENABLE);
            hw.sleep_ms(1);
        }
        rmw(hw, Soc(SOC_CLOCK_PON), 0, CLOCK_PON_SERDES_POWER);
        hw.sleep_ms(PSDS_POWER_SETTLE_MS);
        if let (Some(en), Some(rx)) = (lanes, receiver) {
            hw.wr(Epon(PSDS_LANE_CTRL), en);
            hw.sleep_ms(1);
            hw.wr(Epon(PSDS_RX_CTRL), rx | PSDS_RX_ENABLE);
            hw.sleep_ms(1);
        }
        hw.sleep_ms(100);
        let mut ready = false;
        for _ in 0..POLL_TRIES {
            if hw.rd(Epon(PSDS_STATUS)) & PSDS_CLK_RDY == PSDS_CLK_RDY {
                ready = true;
                break;
            }
            hw.sleep_ms(1);
        }
        if !ready {
            return Err(Error::Timeout(Epon(PSDS_STATUS)));
        }
        self.close_gates(hw);

        rmw(hw, Soc(SOC_PON_CNTL), PON_CNTL_SERDES_RST_N, 0);
        hw.sleep_ms(1);
        rmw(hw, Soc(SOC_PON_CNTL), 0, PON_CNTL_SERDES_RST_N);
        hw.sleep_ms(100);
        self.serdes_calibrate(hw);

        // The whole gearbox register: the bit order of the receiver, and
        // every test mode off.
        let order = match self.cfg.mode {
            Mode::Down10Up1 => 1 << GEARBOX_RX_ORDER_SHIFT,
            Mode::Sym10 => 0,
        };
        hw.wr(Epon(PSDS_GEARBOX), order);
        self.close_gates(hw);
        self.check_dark(hw)
    }

    /// Freezes the offset calibration of the receiver. The loop of the
    /// equaliser has run since the lane left reset, with or without a
    /// signal. What it found is read through the coefficient monitor, copied
    /// to the registers that hold manual values, and the loop is switched
    /// over to them one step at a time: the start code and the summer, the
    /// summer offset, then the six sampler offsets. Nothing here belongs to
    /// the transmitter, and every register is read with the serdes powered.
    fn serdes_calibrate(&self, hw: &mut impl Hw) {
        fn step(hw: &mut impl Hw, reg: u32, clear: u32, set: u32) {
            rmw(hw, Epon(reg), clear, set);
            hw.sleep_ms(1);
        }
        fn select(hw: &mut impl Hw, what: u32) {
            step(hw, PSDS_COEF_SELECT, COEF_SELECT, what);
        }
        fn monitor(hw: &mut impl Hw, what: u32) -> u32 {
            select(hw, what);
            let v = hw.rd(Epon(PSDS_COEF_MONITOR)) >> COEF_DATA_SHIFT & COEF_DATA;
            hw.sleep_ms(1);
            v
        }

        // The start code is not shown by the monitor: it is read back from
        // the selector register itself.
        select(hw, COEF_SELECT_START);
        let start = hw.rd(Epon(PSDS_COEF_SELECT)) >> COEF_START_SHIFT;
        hw.sleep_ms(1);
        step(hw, PSDS_CAL_CTRL, CAL_START, start << 8 & CAL_START);
        step(hw, PSDS_CAL_CTRL, CAL_MODE, CAL_MODE_HOLD);
        step(hw, PSDS_SUMMER_CTRL, 0, SUMMER_MANUAL);

        let summer = monitor(hw, COEF_SELECT_SUMMER);
        step(hw, PSDS_OFFSET_SUMMER, OFFSET_SUMMER, summer & OFFSET_SUMMER);
        step(hw, PSDS_CAL_CTRL, CAL_MODE, CAL_MODE_FROZEN);
        step(hw, PSDS_OFFSET_CTRL, 0, OFFSET_MANUAL_SUMMER);

        for sampler in 0..6 {
            let offset = monitor(hw, COEF_SELECT_SAMPLER + sampler);
            let reg = PSDS_OFFSET_SAMPLERS + 4 * (sampler / 2);
            if sampler % 2 == 0 {
                step(hw, reg, OFFSET_SAMPLER_EVEN, offset << 8 & OFFSET_SAMPLER_EVEN);
            } else {
                step(hw, reg, OFFSET_SAMPLER_ODD, offset & OFFSET_SAMPLER_ODD);
            }
        }
        for sampler in 0..6 {
            step(hw, PSDS_OFFSET_CTRL, 0, OFFSET_MANUAL_SAMPLER << sampler);
        }
    }

    /// Restarts the receiver of the serdes. The receiver looks for the data
    /// when its enable rises, and at no other time: a signal that appears
    /// under an enable already up is detected and never recovered. The
    /// enable is therefore dropped, with the receiver powered down, and
    /// raised again.
    ///
    /// While the enable is down, a read of the serdes, or of a register of
    /// the MAC it clocks, stops the bus. The two writes follow each other
    /// with nothing read in between, and whoever calls this holds what
    /// serialises every access to the block. The receiver of the MAC is
    /// closed meanwhile and reopened once the clocks are back.
    fn serdes_restart(&self, hw: &mut impl Hw) {
        if reachable(hw, XMAC_RX_CFG, true) {
            rmw(hw, Epon(XMAC_RX_CFG), XMAC_RX_ENA, 0);
        }
        let rx = hw.rd(Epon(PSDS_RX_CTRL));
        hw.wr(
            Epon(PSDS_RX_CTRL),
            (rx & !PSDS_RX_ENABLE) | PSDS_RX_POWER_DOWN,
        );
        hw.sleep_ms(1);
        hw.wr(
            Epon(PSDS_RX_CTRL),
            (rx & !PSDS_RX_POWER_DOWN) | PSDS_RX_ENABLE,
        );
        hw.sleep_ms(1);
        rmw(hw, Epon(PSDS_MONITOR_CTRL), 0, MONITOR_CLK156);
        let back = PSDS_CLK_RX | PSDS_CLK_TX | PSDS_BER_NOTIFY;
        for _ in 0..POLL_TRIES {
            if hw.rd(Epon(PSDS_STATUS)) & (back | PSDS_LOS) == back {
                break;
            }
            hw.sleep_ms(1);
        }
        if reachable(hw, XMAC_RX_CFG, true) {
            rmw(hw, Epon(XMAC_RX_CFG), 0, XMAC_RX_ENA);
        }
    }

    // ---- Sessions ----

    /// The session of `owner`, alive at `now`.
    fn session(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        now: u64,
        ev: &mut Events,
    ) -> Result<Session, Error> {
        let s = self.session.ok_or(Error::Denied(Denied::NoSession))?;
        if s.owner != owner {
            return Err(Error::Denied(Denied::NotOwner));
        }
        if now.saturating_sub(s.last_seen) > s.timeout_ms as u64 {
            // Too late: the tick has not run yet, do its work.
            self.session = None;
            self.go_dark(hw, Reason::DeadMan, ev);
            return Err(Error::Denied(Denied::NoSession));
        }
        let s = Session {
            last_seen: now,
            ..s
        };
        self.session = Some(s);
        Ok(s)
    }

    /// Gives the unit its station address, which the MPCP engine registers
    /// with. Refused while a session may transmit: the OLT knows the link
    /// by its address, and the session was unlocked for the former one.
    pub(crate) fn set_station(&mut self, hw: &mut impl Hw, mac: &[u8; 6]) -> Result<(), Error> {
        if mac[0] & 1 != 0 || *mac == [0; 6] {
            return Err(Error::Invalid);
        }
        if self.cfg.mac == Some(*mac) {
            return Ok(());
        }
        if self.armed.is_some() || self.session.is_some_and(|s| s.unlocked) {
            return Err(Error::Busy);
        }
        // The registers only answer once the port was brought up; the
        // address is kept for the unlock in any case.
        if self.phase == Phase::Listening {
            station_write(hw, mac);
        }
        self.cfg.mac = Some(*mac);
        Ok(())
    }

    /// Opens the control session of `owner`. `unlock`, when given, is the
    /// station address of the unit the owner believes it is driving: it must
    /// be this one for the session to be allowed to transmit, and a refusal
    /// is an error, never a silent downgrade.
    pub(crate) fn open(
        &mut self,
        owner: u32,
        timeout_ms: u32,
        unlock: Option<&[u8; 6]>,
        now: u64,
    ) -> Result<bool, Error> {
        if self.phase != Phase::Listening {
            return Err(if self.tripped != 0 {
                Error::Denied(Denied::Tripped)
            } else {
                Error::State
            });
        }
        if let Some(s) = self.session {
            if s.owner != owner {
                return Err(Error::Busy);
            }
            if s.unlocked || self.armed.is_some() {
                return Err(Error::State);
            }
        }
        if !(TIMEOUT_MIN_MS..=TIMEOUT_MAX_MS).contains(&timeout_ms) {
            return Err(Error::Invalid);
        }
        let unlocked = match unlock {
            None => false,
            Some(mac) => {
                self.may_unlock(mac)?;
                true
            }
        };
        self.session = Some(Session {
            owner,
            timeout_ms,
            last_seen: now,
            unlocked,
        });
        Ok(unlocked)
    }

    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn may_unlock(&self, mac: &[u8; 6]) -> Result<(), Error> {
        if !self.cfg.tx_allowed {
            return Err(Error::Denied(Denied::Board));
        }
        if self.tripped != 0 {
            return Err(Error::Denied(Denied::Tripped));
        }
        if Some(*mac) != self.cfg.mac {
            return Err(Error::Denied(Denied::WrongUnit));
        }
        Ok(())
    }

    #[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
    fn may_unlock(&self, _mac: &[u8; 6]) -> Result<(), Error> {
        Err(Error::Denied(Denied::NotBuilt))
    }

    /// A sign of life from the session owner.
    pub(crate) fn keepalive(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev).map(|_| ())
    }

    /// The owner closes its session.
    pub(crate) fn close(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        ev: &mut Events,
    ) -> Result<(), Error> {
        match self.session {
            Some(s) if s.owner == owner => {
                self.session = None;
                self.go_dark(hw, Reason::Closed, ev);
                Ok(())
            }
            Some(_) => Err(Error::Denied(Denied::NotOwner)),
            None => Err(Error::Denied(Denied::NoSession)),
        }
    }

    /// The control socket of `owner` is gone.
    pub(crate) fn owner_gone(&mut self, hw: &mut impl Hw, owner: u32, ev: &mut Events) {
        if matches!(self.session, Some(s) if s.owner == owner) {
            self.session = None;
            self.go_dark(hw, Reason::OwnerGone, ev);
        }
    }

    /// The driver is going away, or the machine is.
    pub(crate) fn shutdown(&mut self, hw: &mut impl Hw, ev: &mut Events) {
        self.session = None;
        self.go_dark(hw, Reason::Shutdown, ev);
        rmw(hw, Epon(XMAC_RX_CFG), XMAC_RX_ENA, 0);
        self.cut_power(hw, Module::HeldOff);
        rmw(hw, Soc(SOC_OPT_CTRL), OPT_STUCK_DETECT, 0);
        self.detector = Detector::Off;
        self.phase = Phase::Down;
    }

    /// Reads the transmit counters and adds them to the totals. Two of
    /// them restart from zero when read: every read goes through here, so
    /// that none of what they counted is lost to the totals.
    fn sample(&mut self, hw: &mut impl Hw) -> TxWatch {
        let watch = read_watch(hw);
        self.bursts = self.bursts.wrapping_add(watch.bursts);
        self.mpcp_frames = self.mpcp_frames.wrapping_add(watch.mpcp_frames);
        watch
    }

    /// The transmit counters for whoever shows them: control frames of the
    /// MAC as the register holds them, bursts and MPCP frames since
    /// bring-up. What this read finds moved is left for the watch to judge.
    pub(crate) fn tx_counters(&mut self, hw: &mut impl Hw) -> [u32; 3] {
        if self.phase == Phase::Listening {
            let watch = self.sample(hw);
            self.unjudged |= watch.moved(&self.watch);
            self.watch = watch;
        }
        [self.watch.ctrl_frames, self.bursts, self.mpcp_frames]
    }

    /// Reads the receive counters and adds them to the totals: they restart
    /// from zero when read, so every read goes through here.
    fn count(&mut self, hw: &mut impl Hw) {
        for (total, off) in self.received.iter_mut().zip(RX_RESTARTING) {
            *total = total.wrapping_add(hw.rd(Epon(off)));
        }
        let encrypted = self.rx_encrypted(hw, 0).unwrap_or(0);
        self.received_encrypted = self.received_encrypted.wrapping_add(encrypted);
    }

    /// The counters of [`RX_RESTARTING`] and the encrypted frames of LLID
    /// index 0, since bring-up.
    pub(crate) fn rx_counters(&mut self, hw: &mut impl Hw) -> ([u32; RX_RESTARTING.len()], u32) {
        if self.phase == Phase::Listening {
            self.count(hw);
        }
        (self.received, self.received_encrypted)
    }

    /// Looks for MPCP frames the MAC received for the link without knowing
    /// their opcode. Reported at once, then once a minute at most.
    fn look_for_unknown(&mut self, hw: &mut impl Hw, ev: &mut Events) {
        let now = (mib(hw, false, 0, 1) >> 16) as u16;
        // Lower than before: the counter started again.
        let new = now.checked_sub(self.unknown_seen).unwrap_or(now);
        self.unknown = self.unknown.saturating_add(new.into());
        self.unknown_seen = now;
        if self.unknown_wait > 0 {
            self.unknown_wait -= 1;
        } else if self.unknown > 0 {
            ev.push(Event::UnknownMpcp(core::mem::take(&mut self.unknown)));
            self.unknown_wait = UNKNOWN_REPORT;
        }
    }

    // ---- Periodic work ----

    /// To be called every 100 ms or so: dead man's switch, audit of the
    /// gates, registration and link changes.
    pub(crate) fn tick(&mut self, hw: &mut impl Hw, now: u64, ev: &mut Events) {
        if let Some(s) = self.session {
            if now.saturating_sub(s.last_seen) > s.timeout_ms as u64 {
                self.session = None;
                self.go_dark(hw, Reason::DeadMan, ev);
            }
        }
        if self.phase != Phase::Listening {
            // Down: the gates and the switches of the engine must still be
            // closed.
            if self.audit(hw) != 0 {
                self.close_gates(hw);
                self.close_engine(hw);
            }
            return;
        }

        let mut audit = self.audit(hw);
        let watch = self.sample(hw);
        let reg_map = hw.rd(Epon(MPCP_REG_BITMAP));
        if self.linger_ticks > 0 {
            self.linger_ticks -= 1;
            if reg_map & self.linger == 0 || self.linger_ticks == 0 {
                self.linger = 0;
                self.linger_ticks = 0;
            }
        }
        let moved = watch.moved(&self.watch) | core::mem::take(&mut self.unjudged);
        if self.armed.is_some() {
            // Transmitting is what an armed port does.
        } else if self.settle_ticks > 0 {
            // Just disarmed: the counters may still move, for a while.
            self.settle_ticks -= 1;
            self.quiet_ticks = if moved == 0 { self.quiet_ticks + 1 } else { 0 };
            if self.quiet_ticks >= QUIET_TICKS {
                self.settle_ticks = 0;
            }
        } else {
            audit |= moved;
        }
        self.watch = watch;
        if self.laser_stuck(hw) {
            audit |= AUDIT_LASER_STUCK;
        }
        let light = hw.laser_watch();
        if light.held_on && self.module_may_light() {
            audit |= AUDIT_TX_DETECT;
        }
        let allowed = self.armed.map_or(0, |i| bit(i as u32)) | self.linger;
        if reg_map & !allowed != 0 {
            audit |= AUDIT_REGISTERED;
        }
        if audit != 0 {
            self.trip(hw, audit, ev);
            return;
        }
        if !light.alive && self.armed.is_some() {
            self.go_dark(hw, Reason::LaserWatch, ev);
            return;
        }

        self.track_registration(hw, reg_map, ev);
        self.track_link(hw, ev);

        self.count_ticks += 1;
        if self.count_ticks >= COUNT_TICKS {
            self.count_ticks = 0;
            self.count(hw);
            if self.reg_map != 0 {
                self.look_for_unknown(hw, ev);
            }
        }
    }

    /// Whether the optical module may have a supply: only then can the
    /// transmit-detect line be believed.
    fn module_may_light(&self) -> bool {
        matches!(self.module, Module::On | Module::NoLine)
    }

    /// Reads what the sampler of the transmit-detect line saw, trips the
    /// port if the line stayed high, and says whether the line is watched.
    fn laser_watched(&mut self, hw: &mut impl Hw, ev: &mut Events) -> bool {
        let light = hw.laser_watch();
        if light.held_on && self.phase == Phase::Listening && self.module_may_light() {
            self.trip(hw, AUDIT_TX_DETECT, ev);
        }
        light.alive
    }

    /// Acts at once on a report of the sampler of the transmit-detect line,
    /// without waiting for the next tick: trips the port when the line
    /// stayed high, takes it dark when the sampler stopped while armed.
    pub(crate) fn laser_check(&mut self, hw: &mut impl Hw, ev: &mut Events) {
        if self.phase != Phase::Listening {
            return;
        }
        if !self.laser_watched(hw, ev) && self.armed.is_some() {
            self.go_dark(hw, Reason::LaserWatch, ev);
        }
    }

    /// Routes the logical port of a registered LLID index to the MAC, unless
    /// it is already. A route that does not read back open is sent back to
    /// the sink: whether it got there is for [`Pon::engine_check`] to tell.
    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn egress_open(&mut self, hw: &mut impl Hw, index: u8) -> Result<(), Error> {
        let b = bit(index as u32);
        if self.egress & b != 0 {
            return Ok(());
        }
        if hw.egress(index, true) {
            self.egress |= b;
            return Ok(());
        }
        hw.egress(index, false);
        Err(Error::Engine)
    }

    #[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
    fn egress_open(&mut self, _hw: &mut impl Hw, _index: u8) -> Result<(), Error> {
        Ok(())
    }

    fn track_registration(&mut self, hw: &mut impl Hw, reg_map: u32, ev: &mut Events) {
        if reg_map == self.reg_map {
            return;
        }
        let Some(index) = self.armed else {
            return;
        };
        let b = bit(index as u32);
        if reg_map & b != 0 {
            self.reg_map = reg_map;
            self.llid = llid_of(hw, index).unwrap_or(0);
            let hi = hw.rd(Epon(MPCP_OLT_MAC_HI));
            let lo = hw.rd(Epon(MPCP_OLT_MAC_LO));
            self.olt = [
                (hi >> 16) as u8,
                (hi >> 8) as u8,
                hi as u8,
                (lo >> 16) as u8,
                (lo >> 8) as u8,
                lo as u8,
            ];
            // The seed of the transmit scrambler of the 10G PCS is derived
            // from the address of the OLT, as the software in service does.
            let o = &self.olt;
            rmw(
                hw,
                Epon(XGPCS_TX_SEED_1),
                mask(15, 0),
                (o[0] as u32) << 8 | o[1] as u32,
            );
            hw.wr(
                Epon(XGPCS_TX_SEED_0),
                u32::from_be_bytes([o[2], o[3], o[4], o[5]]),
            );
            // Forget the REGISTER frame of this registration: the next one
            // the OLT sends takes it back.
            hw.wr(Epon(MPCP_IRQ_STATUS), u32::MAX);
            ev.push(Event::Registered {
                index,
                llid: self.llid,
            });
            // The OAM of the link starts now, before any user traffic. A
            // route that cannot be opened leaves the link mute, and one
            // that cannot be shown closed either takes the port dark.
            if self.egress_open(hw, index).is_err() {
                let _ = self.engine_check(hw, Reason::Deregistered, ev);
            }
        } else {
            // Lost: nothing re-arms on its own.
            // What happened since the registration, and whether the line is
            // still there: a fibre pulled out also ends a registration.
            let loss = Loss {
                status: hw.rd(Epon(MPCP_IRQ_STATUS)),
                signal: hw.rd(Epon(PSDS_STATUS)) & PSDS_LOS == 0,
                sync: hw.rd(Epon(GLB_STATUS)) & STATUS_PCS_SYNC_XG != 0,
            };
            hw.wr(Epon(MPCP_IRQ_STATUS), u32::MAX);
            ev.push(Event::Deregistered { index, loss });
            self.go_dark(hw, Reason::Deregistered, ev);
        }
    }

    fn track_link(&mut self, hw: &mut impl Hw, ev: &mut Events) {
        let serdes = hw.rd(Epon(PSDS_STATUS));
        let signal = serdes & PSDS_LOS == 0;
        let link = signal
            && serdes & PSDS_BER_NOTIFY != 0
            && hw.rd(Epon(GLB_STATUS)) & STATUS_PCS_SYNC_XG != 0;
        if link != self.link {
            self.link = link;
            ev.push(Event::Link(link));
            if link && hw.rd(Epon(XMAC_RX_CFG)) & XMAC_RX_ENA == 0 {
                // A restart that did not see the clocks come back left the
                // receiver of the MAC closed.
                rmw(hw, Epon(XMAC_RX_CFG), 0, XMAC_RX_ENA);
            }
            if !link && self.armed.is_some() {
                self.go_dark(hw, Reason::Deregistered, ev);
            }
        }
        // A signal without synchronisation: the receiver is restarted once
        // the signal has settled, then every three seconds for as long as
        // it does not synchronise. Never while the link is good, never
        // while transmitting.
        if signal && !link && self.armed.is_none() {
            self.unsynced += 1;
            if self.unsynced == RESTART_SETTLE_TICKS
                || self.unsynced >= RESTART_SETTLE_TICKS + RESTART_RETRY_TICKS
            {
                self.unsynced = RESTART_SETTLE_TICKS;
                self.serdes_restart(hw);
            }
        } else {
            self.unsynced = 0;
        }
    }

    pub(crate) fn status(&self, hw: &mut impl Hw) -> Status {
        let serdes = hw.rd(Epon(PSDS_STATUS));
        Status {
            up: self.phase == Phase::Listening,
            link: self.link,
            signal: serdes & PSDS_LOS == 0,
            serdes,
            audit: self.audit(hw),
            tripped: self.tripped,
            session: self.session.map_or(0, |s| s.owner),
            unlocked: self.session.is_some_and(|s| s.unlocked),
            armed: self.armed.is_some(),
            laser: self.laser,
            registered: self.reg_map != 0,
            llid: self.llid,
            olt: self.olt,
            encrypted: self.encrypted,
            traffic: self.traffic,
            module: self.module,
            detector: self.detector,
            fec_up: self.fec_up,
            fec_down: self.fec_down,
        }
    }

    /// The LLID index whose frames may be handed to the MAC for
    /// transmission, if any.
    pub(crate) fn tx_index(&self) -> Option<u8> {
        match self.armed {
            Some(i) if self.laser && self.reg_map & bit(i as u32) != 0 => Some(i),
            _ => None,
        }
    }

    /// The owner of the control session, if there is one.
    pub(crate) fn session_owner(&self) -> Option<u32> {
        self.session.map(|s| s.owner)
    }

    /// Whether the user traffic of LLID index `index` is open. Without it
    /// only the OAM of the link may be handed to the MAC.
    pub(crate) fn user_traffic(&self, index: u8) -> bool {
        self.traffic & bit(index as u32) != 0
    }

    // ---- Commands that can lead to a transmission ----

    /// Checks everything a transmission needs, at once.
    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn may_transmit(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        let s = self.session(hw, owner, now, ev)?;
        if !self.cfg.tx_allowed {
            return Err(Error::Denied(Denied::Board));
        }
        // Read first: a line found held high trips the port here.
        let watched = self.laser_watched(hw, ev);
        if self.tripped != 0 {
            return Err(Error::Denied(Denied::Tripped));
        }
        if !s.unlocked {
            return Err(Error::Denied(Denied::Locked));
        }
        if !watched {
            return Err(Error::Denied(Denied::LaserWatch));
        }
        if self.phase != Phase::Listening {
            return Err(Error::State);
        }
        Ok(())
    }

    /// Opens the gates of the transmit path in the reverse order of their
    /// closing: the sources first, the lines to the module after them, the
    /// pin of the module last.
    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn open_laser(&mut self, hw: &mut impl Hw) {
        self.laser = true;
        if self.cfg.mode == Mode::Sym10 {
            // Transmit side of the 10G PCS as the software in service sets
            // it: bus not swapped, laser control delay of 2.
            rmw(
                hw,
                Epon(XGPCS_TX_CTRL),
                XGPCS_TX_BUS_SWAP | XGPCS_TX_LASER_DELAY,
                2 << 16,
            );
        }
        for g in GATES.iter().rev() {
            if g.level != Level::Transmitter {
                continue;
            }
            if let Some(open) = self.open_value(g) {
                if gate_live(hw, g) {
                    rmw(hw, g.reg, g.mask, open);
                }
            }
        }
        hw.pin(Pin::TxDisable, false);
    }

    /// Lets the MAC answer the next discovery window for LLID index
    /// `index`: the first moment the ONU transmits.
    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    pub(crate) fn arm(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        index: u8,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.may_transmit(hw, owner, now, ev)?;
        // One link only: the first index.
        if index != 0 {
            return Err(Error::Invalid);
        }
        if self.armed.is_some() {
            return Err(Error::State);
        }
        if !self.link {
            return Err(Error::NoLink);
        }
        let audit = self.audit(hw);
        if audit != 0 {
            self.trip(hw, audit, ev);
            return Err(Error::Gate(audit));
        }

        // Nothing left in the upstream queues from an earlier life: the
        // upstream controller is reset, then set up as in service, with the
        // framing of the transmitter. None of this opens a gate, and a
        // failure leaves the port as dark as it was.
        upstream_reset(hw);
        self.upstream_init(hw, index)?;
        self.tx_framing(hw);

        self.armed = Some(index);
        self.open_laser(hw);
        // The discovery synchronisation time the software in service uses
        // with a single LLID.
        rmw(hw, Epon(MPCP_SYNC_TIME_CFG), mask(15, 11), 0x1f << 11);
        rmw(
            hw,
            Epon(MPCP_CFG1),
            CFG1_LLID_EN
                | CFG1_CLR_PERMIT
                | CFG1_DIS_GRANTING
                | CFG1_DIRECT_REGISTRATION
                | CFG1_REGISTRATION_INIT,
            CFG1_LLID_EN,
        );
        hw.wr(Epon(MPCP_OFFLINE), !bit(index as u32));
        hw.wr(Epon(MPCP_IRQ_STATUS), u32::MAX);
        rmw(
            hw,
            Epon(MPCP_REG_INDEX),
            mask(13, 8) | mask(4, 0),
            index as u32,
        );
        hw.wr(Epon(MPCP_REG_START), bit(0));

        let audit = self.audit(hw);
        if audit != 0 {
            self.trip(hw, audit, ev);
            return Err(Error::Gate(audit));
        }
        Ok(())
    }

    #[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
    pub(crate) fn arm(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        _index: u8,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev)?;
        Err(Error::Denied(Denied::NotBuilt))
    }

    /// Takes the registration of `index` back. Always allowed to the owner.
    pub(crate) fn disarm(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev)?;
        self.go_dark(hw, Reason::Closed, ev);
        Ok(())
    }

    /// Holds the transmitter off (`on` false: always obeyed) or lets it
    /// burst inside the grants again.
    pub(crate) fn laser(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        on: bool,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        if !on {
            self.session(hw, owner, now, ev)?;
            hw.pin(Pin::TxDisable, true);
            for g in GATES.iter().filter(|g| g.level == Level::Transmitter) {
                if gate_live(hw, g) {
                    rmw(hw, g.reg, g.mask, self.dark_value(g));
                }
            }
            self.laser = false;
            let audit = self.audit(hw);
            if audit != 0 {
                self.trip(hw, audit, ev);
                return Err(Error::Gate(audit));
            }
            return Ok(());
        }
        self.laser_on(hw, owner, now, ev)
    }

    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn laser_on(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.may_transmit(hw, owner, now, ev)?;
        if self.armed.is_none() {
            return Err(Error::State);
        }
        self.open_laser(hw);
        Ok(())
    }

    #[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
    fn laser_on(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev)?;
        Err(Error::Denied(Denied::NotBuilt))
    }

    /// Opens or closes the user traffic of a registered LLID index: what
    /// the network device of the port may send besides the OAM of the link,
    /// and what the forwarding engine may route to the index by itself.
    pub(crate) fn set_traffic(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        index: u8,
        open: bool,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        if index >= LLID_INDEXES {
            return Err(Error::Invalid);
        }
        if !open {
            self.session(hw, owner, now, ev)?;
            if self.forward_close(hw, index).is_err() {
                // The switch may still be open: the port goes dark, which
                // closes the route behind it and the gates of the MAC,
                // tries the switch again, and trips unless both then read
                // back closed.
                self.go_dark(hw, Reason::Closed, ev);
                return Err(Error::Engine);
            }
            self.set_traffic_map(hw, self.traffic & !bit(index as u32));
            return Ok(());
        }
        self.traffic_open(hw, owner, index, now, ev)
    }

    /// Makes the forwarding engine send to its sink what it routes to LLID
    /// index `index` by itself. The state forgets the switch only once it
    /// reads back closed.
    fn forward_close(&mut self, hw: &mut impl Hw, index: u8) -> Result<(), Error> {
        let b = bit(index as u32);
        if self.forward & b != 0 {
            if !hw.forward(index, false) {
                return Err(Error::Engine);
            }
            self.forward &= !b;
        }
        Ok(())
    }

    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn traffic_open(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        index: u8,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.may_transmit(hw, owner, now, ev)?;
        if self.reg_map & bit(index as u32) == 0 {
            return Err(Error::State);
        }
        if let Err(e) = self.egress_open(hw, index) {
            let _ = self.engine_check(hw, Reason::Closed, ev);
            return Err(e);
        }
        let b = bit(index as u32);
        self.set_traffic_map(hw, self.traffic | b);
        // Last: the engine routes to the index by itself only once the
        // index is registered, its route open and its user traffic open.
        // Recorded first: the switch may be open in part from here on.
        self.forward |= b;
        if !hw.forward(index, true) {
            // Not taken, or not in full: closed again. The user traffic of
            // the CPU stays open; what the engine routes goes to its sink.
            if self.forward_close(hw, index).is_err() {
                self.go_dark(hw, Reason::Closed, ev);
                return Err(Error::Engine);
            }
        }
        Ok(())
    }

    #[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
    fn traffic_open(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        _index: u8,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev)?;
        Err(Error::Denied(Denied::NotBuilt))
    }

    // ---- Transmit path: framing, upstream queues, REPORT, FEC ----

    /// The framing of the upstream transmitter, as the software in service
    /// sets it. The delay of its laser control is left alone: in service it
    /// holds its reset value.
    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn tx_framing(&self, hw: &mut impl Hw) {
        match self.cfg.mode {
            Mode::Down10Up1 => {
                // Gap of 12 bytes, frames limited to the maximum size.
                rmw(hw, Epon(MAC1G_TX_CFG), MAC1G_TX_FRAMING, MAC1G_TX_SIZE_LIMIT);
                rmw(
                    hw,
                    Epon(MAC1G_FRAME_SIZE),
                    mask(29, 16) | mask(13, 0),
                    0x3000 << 16 | 0x3000,
                );
                rmw(hw, Epon(MAC1G_RX_CFG), 0, MAC1G_MAX_SIZE_WITH_TAGS);
            }
            // Gap of 12 bytes.
            Mode::Sym10 => rmw(hw, Epon(XMAC_TX_CFG), XMAC_TX_IPG, 12 << 12),
        }
    }

    /// Sets the upstream controller up for LLID index `index`, from its
    /// reset values: buffer limits, the eight queues of the index, the
    /// REPORT format of two queue sets, backpressure towards the forwarding
    /// engine, the burst builder. FEC is off. The controller only builds a
    /// burst inside a grant of the MPCP engine: nothing here is a gate.
    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn upstream_init(&self, hw: &mut impl Hw, index: u8) -> Result<(), Error> {
        // Its buffer memory and its shaper initialise themselves.
        let mut ready = false;
        for _ in 0..POLL_TRIES {
            if hw.rd(Epon(PUC_BUFFERS_STATUS)) & PUC_BUFFERS_READY != 0
                && hw.rd(Epon(PUC_STATUS)) & PUC_SHAPER_READY != 0
            {
                ready = true;
                break;
            }
            hw.sleep_ms(1);
        }
        if !ready {
            return Err(Error::Timeout(Epon(PUC_STATUS)));
        }
        hw.wr(Epon(PUC_IRQ_ENABLE), 0);
        rmw(hw, Epon(PUC_CFG), PUC_CFG_COUNT | PUC_CFG_CRC, 2 << 16 | 2);
        rmw(hw, Epon(PDC_COUNT_CFG), mask(2, 0), 2);

        // Three buffer limits, and which one each queue obeys.
        for (n, limit) in UPSTREAM_LIMITS.into_iter().enumerate() {
            hw.wr(Epon(PUC_LIMITS + 4 * n as u32), limit);
        }
        let mut select = 0;
        for (q, limit) in UPSTREAM_LIMIT_OF_QUEUE.into_iter().enumerate() {
            select |= limit << (2 * q) | limit << (2 * q + 16);
        }
        for word in 0..4 {
            hw.wr(Epon(PUC_LIMIT_SELECT + 4 * word), select);
        }
        hw.wr(Epon(PUC_QUEUE_LAYOUT), 2);

        // REPORT: two queue sets, the first holding totals; thresholds at
        // their highest until the OLT provisions them.
        rmw(
            hw,
            Epon(PUC_REPORT_CFG),
            REPORT_QUEUE_SETS
                | REPORT_FEC_1G
                | REPORT_FIRST_SET_TOTAL
                | REPORT_LAST_SET_TOTAL
                | REPORT_OTHER_FORMATS,
            1 | REPORT_FIRST_SET_TOTAL,
        );
        hw.wr(Epon(PUC_REPORT_THRESHOLDS), 0x8000_8000);
        hw.wr(Epon(PUC_REPORT_THRESHOLDS + 4), 0x8000_8000);

        // The eight queues of the index, strict priority, and the entry.
        let i = index as u32;
        hw.wr(Epon(PUC_QUEUES_CMD), PUC_GO | i);
        wait_clear(hw, Epon(PUC_QUEUES_CMD), PUC_GO)?;
        let queue = |q: u32| (PUC_QUEUE_VALID | (UPSTREAM_QUEUES as u32 * i + q)) << (8 * (q % 4));
        hw.wr(Epon(PUC_QUEUES_DATA_0), queue(0) | queue(1) | queue(2) | queue(3));
        hw.wr(Epon(PUC_QUEUES_DATA_1), queue(4) | queue(5) | queue(6) | queue(7));
        rmw(
            hw,
            Epon(PUC_QUEUES_DATA_2),
            mask(31, 8) | PUC_QUEUES_WEIGHTED,
            PUC_QUEUES_VALID,
        );
        hw.wr(Epon(PUC_QUEUES_DATA_3), 0);
        rmw(hw, Epon(PUC_QUEUES_DATA_4), mask(7, 0), 0);
        hw.wr(Epon(PUC_QUEUES_CMD), PUC_GO | PUC_WRITE | i);
        wait_clear(hw, Epon(PUC_QUEUES_CMD), PUC_GO)?;

        // Each upstream queue holds back the queue of the forwarding engine
        // of the same priority.
        for voq in 0..PUC_BACKPRESSURE_MAP_ENTRIES {
            hw.wr(Epon(PUC_BACKPRESSURE_MAP_CMD), PUC_GO | voq);
            wait_clear(hw, Epon(PUC_BACKPRESSURE_MAP_CMD), PUC_GO)?;
            rmw(hw, Epon(PUC_BACKPRESSURE_MAP_DATA), mask(5, 0), voq & 7);
            hw.wr(Epon(PUC_BACKPRESSURE_MAP_CMD), PUC_GO | PUC_WRITE | voq);
            wait_clear(hw, Epon(PUC_BACKPRESSURE_MAP_CMD), PUC_GO)?;
        }
        rmw(
            hw,
            Epon(PUC_BACKPRESSURE),
            BACKPRESSURE_DROP | BACKPRESSURE_THRESHOLD | BACKPRESSURE_ENABLE,
            0x100 << 16 | BACKPRESSURE_ENABLE,
        );

        // Bursts: 20 bytes of overhead per frame, no FEC.
        rmw(
            hw,
            Epon(PUC_BURST_CFG),
            BURST_FRAME_OVERHEAD
                | BURST_SCHEDULE_MODE
                | BURST_WORD_ALIGNED
                | BURST_FEC_1G
                | BURST_MIN_WINDOW,
            0x14 | BURST_SCHEDULE_MODE,
        );
        Ok(())
    }

    /// Switches the upstream FEC encoder. In 10G down / 1G up mode the
    /// upstream controller is told as well: the room FEC takes in a burst is
    /// counted in what it builds and in what it reports.
    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn fec_upstream(&mut self, hw: &mut impl Hw, on: bool) {
        match self.cfg.mode {
            Mode::Down10Up1 => {
                let set = |bit: u32| if on { bit } else { 0 };
                rmw(
                    hw,
                    Epon(MAC1G_FEC_CTRL),
                    FEC_1G_ENCODE | FEC_1G_DECODE,
                    set(FEC_1G_ENCODE),
                );
                rmw(hw, Epon(GLB_MISC_CTRL), MISC_TX_FEC_1G, set(MISC_TX_FEC_1G));
                rmw(hw, Epon(PUC_BURST_CFG), BURST_FEC_1G, set(BURST_FEC_1G));
                rmw(hw, Epon(PUC_REPORT_CFG), REPORT_FEC_1G, set(REPORT_FEC_1G));
            }
            Mode::Sym10 => rmw(
                hw,
                Epon(GLB_XGPCS_FEC_CFG),
                XGPCS_FEC_TX_OFF,
                if on { 0 } else { XGPCS_FEC_TX_OFF },
            ),
        }
        self.fec_up = on;
    }

    #[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
    fn fec_upstream(&mut self, _hw: &mut impl Hw, _on: bool) {}

    fn fec_downstream(&mut self, hw: &mut impl Hw, on: bool) {
        rmw(
            hw,
            Epon(GLB_XGPCS_FEC_CFG),
            XGPCS_FEC_RX_MODE,
            if on { XGPCS_FEC_RX_ON } else { XGPCS_FEC_RX_OFF },
        );
        self.fec_down = on;
    }

    /// FEC as bring-up leaves it: no upstream encoder, downstream decoder.
    fn fec_defaults(&mut self, hw: &mut impl Hw) {
        if self.fec_up {
            self.fec_upstream(hw, false);
        }
        if !self.fec_down {
            self.fec_downstream(hw, true);
        }
    }

    /// The LLID index whose registration holds, if the kernel can have one.
    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn registered_index(&self) -> Result<u8, Error> {
        match self.armed {
            Some(i) if self.reg_map & bit(i as u32) != 0 => Ok(i),
            _ => Err(Error::State),
        }
    }

    #[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
    fn registered_index(&self) -> Result<u8, Error> {
        Err(Error::Denied(Denied::NotBuilt))
    }

    /// Sets FEC as the OLT provisions it: the upstream encoder (`up`), the
    /// downstream decoder (`down`), or both. The encoder is only switched
    /// on for a registered link; switching anything off, and the decoder,
    /// only need the session. What a session changed is undone with it.
    pub(crate) fn set_fec(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        up: Option<bool>,
        down: Option<bool>,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev)?;
        if up.is_none() && down.is_none() {
            return Err(Error::Invalid);
        }
        if up == Some(true) {
            self.registered_index()?;
        }
        if let Some(on) = down {
            self.fec_downstream(hw, on);
        }
        if let Some(on) = up {
            if on || self.fec_up {
                self.fec_upstream(hw, on);
            }
        }
        Ok(())
    }

    /// Sets the thresholds of the queue sets of the REPORT frames of a
    /// registered LLID index, the first `thresholds.len()` of them, in the
    /// units of the OLT. The hardware has one set of thresholds: they are
    /// those of the link.
    pub(crate) fn set_report_thresholds(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        index: u8,
        thresholds: &[u16],
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev)?;
        if thresholds.is_empty() || thresholds.len() > REPORT_QUEUE_SET_MAX {
            return Err(Error::Invalid);
        }
        if self.registered_index()? != index {
            return Err(Error::State);
        }
        self.report_thresholds(hw, thresholds);
        Ok(())
    }

    #[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
    fn report_thresholds(&self, hw: &mut impl Hw, thresholds: &[u16]) {
        for (n, t) in thresholds.iter().enumerate() {
            let shift = 16 * (n as u32 % 2);
            rmw(
                hw,
                Epon(PUC_REPORT_THRESHOLDS + 4 * (n as u32 / 2)),
                0xffff << shift,
                (*t as u32) << shift,
            );
        }
    }

    #[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
    fn report_thresholds(&self, _hw: &mut impl Hw, _thresholds: &[u16]) {}

    // ---- Downstream decryption ----

    /// Loads `key` in slot `slot` (0 or 1) of the association of LLID index
    /// `index`. `key` is in the byte order of the key exchange message: its
    /// first byte ends in the top byte of the word at the lowest address.
    pub(crate) fn set_key(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        index: u8,
        slot: u8,
        key: &[u8; 16],
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev)?;
        if index >= LLID_INDEXES || slot > 1 {
            return Err(Error::Invalid);
        }
        if self.reg_map & bit(index as u32) == 0 {
            return Err(Error::State);
        }
        sa_write_key(hw, index, slot, key)
    }

    /// Turns the decryption of an LLID index on or off. Off forgets its
    /// keys.
    pub(crate) fn set_encryption(
        &mut self,
        hw: &mut impl Hw,
        owner: u32,
        index: u8,
        on: bool,
        now: u64,
        ev: &mut Events,
    ) -> Result<(), Error> {
        self.session(hw, owner, now, ev)?;
        if index >= LLID_INDEXES {
            return Err(Error::Invalid);
        }
        let b = bit(index as u32);
        if !on {
            self.encrypted &= !b;
            return self.decrypt_off(hw, index);
        }
        if self.reg_map & b == 0 {
            return Err(Error::State);
        }
        rmw(hw, Epon(GLB_CORESEC10_CFG), CORESEC_RX_MODE, CORESEC_RX_AES_CTR);
        rmw(hw, Epon(XMAC_RX_DROP), XMAC_RX_DROP_OAM_SEC, 0);
        hw.wr(
            Epon(SEC_RX_LLID_SA_DATA),
            (index as u32) << 17 | bit(16) | self.llid as u32,
        );
        hw.wr(Epon(SEC_RX_LLID_SA_CMD), bit(31) | bit(30) | index as u32);
        wait_clear(hw, Epon(SEC_RX_LLID_SA_CMD), bit(31))?;
        self.encrypted |= b;
        Ok(())
    }

    fn decrypt_off(&mut self, hw: &mut impl Hw, index: u8) -> Result<(), Error> {
        hw.wr(Epon(SEC_RX_LLID_SA_DATA), 0x3f << 17);
        hw.wr(Epon(SEC_RX_LLID_SA_CMD), bit(31) | bit(30) | index as u32);
        let unbound = wait_clear(hw, Epon(SEC_RX_LLID_SA_CMD), bit(31));
        let k0 = sa_write_key(hw, index, 0, &[0; 16]);
        let k1 = sa_write_key(hw, index, 1, &[0; 16]);
        if self.encrypted == 0 {
            rmw(hw, Epon(GLB_CORESEC10_CFG), CORESEC_RX_MODE, CORESEC_RX_OFF);
        }
        unbound.and(k0).and(k1)
    }

    /// Frames received encrypted on an LLID index: the proof that a key is
    /// in use.
    pub(crate) fn rx_encrypted(&self, hw: &mut impl Hw, index: u8) -> Result<u32, Error> {
        hw.wr(Epon(SEC_RX_STATS_CMD), bit(31) | index as u32);
        wait_clear(hw, Epon(SEC_RX_STATS_CMD), bit(31))?;
        Ok(hw.rd(Epon(SEC_RX_PKT_ENCRYPTED)))
    }
}

/// A raw word of the MPCP counters of the MAC: `tx` selects the transmit
/// side, `index` an LLID index or [`MIB_PORT`], `counter` the word.
///
/// A word of an LLID index packs several counters. Transmit side, word 0:
/// REGISTER_REQ frames in bits 31:24, REGISTER_ACK frames in bits 23:16,
/// REPORT frames in bits 15:0; word 1: OAM frames in bits 15:0. Receive
/// side, word 0: REGISTER frames in bits 23:16, GATE frames in bits 15:0;
/// word 1: MPCP frames with an unknown opcode in bits 31:16, OAM frames in
/// bits 15:0.
pub(crate) fn mib(hw: &mut impl Hw, tx: bool, index: u32, counter: u32) -> u32 {
    let (cmd, data) = if tx {
        (MIB_TX_CMD, MIB_TX_DATA)
    } else {
        (MIB_RX_CMD, MIB_RX_DATA)
    };
    hw.wr(Epon(cmd), MIB_GO | index << 5 | counter);
    match wait_clear(hw, Epon(cmd), MIB_GO) {
        Ok(()) => hw.rd(Epon(data)),
        Err(_) => 0,
    }
}

/// Index of the port counters for [`mib`].
pub(crate) const MIB_PORT_INDEX: u32 = MIB_PORT;

/// The LLID the MAC stored for a registered index.
fn llid_of(hw: &mut impl Hw, index: u8) -> Option<u16> {
    for n in 0..LLID_ENTRIES {
        let e = hw.rd(Epon(GLB_LLID_TABLE + 4 * n));
        if e & LLID_VALID != 0 && e & LLID_FLAG == 0 && (e >> 24) & 0x1f == index as u32 {
            return Some((e & LLID_VALUE) as u16);
        }
    }
    None
}

/// Removes the LLID of an index from the table of the MAC.
fn llid_delete(hw: &mut impl Hw, index: u8) -> Result<(), Error> {
    let i = index as u32;
    hw.wr(Epon(GLB_LLID_CMD_DATA), i << 24 | i << 16);
    hw.wr(Epon(GLB_LLID_CMD), bit(0));
    wait_clear(hw, Epon(GLB_LLID_CMD), bit(0))
}

fn sa_command(hw: &mut impl Hw, index: u8, write: bool) -> Result<(), Error> {
    let w = if write { bit(1) } else { 0 };
    hw.wr(Epon(SEC_RX_SA_CMD), (index as u32) << 2 | w | bit(0));
    wait_clear(hw, Epon(SEC_RX_SA_CMD), bit(0))
}

/// Writes one key slot of the receive association `index`.
fn sa_write_key(hw: &mut impl Hw, index: u8, slot: u8, key: &[u8; 16]) -> Result<(), Error> {
    if hw.rd(Epon(SEC_SA_READY)) & bit(0) == 0 {
        return Err(Error::Timeout(Epon(SEC_SA_READY)));
    }
    sa_command(hw, index, false)?;
    let ctrl = hw.rd(Epon(SEC_RX_SA_CTRL));
    let fields = hw.rd(Epon(SEC_RX_SA_WRITE_MASK));
    let (base, select) = if slot == 0 {
        (SEC_RX_SA_KEY0, bit(0))
    } else {
        (SEC_RX_SA_KEY1, bit(2))
    };
    for (n, w) in key.chunks_exact(4).enumerate() {
        hw.wr(
            Epon(base + 4 * n as u32),
            u32::from_be_bytes([w[0], w[1], w[2], w[3]]),
        );
    }
    hw.wr(Epon(SEC_RX_SA_CTRL), ctrl);
    hw.wr(Epon(SEC_RX_SA_WRITE_MASK), fields | select);
    let done = sa_command(hw, index, true);
    // Do not leave key material in the data registers.
    for n in 0..4 {
        hw.wr(Epon(base + 4 * n), 0);
    }
    done
}

/// Reads the three counters that tell a transmission. The burst counter and
/// the counter of MPCP frames restart from zero when read.
fn read_watch(hw: &mut impl Hw) -> TxWatch {
    TxWatch {
        ctrl_frames: hw.rd(Epon(XMAC_CTRL_FRAMES_TX)),
        bursts: hw.rd(Epon(GLB_BURST_COUNT)),
        mpcp_frames: hw.rd(Epon(MPCP_TX_PKTS)),
    }
}

impl TxWatch {
    /// The audit bits of the counters that differ from `last`.
    fn moved(&self, last: &TxWatch) -> u32 {
        let mut audit = 0;
        if self.ctrl_frames != last.ctrl_frames {
            audit |= AUDIT_TX_COUNTER;
        }
        if self.bursts != last.bursts {
            audit |= AUDIT_BURST_COUNTER;
        }
        if self.mpcp_frames != last.mpcp_frames {
            audit |= AUDIT_MPCP_TX;
        }
        audit
    }
}

/// The bits of each register of the analog page of the serdes, by word
/// index, as the register list of the SoC defines them. A list of settings
/// may only write those: a bit without a role, or an offset beyond the page,
/// is refused. One entry is wider than the register list says: the two
/// equaliser thresholds at 0x16c take six bits each in the settings in
/// service on these boards.
const PSDS_ANALOG_BITS: [u16; 128] = [
    0x0001, 0xff74, 0xdf3f, 0x1f5f, 0xffff, 0x7fef, 0xffff, 0x7fff,
    0x1fff, 0x337d, 0xffff, 0x8000, 0xffff, 0x0f0f, 0x3fff, 0x003f,
    0xffff, 0x00ff, 0xffff, 0x0073, 0xffff, 0xffff, 0x07ff, 0xffff,
    0xfff7, 0x7f3f, 0x1f5f, 0xffff, 0xff0f, 0xffff, 0x7fff, 0x1fff,
    0x03ff, 0x7f1f, 0x7f7f, 0x0fff, 0x0037, 0x00ff, 0x0ffd, 0x003f,
    0x7f7f, 0x7fff, 0x1fff, 0x337d, 0xffff, 0x03ff, 0xfff7, 0x1fff,
    0x3fff, 0x17ff, 0x3fff, 0x07ff, 0x773f, 0x17ff, 0x7fff, 0x71ff,
    0x07ff, 0x3fff, 0xffff, 0x3f0f, 0xffff, 0xffff, 0xf377, 0xffff,
    0x3ff7, 0x1f1f, 0xff7f, 0xffff, 0xffff, 0x0fff, 0xffff, 0x3f3f,
    0x3f3f, 0x3f3f, 0x3fff, 0x1f1f, 0x1f1f, 0x1f1f, 0x7f7f, 0x3fff,
    0x7fff, 0x7f3f, 0x7f7f, 0xff1f, 0x0fff, 0xffff, 0x7fff, 0x7777,
    0x0fff, 0x001f, 0x3f1f, 0x3f3f, 0x7fff, 0x003f, 0x7f7f, 0x3f3f,
    0x3f3f, 0x3f3f, 0x1f3f, 0x1f1f, 0x1f1f, 0x1f1f, 0x1f1f, 0x1f1f,
    0x001f, 0x007f, 0xf71f, 0xffff, 0x3f3f, 0xffff, 0xffff, 0xc00f,
    0x0003, 0xffe3, 0x3fff, 0xffff, 0x0fff, 0xffff, 0xffc7, 0xff7d,
    0x3fff, 0xffff, 0x0fff, 0xffc0, 0x007f, 0xff33, 0x3fff, 0xfff1,
];

/// Bits of the analog page that are defined and that a list may not set, by
/// offset: test enables of the clock reference, of the two PLLs, of the
/// receiver and of its equaliser, of the impedance calibration, and the
/// test, override and forcing bits of the transmitter.
const PROFILE_REFUSED: [(u32, u32); 7] = [
    (0x000, bit(0)),
    (0x014, bit(14)),
    (0x04c, bit(4)),
    (0x060, bit(4)),
    (PSDS_TX_ANALOG, PSDS_TX_ANALOG_TESTS),
    (0x094, bit(5) | bit(15)),
    (0x0b8, bit(2)),
];

/// What a list of settings may write at `off`: nothing outside the analog
/// page, nothing the register list does not define, no test bit.
fn profile_allowed(off: u32) -> u32 {
    if off >= PSDS_PROFILE_END || off % 4 != 0 {
        return 0;
    }
    let refused = PROFILE_REFUSED
        .iter()
        .find(|r| r.0 == off)
        .map_or(0, |r| r.1);
    PSDS_ANALOG_BITS[(off / 4) as usize] as u32 & !refused
}

/// Checks a serdes profile: a list of pairs (offset, value) for the analog
/// registers of the serdes page and for its first control registers, and
/// for nothing else. It is a white list: a pair of the analog page passes
/// only if its offset is a register there, its value only sets bits that
/// have a role and are not test, override or forcing bits, and, for the
/// burst-enable output stage, if the value is the one the driver programs
/// for the polarity select of the board; a pair of the control registers
/// passes if it sets no transmit test mode and does not name the status.
/// An odd length is refused as well.
pub(crate) fn profile_check(profile: &[u32], select: u8) -> Result<(), Error> {
    if profile.len() % 2 != 0 {
        return Err(Error::Invalid);
    }
    for pair in profile.chunks_exact(2) {
        let (off, v) = (pair[0], pair[1]);
        let ok = if off < PSDS_PROFILE_END {
            off % 4 == 0
                && v & !profile_allowed(off) == 0
                && (off != PSDS_BURST_STAGE || v == burst_stage(select))
        } else {
            off < PSDS_CONTROL_END
                && off % 4 == 0
                && PSDS_PAGE + off != PSDS_STATUS
                && v & !control_allowed(off) == 0
        };
        if !ok {
            return Err(Error::Profile(off));
        }
    }
    Ok(())
}

/// What a list of settings may write in a control register of the serdes:
/// nothing in the status, no transmit test mode, no pattern generator, and
/// nothing beyond the registers the settings in service hold.
fn control_allowed(off: u32) -> u32 {
    if off >= PSDS_CONTROL_END {
        return 0;
    }
    match PSDS_PAGE + off {
        PSDS_STATUS => 0,
        PSDS_GEARBOX => 0xffff & !GEARBOX_TX_TESTS,
        PSDS_PATTERN_CTRL => 0xffff & !PATTERN_TX,
        _ => 0xffff,
    }
}

/// The value a list of settings gives a control register, if it holds it.
fn profile_value(profile: &[u32], reg: u32) -> Option<u32> {
    profile
        .chunks_exact(2)
        .rev()
        .find(|pair| PSDS_PAGE + pair[0] == reg)
        .map(|pair| pair[1])
}

/// The value written for a pair of a profile: whatever was checked, the
/// bits that belong to the driver are the driver's.
fn profile_word(off: u32, v: u32, select: u8) -> u32 {
    match off {
        PSDS_BURST_STAGE => burst_stage(select),
        PSDS_TX_ANALOG => v & !PSDS_TX_ANALOG_TESTS,
        _ => v,
    }
}
