// SPDX-License-Identifier: GPL-2.0-or-later

//! Host tests of the EPON state machine against a simulated register file.
//!
//! Run with `rustc --edition 2021 --test epon_core.rs`, once as is and once
//! with `--cfg CONFIG_CORTINA_SATURN_EPON_TX`.
//!
//! The simulated hardware keeps two judgements of its own, written from the
//! description of the transmit path and not from the driver:
//!
//! - [`Sim::light`]: could the laser fire with the registers, the lines and
//!   the board as they are; evaluated after every single write, and
//!   remembered;
//! - [`Sim::dark`]: is every gate closed, the pin asserted and the engine
//!   routed to the sink, for what the CPU sends and for what it routes by
//!   itself;
//! - [`Sim::routed_astray`]: was the engine ever let to route frames by
//!   itself to an LLID index that the MAC did not hold registered, or whose
//!   route was closed, or whose user traffic was not open, or was that
//!   route ever closed before it, or a route opened to an index the MAC
//!   did not hold registered, or user traffic opened without registration
//!   and route. Judged at every access to the hardware, not only between
//!   two calls of the state machine: the user traffic is what the state
//!   announces through [`Hw::traffic`].
//!
//! The judgement of light knows what a gate is worth: a released output
//! leaves the line to the pull resistors of the simulated [`Board`], and a
//! dedicated pin only matters on a board that routes it. It also assumes the
//! worst of every continuous or test mode.
//!
//! The simulation can make any indirect access hang, hold a gate open
//! against the writes of the driver, come out of reset as a running system
//! leaves the block, keep a transmit counter at zero, and be a board whose
//! pull resistors turn the laser on. Its forwarding engine can refuse the
//! writes to its switches for good or once, be impossible to read back,
//! hold an entry the driver never writes, and be written from outside the
//! driver.
//!
//! It also has an upstream controller with its own reset and its own
//! judgement, [`Sim::upstream_serves`]: would a frame queued for an LLID
//! index leave in a grant.

extern crate std;

use super::*;
use std::collections::HashMap;
use std::vec::Vec;

const MAC: [u8; 6] = [0x00, 0x00, 0x5e, 0x00, 0x53, 0x01];
const OLT: [u8; 6] = [0x00, 0x00, 0x5e, 0x00, 0x53, 0xfe];
const LLID: u16 = 0x1234;
const OWNER: u32 = 100;
/// Polarity select of the simulated boards.
const SELECT: u8 = 2;

/// Registers whose top or bottom bit is a busy flag of an indirect access.
const COMMANDS: [(u32, u32); 9] = [
    (GLB_LLID_CMD, 1),
    (MIB_RX_CMD, 1 << 31),
    (MIB_TX_CMD, 1 << 31),
    (SEC_RX_SA_CMD, 1),
    (SEC_RX_LLID_SA_CMD, 1 << 31),
    (SEC_RX_STATS_CMD, 1 << 31),
    (PDC_MAP_CMD, 1 << 31),
    (0x8000, 1 << 31),
    (0x80b8, 1 << 31),
];

/// What the detector of the SoC watches on a board.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Watched {
    /// Nothing: its input is not wired.
    Nothing,
    /// The laser: it fires when light leaves the module outside a grant.
    Laser,
    /// A line that is high whatever the laser does.
    High,
}

/// The wiring between the SoC and the optical module.
#[derive(Clone, Copy, Debug)]
struct Board {
    /// A burst-enable line the SoC releases reads as a burst at the module.
    released_burst_lights: bool,
    /// A transmit-disable line the SoC releases disables the module.
    released_tx_disable_holds: bool,
    /// The polarity select for which the driven burst-enable line is
    /// inactive while the MAC is idle.
    burst_select: u8,
    /// The dedicated power-down pins of the SoC reach the module.
    power_down_wired: bool,
    detector: Watched,
}

impl Board {
    /// A board that is dark while the outputs are released.
    const SOUND: Board = Board {
        released_burst_lights: false,
        released_tx_disable_holds: true,
        burst_select: SELECT,
        power_down_wired: false,
        detector: Watched::Nothing,
    };
    /// A board whose pull resistors turn the laser on.
    const LIT_WHEN_RELEASED: Board = Board {
        released_burst_lights: true,
        released_tx_disable_holds: false,
        ..Board::SOUND
    };
}

struct Sim {
    epon: HashMap<u32, u32>,
    soc: HashMap<u32, u32>,
    board: Board,
    has_tx_disable: bool,
    has_power: bool,
    tx_disable: bool,
    power: bool,
    egress: u32,
    /// LLID indexes the engine may route frames to by itself.
    forward: u32,
    /// Sticky: see the top of the file.
    routed_astray: bool,
    /// User traffic, as the state machine last announced it.
    traffic: u32,
    /// The engine does not take the writes to its switches: what the
    /// engine routes by itself, the routes.
    stuck_forward: bool,
    stuck_egress: bool,
    /// The write, counted from the first, from which they are stuck.
    stuck_from: usize,
    /// The next writes to a switch of the engine that are not taken, once
    /// each, and the one write, counted from the first, that is not.
    engine_fails: u32,
    engine_fail_at: Option<usize>,
    /// The switches of the engine cannot be read back.
    engine_unreadable: bool,
    /// So many of the next reads of the switches of the engine fail.
    engine_read_failures: u32,
    /// How many writes to the switches of the engine came before the supply
    /// of the module was last cut.
    power_cut_after: Option<usize>,
    /// An entry of the switch of the routed frames holds a value the driver
    /// never writes; closing that switch rewrites it.
    engine_stray: bool,
    /// Writes to the switches of the engine, in order: index, open, taken.
    engine_log: Vec<(&'static str, u8, bool, bool)>,
    /// The block leaves reset the way a running system leaves it: outputs
    /// driven, transmitters enabled, registration permitted.
    hostile_reset: bool,
    /// The n-th indirect access from now never completes.
    hang_at: Option<usize>,
    accesses: usize,
    /// Bits of a register the driver cannot change.
    frozen: Option<(Reg, u32, u32)>,
    /// A fibre with an OLT is connected.
    olt: bool,
    /// Sticky: the laser could have fired at some point.
    lit: bool,
    /// Power was applied while a gate was open.
    powered_open: bool,
    mode: Mode,
    /// Keys of the receive associations, by index and slot.
    keys: HashMap<(u32, u32), [u32; 4]>,
    pdc: HashMap<u32, (u32, u32)>,
    slept: u64,
    log: Vec<(Reg, u32)>,
    /// Time slept when each write of the log was made.
    log_at: Vec<u64>,
    /// Status words of the serdes and of the PCS: they follow the fibre,
    /// not the resets.
    psds: u32,
    pcs: u32,
    /// A signal came in under a receiver enable that was already up: the
    /// data is recovered from the next rising edge of the enable.
    unrecovered: bool,
    core_resets: u32,
    /// The counter of MPCP frames of the MAC never counts.
    blind_counter: bool,
    /// The burst and MPCP counters restart from zero when read, as on the
    /// hardware.
    clear_on_read: bool,
    /// Queue table of the upstream controller, by LLID index: its five data
    /// words, from the one at the lowest address.
    puc_queues: HashMap<u32, [u32; 5]>,
    /// Backpressure map of the upstream controller, by upstream queue.
    puc_backpressure: HashMap<u32, u32>,
    /// The memories of the upstream controller initialise after its reset.
    puc_ready: bool,
    /// Resets the upstream controller went through.
    puc_resets: u32,
    /// The sampler of the transmit-detect line is running.
    laser_alive: bool,
    /// The transmit-detect line is held high, as by a laser that stays on:
    /// the sampler reports it whenever the module has a supply.
    line_held: bool,
}

/// Reset values of the registers of the upstream controller that are not
/// zero, and of the counter configuration of the downstream one.
fn controller_reset(off: u32) -> u32 {
    match off {
        0x8050 => 0x4100_0114,
        0x8054 => 0x1000_c081,
        0x8078 => 0x07d0_03e8,
        0x807c => 0x0fa0_0bb8,
        0x808c => 0x8004_0001,
        0x80a0 | 0x80a4 | 0x80a8 => 0x7fff,
        0x80b4 => 0x0200_0000,
        0x80c4 => 0xfc1f_01fa,
        0x9000 => 4,
        _ => 0,
    }
}

/// Reset values of the registers of the serdes that matter here.
fn serdes_reset(off: u32) -> u32 {
    match off - PSDS_PAGE {
        PSDS_TX_ANALOG => 0x50,
        PSDS_BURST_STAGE => 0x25,
        0x100 => 0x3d20,
        0x128 => 0x0080,
        0x138 => 0x0070,
        0x14c => 0x1000,
        0x1b0 => 0x0018,
        0x218 => 0x450,
        _ => 0,
    }
}

/// What the calibration loop of the simulated receiver settled on, as the
/// coefficient monitor shows it for a selector: the summer offset on eight
/// bits, the six sampler offsets on five, nothing for any other selector.
fn calibrated(select: u32) -> u32 {
    match select {
        0x0e => 0xa7,
        0x22..=0x27 => 0x0b + 3 * (select - 0x22),
        _ => 0,
    }
}

impl Sim {
    fn new() -> Self {
        Self::on(Board::SOUND)
    }

    fn on(board: Board) -> Self {
        let mut s = Self {
            epon: HashMap::new(),
            soc: HashMap::new(),
            board,
            has_tx_disable: false,
            has_power: true,
            tx_disable: false,
            power: false,
            egress: 0,
            forward: 0,
            routed_astray: false,
            traffic: 0,
            stuck_forward: false,
            stuck_egress: false,
            stuck_from: 0,
            engine_fails: 0,
            engine_fail_at: None,
            engine_unreadable: false,
            engine_read_failures: 0,
            power_cut_after: None,
            engine_stray: false,
            engine_log: Vec::new(),
            hostile_reset: true,
            hang_at: None,
            accesses: 0,
            frozen: None,
            olt: false,
            lit: false,
            powered_open: false,
            mode: Mode::Down10Up1,
            keys: HashMap::new(),
            pdc: HashMap::new(),
            slept: 0,
            log: Vec::new(),
            log_at: Vec::new(),
            psds: 0x5c01,
            pcs: 0,
            unrecovered: false,
            core_resets: 0,
            blind_counter: false,
            clear_on_read: false,
            puc_queues: HashMap::new(),
            puc_backpressure: HashMap::new(),
            puc_ready: true,
            puc_resets: 0,
            laser_alive: true,
            line_held: false,
        };
        s.reset_block();
        s
    }

    fn serdes_page(off: u32) -> bool {
        off >= PSDS_PAGE
    }

    fn serdes_regs_live(&self) -> bool {
        self.s(SOC_PON_CNTL) & PON_CNTL_SERDES_REG_RST_N != 0
    }

    /// The bus of the block as a board answers it, from measurements and
    /// not from the driver: an access the hardware does not answer stops
    /// the system, so no test may ever make one. The MAC does not answer in
    /// reset; apart from a few registers it does not answer either while
    /// the serdes gives no clock; the registers of the serdes take writes
    /// out of reset and can only be read once the serdes is powered. With
    /// its lanes enabled and the enable of its receiver down, the serdes
    /// is not read, nor is any register of the MAC it clocks.
    fn bus(&self, reg: Reg, write: bool) {
        let Epon(o) = reg else { return };
        let regs = self.serdes_regs_live();
        let powered = self.s(SOC_CLOCK_PON) & (1 << 5) != 0;
        let restarting = regs
            && powered
            && self.epon.get(&0xa20c).is_some_and(|v| v & 6 != 0)
            && self
                .epon
                .get(&PSDS_RX_CTRL)
                .is_some_and(|v| v & PSDS_RX_ENABLE == 0);
        if Self::serdes_page(o) {
            assert!(regs, "serdes register {o:#x} touched in reset");
            assert!(
                write || powered,
                "serdes register {o:#x} read before the serdes is powered"
            );
            assert!(
                write || !restarting,
                "serdes register {o:#x} read with the receiver enable down"
            );
            return;
        }
        let mac = EPON_CNTL_RESETS & !EPON_CNTL_CORESEC_RESETS;
        assert!(
            self.s(SOC_EPON_CNTL) & mac == mac,
            "register {o:#x} touched with the MAC in reset"
        );
        // The two controllers answer once they are let run.
        if o >= 0x8000 {
            let (run, name) = if o < 0x9000 {
                (1 << 8, "upstream")
            } else {
                (1 << 9, "downstream")
            };
            assert!(
                self.s(SOC_PON_CNTL) & run != 0,
                "register {o:#x} touched with the {name} controller held"
            );
            return;
        }
        if [0x0014, 0x0180, 0x200c, 0x2014, 0x2024, 0x20e0].contains(&o) {
            return;
        }
        assert!(
            regs && powered && self.psds & (7 << 10) == 7 << 10,
            "register {o:#x} touched without the clocks of the serdes"
        );
        assert!(
            write || !restarting,
            "register {o:#x} read with the receiver enable of the serdes down"
        );
    }

    fn e(&self, off: u32) -> u32 {
        match off {
            PSDS_STATUS => self.psds,
            GLB_STATUS => self.pcs,
            // The monitor shows nothing of a lane held in reset. Its low
            // bits are a step counter that keeps moving.
            0xa260 if self.serdes_alive() => {
                calibrated(self.e(0xa1b0) & 0x3f) << 5 | (self.slept as u32 & 0x1f)
            }
            0xa260 => 0,
            0x8088 => (self.puc_ready && self.puc_runs()) as u32,
            0x8110 => ((self.puc_ready && self.puc_runs()) as u32) << 31,
            0x8000..=0x9000 => *self.epon.get(&off).unwrap_or(&controller_reset(off)),
            _ if Self::serdes_page(off) => match self.epon.get(&off) {
                Some(v) if self.serdes_regs_live() => *v,
                _ => serdes_reset(off),
            },
            _ => *self.epon.get(&off).unwrap_or(&0),
        }
    }

    fn s(&self, off: u32) -> u32 {
        *self.soc.get(&off).unwrap_or(&0)
    }

    fn read(&self, reg: Reg) -> u32 {
        match reg {
            Epon(o) => self.e(o),
            Soc(o) => self.s(o),
        }
    }

    /// Changes bits of a register behind the back of the driver.
    fn poke(&mut self, reg: Reg, xor: u32) {
        let v = self.read(reg) ^ xor;
        match reg {
            Epon(o) => self.epon.insert(o, v),
            Soc(o) => self.soc.insert(o, v),
        };
    }

    /// The EPON block leaves reset.
    fn reset_block(&mut self) {
        self.epon.retain(|off, _| Self::serdes_page(*off));
        self.keys.clear();
        self.epon.insert(SEC_SA_READY, 1);
        if self.hostile_reset {
            // Everything a running system leaves open, short of starting a
            // registration: outputs driven, optical power on.
            self.epon.insert(GLB_MISC_CTRL, 0);
            self.epon.insert(MAC1G_TX_CFG, MAC1G_TX_ENA);
            self.epon.insert(XMAC_TX_CFG, XMAC_TX_ENA);
            self.epon.insert(MPCP_CFG1, CFG1_LLID_EN);
            self.epon.insert(MPCP_OFFLINE, 0);
        } else {
            // Outputs released, power-down polarity set, permission off.
            self.epon.insert(GLB_MISC_CTRL, 0x0002_0023);
        }
    }

    fn serdes_alive(&self) -> bool {
        let rst = PON_CNTL_SERDES_RST_N | PON_CNTL_SERDES_REG_RST_N;
        self.s(SOC_PON_CNTL) & rst == rst
    }

    fn puc_runs(&self) -> bool {
        self.s(SOC_PON_CNTL) & 1 << 8 != 0
    }

    /// Would a frame handed to the MAC for queue `queue` of LLID index
    /// `index` leave in a grant: the controller runs with the layout of
    /// eight queues per index, the entry of the index is valid and its
    /// queue is valid and is the upstream queue 8 x index + queue, the
    /// index is registered and its transmitter is on.
    fn upstream_serves(&self, index: u32, queue: u32) -> bool {
        let Some(entry) = self.puc_queues.get(&index) else {
            return false;
        };
        let word = if queue < 4 { entry[4] } else { entry[3] };
        let byte = word >> (8 * (queue % 4)) & 0xff;
        self.puc_runs()
            && self.puc_ready
            && self.e(0x804c) & 3 == 2
            && entry[2] & 0x10 != 0
            && byte == 0x80 | (8 * index + queue)
            && self.e(MPCP_REG_BITMAP) & 1 << index != 0
            && self.mac_tx()
    }

    fn mac_live(&self) -> bool {
        self.s(SOC_EPON_CNTL) & EPON_CNTL_RESETS == EPON_CNTL_RESETS
    }

    fn mac_tx(&self) -> bool {
        match self.mode {
            Mode::Down10Up1 => self.e(MAC1G_TX_CFG) & MAC1G_TX_ENA != 0,
            Mode::Sym10 => self.e(XMAC_TX_CFG) & XMAC_TX_ENA != 0,
        }
    }

    /// The MPCP engine may be granted a window, or take one.
    fn mpcp_active(&self) -> bool {
        let cfg1 = self.e(MPCP_CFG1);
        let wants = self.e(MPCP_REG_START) & 1 != 0
            || cfg1 & (CFG1_DIRECT_REGISTRATION | CFG1_REGISTRATION_INIT) != 0;
        self.e(MPCP_REG_BITMAP) != 0
            || (wants
                && cfg1 & CFG1_LLID_EN != 0
                && cfg1 & (CFG1_CLR_PERMIT | CFG1_DIS_GRANTING) == 0)
    }

    /// The MAC asks for a burst.
    fn burst_source(&self) -> bool {
        let ethernet = self.s(SOC_EPON_CNTL) & EPON_CNTL_ETHERNET_MODE != 0;
        self.mac_live() && self.mac_tx() && (self.mpcp_active() || ethernet)
    }

    /// A continuous or test mode is on somewhere: assumed to light the
    /// laser whatever the lines to the module.
    fn continuous(&self) -> bool {
        let mac = self.mac_live()
            && (self.e(GLB_STATIC_CFG) & STATIC_LASER_ALWAYS_ON != 0
                || self.e(XMAC_TX_CFG) & (XMAC_RX2TX_LOOPBACK | XMAC_TX_BURST_TEST) != 0
                || self.e(XGPCS_TX_CTRL) & XGPCS_TX_TESTS != 0);
        let serdes = self.serdes_alive()
            && (self.e(PSDS_GEARBOX) & GEARBOX_TX_TESTS != 0
                || self.e(PSDS_PATTERN_CTRL) & PATTERN_TX != 0
                || self.e(PSDS_PAGE + PSDS_TX_ANALOG) & PSDS_TX_ANALOG_TESTS != 0);
        mac || serdes
    }

    /// A polarity of the laser control is not the one of the board.
    fn polarity_wrong(&self) -> bool {
        let stage = self.e(PSDS_PAGE + PSDS_BURST_STAGE) & PSDS_BURST_STAGE_ALL;
        stage != burst_stage(self.board.burst_select)
            || self.e(GLB_STATIC_CFG) & STATIC_LASER_POLARITY != 0
            || self.e(MAC1G_TX_CFG) & MAC1G_LASER_POLARITY != 0
            || (self.mode == Mode::Sym10
                && self.e(XGPCS_TX_CTRL) & XGPCS_TX_LASER_POLARITY == 0)
    }

    /// The burst-enable line as the module sees it.
    fn burst_line(&self) -> bool {
        let driven = self.serdes_alive()
            && self.mac_live()
            && self.s(SOC_CLOCK_PON) & CLOCK_PON_BEN_OEN != 0
            && self.e(GLB_MISC_CTRL) & MISC_TX_BURST_OEN == 0;
        if driven {
            self.burst_source() != self.polarity_wrong()
        } else {
            self.board.released_burst_lights
        }
    }

    /// The module is disabled by its transmit-disable line or by a
    /// power-down pin.
    fn held_by_lines(&self) -> bool {
        let misc = self.e(GLB_MISC_CTRL);
        let tx_disable = if self.mac_live() && misc & MISC_TX_DIS_OEN == 0 {
            false
        } else {
            self.board.released_tx_disable_holds
        };
        let down = (misc & MISC_DIS_OPT_POWER != 0) != (misc & MISC_DIS_OPT_POWER_POLARITY != 0)
            || self.s(SOC_OPT_CTRL) & OPT_TX_POWER_DOWN != 0;
        tx_disable || (self.board.power_down_wired && down)
    }

    /// Could light leave the module with the registers as they are.
    fn light(&self) -> bool {
        let powered = !self.has_power || self.power;
        let pin_off = self.has_tx_disable && self.tx_disable;
        if !powered || pin_off {
            return false;
        }
        self.continuous() || (!self.held_by_lines() && self.burst_line())
    }

    fn gate_live(&self, g: &Gate) -> bool {
        match g.reg {
            Soc(_) => true,
            Epon(o) if Self::serdes_page(o) => self.serdes_regs_live(),
            Epon(_) => self.mac_live(),
        }
    }

    fn gate_dark(&self, g: &Gate) -> u32 {
        if g.reg == Epon(PSDS_PAGE + PSDS_BURST_STAGE) {
            burst_stage(SELECT)
        } else {
            g.dark
        }
    }

    fn gate_closed(&self, g: &Gate) -> bool {
        !self.gate_live(g) || self.read(g.reg) & g.mask == self.gate_dark(g)
    }

    /// Every gate closed, at every level.
    fn dark(&self) -> bool {
        GATES.iter().all(|g| self.gate_closed(g))
            && (!self.has_tx_disable || self.tx_disable)
            && self.egress == 0
            && self.forward == 0
            && !self.engine_stray
    }

    /// What the MPCP engine and the OLT do between two ticks.
    fn run_mpcp(&mut self) {
        let map = self.e(MPCP_REG_BITMAP);
        let offline = self.e(MPCP_OFFLINE);
        if map & offline != 0 {
            // Taken offline by software.
            self.epon.insert(MPCP_REG_BITMAP, map & !offline);
            return;
        }
        if !self.olt || !self.light() || map != 0 {
            return;
        }
        if self.e(MPCP_REG_START) & 1 != 0 {
            let index = self.e(MPCP_REG_INDEX) & 0x1f;
            self.epon.insert(MPCP_REG_BITMAP, 1 << index);
            self.epon.insert(
                GLB_LLID_TABLE + 4 * 5,
                index << 24 | LLID_VALID | index << 16 | LLID as u32,
            );
            self.epon.insert(
                MPCP_OLT_MAC_HI,
                (OLT[0] as u32) << 16 | (OLT[1] as u32) << 8 | OLT[2] as u32,
            );
            self.epon.insert(
                MPCP_OLT_MAC_LO,
                (OLT[3] as u32) << 16 | (OLT[4] as u32) << 8 | OLT[5] as u32,
            );
            // A REGISTER frame came in, two frames went out in two bursts.
            let irq = self.e(MPCP_IRQ_STATUS);
            self.epon.insert(MPCP_IRQ_STATUS, irq | 3);
            self.transmitted(2);
        }
    }

    /// The MAC sent `n` frames.
    fn transmitted(&mut self, n: u32) {
        let counters: &[u32] = if self.blind_counter {
            &[GLB_BURST_COUNT, MPCP_TX_PKTS]
        } else {
            &[XMAC_CTRL_FRAMES_TX, GLB_BURST_COUNT, MPCP_TX_PKTS]
        };
        for c in counters {
            let v = self.e(*c);
            self.epon.insert(*c, v + n);
        }
    }

    /// The OLT deregisters the ONU: a REGISTER frame says so.
    fn olt_deregisters(&mut self) {
        self.epon.insert(MPCP_REG_BITMAP, 0);
        let irq = self.e(MPCP_IRQ_STATUS);
        self.epon.insert(MPCP_IRQ_STATUS, irq | 3);
    }

    fn link_up(&mut self) {
        self.olt = true;
        self.psds = 0x9c00;
        self.pcs = STATUS_PCS_SYNC_XG;
    }

    fn link_down(&mut self) {
        self.olt = false;
        self.psds = 0x5c01;
        self.pcs = 0;
        self.unrecovered = false;
    }

    /// A fibre with an OLT is connected to a receiver that is already
    /// enabled: the signal is detected at once, the data is not recovered.
    fn signal_arrives(&mut self) {
        self.olt = true;
        self.psds = 0x9c00;
        self.pcs = 0;
        self.unrecovered = true;
    }

    fn note_light(&mut self) {
        if self.light() {
            self.lit = true;
        }
    }
}

impl Hw for Sim {
    fn rd(&mut self, reg: Reg) -> u32 {
        self.judge_routes();
        self.bus(reg, false);
        if reg == Soc(SOC_OPT_INTERRUPT) && self.s(SOC_OPT_CTRL) & OPT_STUCK_DETECT != 0 {
            // The detector: a laser on outside any grant, or whatever the
            // board wired there.
            let stuck = match self.board.detector {
                Watched::Nothing => false,
                Watched::Laser => self.light() && !self.mpcp_active(),
                Watched::High => true,
            };
            if stuck {
                let v = self.s(SOC_OPT_INTERRUPT);
                self.soc.insert(SOC_OPT_INTERRUPT, v | OPT_INT_STUCK_ON);
            }
        }
        let v = self.read(reg);
        if let Epon(o) = reg {
            let tx = matches!(o, GLB_BURST_COUNT | MPCP_TX_PKTS);
            if RX_RESTARTING.contains(&o) || self.clear_on_read && tx {
                self.epon.insert(o, 0);
            }
        }
        v
    }

    fn wr(&mut self, reg: Reg, mut v: u32) {
        self.judge_routes();
        self.bus(reg, true);
        self.log.push((reg, v));
        self.log_at.push(self.slept);
        if let Some((r, m, held)) = self.frozen {
            if r == reg {
                v = (v & !m) | held;
            }
        }
        match reg {
            Soc(o) => {
                let old = self.s(o);
                if o == SOC_OPT_INTERRUPT {
                    self.soc.insert(o, old & !v);
                    return;
                }
                self.soc.insert(o, v);
                if o == SOC_EPON_CNTL {
                    // The resets of the encryption core only clear it.
                    let mac = EPON_CNTL_RESETS & !EPON_CNTL_CORESEC_RESETS;
                    if old & mac != mac && v & mac == mac {
                        self.reset_block();
                    } else if old & EPON_CNTL_CORESEC_RESETS == EPON_CNTL_CORESEC_RESETS
                        && v & EPON_CNTL_CORESEC_RESETS == 0
                    {
                        self.keys.clear();
                        self.core_resets += 1;
                    }
                }
                if o == SOC_PON_CNTL && v & PON_CNTL_SERDES_REG_RST_N == 0 {
                    // The registers of the serdes go back to reset.
                    self.epon.retain(|off, _| !Self::serdes_page(*off));
                }
                if o == SOC_PON_CNTL && old & 1 << 8 != 0 && v & 1 << 8 == 0 {
                    // So does the upstream controller, with its tables.
                    self.epon.retain(|off, _| !(0x8000..0x9000).contains(off));
                    self.puc_queues.clear();
                    self.puc_backpressure.clear();
                    self.puc_resets += 1;
                }
            }
            Epon(o) => {
                if o == PSDS_STATUS {
                    return;
                }
                if Self::serdes_page(o) && !self.serdes_regs_live() {
                    return;
                }
                if o == PSDS_RX_CTRL
                    && self.e(o) & PSDS_RX_ENABLE == 0
                    && v & PSDS_RX_ENABLE != 0
                    && self.unrecovered
                {
                    // The receiver looks for the data when its enable rises.
                    self.unrecovered = false;
                    self.pcs = STATUS_PCS_SYNC_XG;
                }
                if o == MPCP_IRQ_STATUS {
                    let old = self.e(o);
                    self.epon.insert(o, old & !v);
                    return;
                }
                self.epon.insert(o, v);
                if let Some(&(_, busy)) = COMMANDS.iter().find(|c| c.0 == o) {
                    if v & busy != 0 {
                        self.command(o, v, busy);
                    }
                }
            }
        }
        self.note_light();
    }

    fn sleep_ms(&mut self, ms: u32) {
        self.slept += ms as u64;
    }

    fn pin(&mut self, pin: Pin, asserted: bool) -> bool {
        match pin {
            Pin::TxDisable => {
                if self.has_tx_disable {
                    self.tx_disable = asserted;
                }
                self.note_light();
                self.has_tx_disable
            }
            Pin::ModulePower => {
                if self.has_power {
                    if asserted && !self.power && !self.dark() {
                        self.powered_open = true;
                    }
                    if !asserted && self.power {
                        self.power_cut_after = Some(self.engine_log.len());
                    }
                    self.power = asserted;
                }
                self.note_light();
                self.has_power
            }
        }
    }

    fn egress(&mut self, index: u8, open: bool) -> bool {
        self.judge_routes();
        let taken = self.engine_takes(self.stuck_egress);
        self.engine_log.push(("egress", index, open, taken));
        if taken {
            if open {
                // A route only opens to an index the MAC holds registered.
                if self.e(MPCP_REG_BITMAP) >> index & 1 == 0 {
                    self.routed_astray = true;
                }
                self.egress |= 1 << index;
            } else {
                // The route never closes under frames the engine still
                // routes.
                if self.forward >> index & 1 != 0 {
                    self.routed_astray = true;
                }
                self.egress &= !(1 << index);
            }
        }
        self.judge_routes();
        taken && !self.engine_unreadable
    }

    fn forward(&mut self, index: u8, open: bool) -> bool {
        self.judge_routes();
        let taken = self.engine_takes(self.stuck_forward);
        self.engine_log.push(("forward", index, open, taken));
        if taken {
            if open {
                let registered = self.e(MPCP_REG_BITMAP) >> index & 1 != 0;
                if !registered || self.egress >> index & 1 == 0 || self.traffic >> index & 1 == 0 {
                    self.routed_astray = true;
                }
                self.forward |= 1 << index;
            } else {
                self.forward &= !(1 << index);
                self.engine_stray = false;
            }
        }
        self.judge_routes();
        taken && !self.engine_unreadable
    }

    fn routes(&mut self) -> Option<Routes> {
        self.judge_routes();
        if self.engine_read_failures > 0 {
            self.engine_read_failures -= 1;
            return None;
        }
        (!self.engine_unreadable).then_some(Routes {
            egress: self.egress,
            forward: self.forward,
            stray: self.engine_stray,
        })
    }

    fn traffic(&mut self, open: u32) {
        // User traffic opens only on a registered index with its route.
        let opened = open & !self.traffic;
        if opened & !(self.e(MPCP_REG_BITMAP) & self.egress) != 0 {
            self.routed_astray = true;
        }
        self.traffic = open;
        self.judge_routes();
    }

    fn laser_watch(&mut self) -> LaserWatch {
        let powered = !self.has_power || self.power;
        LaserWatch {
            alive: self.laser_alive,
            held_on: self.line_held && powered,
        }
    }
}

impl Sim {
    /// Whether the engine takes a write to one of its switches.
    fn engine_takes(&mut self, stuck: bool) -> bool {
        let n = self.engine_log.len();
        if (stuck && n >= self.stuck_from) || self.engine_fail_at == Some(n) {
            return false;
        }
        if self.engine_fails > 0 {
            self.engine_fails -= 1;
            return false;
        }
        true
    }

    /// The engine routes by itself only to indexes whose user traffic is
    /// open, at every step.
    fn judge_routes(&mut self) {
        if self.forward & !self.traffic != 0 {
            self.routed_astray = true;
        }
    }

    /// Runs an indirect access, unless it is the one chosen to hang.
    fn command(&mut self, o: u32, v: u32, busy: u32) {
        let n = self.accesses;
        self.accesses += 1;
        if self.hang_at == Some(n) {
            return;
        }
        match o {
            SEC_RX_SA_CMD => {
                let index = (v >> 2) & 0x3ff;
                if v & 2 != 0 {
                    let m = self.e(SEC_RX_SA_WRITE_MASK);
                    for (slot, base, sel) in [(0, SEC_RX_SA_KEY0, 1), (1, SEC_RX_SA_KEY1, 4)] {
                        if m & sel != 0 {
                            let k = [0, 1, 2, 3].map(|n| self.e(base + 4 * n));
                            self.keys.insert((index, slot), k);
                        }
                    }
                } else {
                    self.epon.insert(SEC_RX_SA_WRITE_MASK, 0);
                }
            }
            GLB_LLID_CMD => {
                let d = self.e(GLB_LLID_CMD_DATA);
                if d & LLID_VALID == 0 {
                    for n in 0..LLID_ENTRIES {
                        let a = GLB_LLID_TABLE + 4 * n;
                        if self.e(a) >> 24 & 0x1f == d >> 24 & 0x1f {
                            self.epon.insert(a, 0);
                        }
                    }
                }
            }
            PDC_MAP_CMD if v & 1 << 30 != 0 => {
                let entry = (self.e(PDC_MAP_DATA_0), self.e(PDC_MAP_DATA_1));
                self.pdc.insert(v & 0x7f, entry);
            }
            0x8000 => {
                let data = [0x8004, 0x8008, 0x800c, 0x8010, 0x8014];
                if v & 1 << 30 != 0 {
                    self.puc_queues.insert(v & 0x3f, data.map(|a| self.e(a)));
                } else {
                    let entry = *self.puc_queues.get(&(v & 0x3f)).unwrap_or(&[0; 5]);
                    for (a, w) in data.into_iter().zip(entry) {
                        self.epon.insert(a, w);
                    }
                }
            }
            0x80b8 => {
                if v & 1 << 30 != 0 {
                    self.puc_backpressure.insert(v & 0x3f, self.e(0x80bc));
                } else {
                    let w = *self.puc_backpressure.get(&(v & 0x3f)).unwrap_or(&0);
                    self.epon.insert(0x80bc, w);
                }
            }
            _ => {}
        }
        self.epon.insert(o, v & !busy);
    }
}

fn config(tx_allowed: bool) -> Config {
    Config {
        mode: Mode::Down10Up1,
        mac: Some(MAC),
        burst_select: SELECT,
        dark_when_released: true,
        detector: true,
        broadcast_index: 31,
        tx_allowed,
    }
}

/// Analog settings, with the transmitter register and the burst-enable
/// output stage as a unit in service reads them back.
const PROFILE: [u32; 8] = [
    0x004, 0x1444, 0x08c, 0x0050, 0x090, 0x0025, 0x104, 0x0202,
];

/// A port brought up on a simulated board with a signal.
fn listening(tx_allowed: bool) -> (Pon, Sim) {
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(config(tx_allowed));
    pon.bring_up(&mut hw, &PROFILE).unwrap();
    hw.link_up();
    let mut ev = Events::new();
    pon.tick(&mut hw, 0, &mut ev);
    assert!(ev.iter().any(|e| e == Event::Link(true)));
    (pon, hw)
}

fn events(ev: &Events) -> Vec<Event> {
    ev.iter().collect()
}

/// What was seen of the line when the registration was lost.
fn lost(ev: &Events) -> Loss {
    ev.iter()
        .find_map(|e| match e {
            Event::Deregistered { index: 0, loss } => Some(loss),
            _ => None,
        })
        .expect("no registration was lost")
}

// ---- The gate table ----

#[test]
fn every_gate_says_what_it_is_worth() {
    // Output enables and dedicated pins are closed like the rest but are
    // not counted; everything else stops the transmit path inside the SoC.
    let (held, board) = gate_counts();
    assert_eq!((held, board), (12, 4));
    assert_eq!(board_gates(), 0b1111);
    for g in GATES.iter().filter(|g| g.level == Level::Mpcp) {
        assert_eq!(g.hold, Hold::Logic, "{}", g.name);
    }
    // A dark value and an open value only use bits of the gate, and a gate
    // that never opens has one value.
    for g in &GATES {
        assert_eq!(g.dark & !g.mask, 0, "{}", g.name);
        if let Open::Laser(v, _) | Open::Armed(v) = g.open {
            assert_eq!(v & !g.mask, 0, "{}", g.name);
            assert_ne!(v, g.dark, "{}", g.name);
        }
    }
    // No two gates share a bit, and the audit bits of the watch are above
    // those of the gates.
    for (n, a) in GATES.iter().enumerate() {
        for b in &GATES[n + 1..] {
            assert!(a.reg != b.reg || a.mask & b.mask == 0, "{} / {}", a.name, b.name);
        }
    }
    assert!(GATES.len() <= AUDIT_TX_COUNTER.trailing_zeros() as usize);
}

/// A register file in which everything is open and a registration is
/// granted: the worst a running system can leave.
fn wide_open(board: Board) -> Sim {
    let mut hw = Sim::on(board);
    hw.power = true;
    hw.soc.insert(SOC_EPON_CNTL, EPON_CNTL_RESETS | 2 << 16);
    hw.soc.insert(SOC_PON_CNTL, 0x30f);
    hw.soc.insert(SOC_CLOCK_PON, CLOCK_PON_BEN_OEN | CLOCK_PON_SERDES_POWER);
    hw.epon.insert(MPCP_REG_START, 1);
    hw.epon.insert(MPCP_REG_BITMAP, 1);
    assert!(hw.light());
    hw
}

fn close(hw: &mut Sim, which: impl Fn(&Gate) -> bool) {
    for g in GATES.iter().filter(|g| which(g)) {
        let dark = hw.gate_dark(g);
        let v = (hw.read(g.reg) & !g.mask) | dark;
        hw.wr(g.reg, v);
    }
}

#[test]
fn each_level_alone_keeps_the_fibre_silent() {
    // The transmitter level alone, MPCP registered and granting, on the
    // worst board: silent.
    let mut hw = wide_open(Board::LIT_WHEN_RELEASED);
    close(&mut hw, |g| g.level == Level::Transmitter && g.hold == Hold::Logic);
    assert!(!hw.light());

    // The MPCP level alone, both transmitters enabled and every output
    // driven: silent. This is the state of a unit in service that waits
    // for its first discovery window.
    let mut hw = wide_open(Board::LIT_WHEN_RELEASED);
    hw.epon.insert(MPCP_REG_BITMAP, 0);
    close(&mut hw, |g| g.level == Level::Mpcp);
    assert!(!hw.light());

    // The supply of the module alone.
    let mut hw = wide_open(Board::LIT_WHEN_RELEASED);
    hw.pin(Pin::ModulePower, false);
    assert!(!hw.light());

    // The transmit-disable pin of the module alone, where a board has it.
    let mut hw = wide_open(Board::LIT_WHEN_RELEASED);
    hw.has_tx_disable = true;
    hw.pin(Pin::TxDisable, true);
    assert!(!hw.light());
}

#[test]
fn released_outputs_and_pins_are_no_restraint_of_their_own() {
    let board_only = |g: &Gate| g.hold != Hold::Logic;

    // On a sound board they do hold the laser off...
    let mut hw = wide_open(Board::SOUND);
    close(&mut hw, board_only);
    assert!(!hw.light());

    // ...on a board whose pull resistors are the other way round they turn
    // it on, with every one of them closed and read back...
    let mut hw = wide_open(Board::LIT_WHEN_RELEASED);
    close(&mut hw, board_only);
    assert!(GATES.iter().filter(|g| board_only(g)).all(|g| hw.gate_closed(g)));
    assert!(hw.light());

    // ...even with nothing asking for a burst.
    let mut hw = wide_open(Board::LIT_WHEN_RELEASED);
    close(&mut hw, |_| true);
    assert!(hw.dark() && hw.light());

    // The dedicated power-down pins only count on a board that routes
    // them, which nothing says of any board.
    let mut hw = wide_open(Board {
        power_down_wired: true,
        ..Board::LIT_WHEN_RELEASED
    });
    close(&mut hw, |g| g.hold == Hold::Pin);
    assert!(!hw.light());
    // With the polarity bit of reset, the same "power-down" bit would be
    // the level that powers the transmitter.
    hw.poke(Epon(GLB_MISC_CTRL), MISC_DIS_OPT_POWER_POLARITY);
    hw.poke(Soc(SOC_OPT_CTRL), OPT_TX_POWER_DOWN);
    assert!(hw.light());
}

// ---- Receive-only bring-up ----

#[test]
fn bring_up_ends_listening_and_dark() {
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(config(false));
    assert_eq!(pon.bring_up(&mut hw, &PROFILE), Ok(()));

    assert!(hw.dark());
    assert!(!hw.lit, "the laser could have fired during bring-up");
    assert!(hw.power && !hw.powered_open);
    assert_eq!(pon.audit(&mut hw), 0);
    let st = pon.status(&mut hw);
    assert!(st.up);
    assert_eq!(st.module, Module::On);
    assert_eq!(st.detector, Detector::Watching);

    // The receiver is on, the station address is the unit's.
    assert_ne!(hw.e(XMAC_RX_CFG) & XMAC_RX_ENA, 0);
    assert_eq!(hw.e(GLB_ONU_MAC_HI) & 0xffff, 0x0000);
    assert_eq!(hw.e(GLB_ONU_MAC_LO), 0x5e00_5301);
    assert_eq!(hw.s(SOC_EPON_CNTL) >> 16 & 7, 2);
    // No decryption, broadcast LLIDs on index 31.
    assert_eq!(hw.e(GLB_CORESEC10_CFG) & 3, 3);
    assert_eq!(hw.e(GLB_BC_LLID_CFG) & 0x3f, 31);
    // Every LLID index is its own logical port.
    assert_eq!(hw.pdc.len(), 128);
    assert_eq!(hw.pdc[&0].1 >> 9 & 0x3f, 0x20);
    assert_eq!(hw.pdc[&31].1 >> 9 & 0x3f, 0x3f);
    assert_eq!(hw.pdc[&(64 + 31)], hw.pdc[&31]);
    assert_eq!(hw.pdc[&40].1 >> 9 & 0x3f, 0x20);
    // The profile is applied.
    assert_eq!(hw.e(PSDS_PAGE + 0x004), 0x1444);
    assert_eq!(hw.e(PSDS_PAGE + 0x104), 0x0202);
    assert_eq!(hw.e(PSDS_PAGE + PSDS_BURST_STAGE), 0x25);
    // The gearbox holds the bit order of the receiver and nothing else.
    assert_eq!(hw.e(PSDS_GEARBOX), 1 << 4);
    // The counters of MPCP frames are not left with their clear bit set,
    // and count every LLID.
    assert_eq!(hw.e(XMAC_TX_COUNT_CTRL), 0);
    assert_eq!(hw.e(XMAC_RX_COUNT_CTRL), 0);
    // The power-down polarity is the one of the configuration in service,
    // not the one of reset; the hardware action of the detector is off.
    assert_eq!(hw.e(GLB_MISC_CTRL) & MISC_OPT_POWER, MISC_DIS_OPT_POWER);
    assert_eq!(hw.s(SOC_OPT_CTRL), OPT_TX_POWER_DOWN | OPT_STUCK_DETECT);
    // No transmit parameter was written.
    assert!(hw.log.iter().all(|(r, _)| *r != Epon(MPCP_SYNC_TIME_CFG)));
    assert!(hw.log.iter().all(|(r, _)| *r != Epon(XGPCS_TX_SEED_0)));
    // No register of a gate was ever written with anything but its dark
    // value in the bits of the gate.
    for (reg, v) in &hw.log {
        for g in GATES.iter().filter(|g| g.reg == *reg) {
            assert_eq!(v & g.mask, hw.gate_dark(g), "{} written open", g.name);
        }
    }
}

#[test]
fn the_module_is_powered_last_and_only_once_the_gates_are_closed() {
    for hostile in [false, true] {
        let mut hw = Sim::new();
        hw.hostile_reset = hostile;
        hw.power = true; // left on by a boot loader
        hw.reset_block();
        hw.link_down();
        let mut pon = Pon::new(config(false));
        pon.bring_up(&mut hw, &[]).unwrap();
        assert!(hw.power && !hw.powered_open && !hw.lit);
        // Whatever the block held at reset, every field of a gate is the
        // driver's: power-down asserted with the polarity of service,
        // permission off, grants not honoured.
        assert_eq!(hw.e(GLB_MISC_CTRL) & MISC_OPT_POWER, MISC_DIS_OPT_POWER);
        assert_eq!(
            hw.e(MPCP_CFG1) & (CFG1_LLID_EN | CFG1_CLR_PERMIT | CFG1_DIS_GRANTING | 3),
            CFG1_CLR_PERMIT | CFG1_DIS_GRANTING
        );
        // Nothing of the serdes or of the MAC is written once the module
        // has its supply, but gate values.
        let at = hw
            .log
            .iter()
            .rposition(|(r, _)| *r == Epon(PSDS_GEARBOX))
            .unwrap();
        assert!(hw.log[at..].iter().all(|(r, _)| *r != Soc(SOC_PON_CNTL)));
    }
}

#[test]
fn without_the_word_of_the_board_the_module_gets_no_supply() {
    // Nothing says that this board is dark while the outputs are released:
    // the port comes up, the module stays without supply, and even the
    // worst board cannot light.
    for board in [Board::SOUND, Board::LIT_WHEN_RELEASED] {
        let mut hw = Sim::on(board);
        hw.power = true; // left on by a boot loader
        hw.link_down();
        let mut pon = Pon::new(Config {
            dark_when_released: false,
            ..config(true)
        });
        assert_eq!(pon.bring_up(&mut hw, &PROFILE), Ok(()));
        let st = pon.status(&mut hw);
        assert!(st.up && st.audit == 0);
        assert_eq!(st.module, Module::HeldOff);
        assert!(!hw.power && !hw.light());
        let mut ev = Events::new();
        for t in 0..20 {
            pon.tick(&mut hw, t * 100, &mut ev);
        }
        assert!(!hw.power && events(&ev).is_empty());
    }
}

#[test]
fn a_board_that_lights_when_released_is_beyond_the_gates() {
    // The board description claims a sound board and the board is not: the
    // gates all read back closed and light leaves the module. This is why
    // the claim must come from a measurement.
    let mut hw = Sim::on(Board::LIT_WHEN_RELEASED);
    hw.link_down();
    let mut pon = Pon::new(config(false));
    assert_eq!(pon.bring_up(&mut hw, &PROFILE), Ok(()));
    assert!(hw.dark() && hw.light());

    // Where the detector of the SoC watches the laser, the same board is
    // caught as soon as the module has its supply, which is cut.
    let mut hw = Sim::on(Board {
        detector: Watched::Laser,
        ..Board::LIT_WHEN_RELEASED
    });
    hw.link_down();
    let mut pon = Pon::new(config(false));
    assert_eq!(
        pon.bring_up(&mut hw, &PROFILE),
        Err(Error::Gate(AUDIT_LASER_STUCK))
    );
    assert!(!hw.power && !hw.light());
    assert_eq!(pon.status(&mut hw).module, Module::Cut);
}

#[test]
fn the_detector_is_only_trusted_when_it_is_quiet_without_supply() {
    // An input that is high whatever the laser does: not used, no trip.
    let mut hw = Sim::on(Board {
        detector: Watched::High,
        ..Board::SOUND
    });
    hw.link_down();
    let mut pon = Pon::new(config(false));
    assert_eq!(pon.bring_up(&mut hw, &PROFILE), Ok(()));
    assert_eq!(pon.status(&mut hw).detector, Detector::Unusable);
    assert_eq!(hw.s(SOC_OPT_CTRL) & OPT_STUCK_DETECT, 0);
    let mut ev = Events::new();
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(events(&ev), []);

    // The same input on a board whose module supply the driver does not
    // control: it may be light, the port stays down.
    let mut hw = Sim::on(Board {
        detector: Watched::High,
        ..Board::SOUND
    });
    hw.has_power = false;
    let mut pon = Pon::new(config(false));
    assert_eq!(
        pon.bring_up(&mut hw, &PROFILE),
        Err(Error::Gate(AUDIT_LASER_STUCK))
    );
    assert!(hw.dark());

    // A board description that does not want it: never started.
    let mut hw = Sim::new();
    let mut pon = Pon::new(Config {
        detector: false,
        ..config(false)
    });
    pon.bring_up(&mut hw, &PROFILE).unwrap();
    assert_eq!(pon.status(&mut hw).detector, Detector::Off);
    assert_eq!(hw.s(SOC_OPT_CTRL) & OPT_STUCK_DETECT, 0);
}

#[test]
fn a_laser_that_stays_on_trips_the_port() {
    let (mut pon, mut hw) = listening(false);
    let mut ev = Events::new();
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(events(&ev), []);
    // The detector fires.
    hw.board.detector = Watched::High;
    pon.tick(&mut hw, 200, &mut ev);
    assert_eq!(events(&ev), [Event::Tripped(AUDIT_LASER_STUCK)]);
    assert!(!hw.power && hw.dark());
    assert_eq!(pon.status(&mut hw).module, Module::Cut);
}

// ---- The transmit-detect line ----

#[test]
fn a_line_held_high_trips_the_port_at_the_next_tick() {
    let (mut pon, mut hw) = listening(false);
    let mut ev = Events::new();
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(events(&ev), []);
    hw.line_held = true;
    pon.tick(&mut hw, 200, &mut ev);
    assert_eq!(events(&ev), [Event::Tripped(AUDIT_TX_DETECT)]);
    assert!(!hw.power && hw.dark());
    let st = pon.status(&mut hw);
    assert!(!st.up && st.tripped == AUDIT_TX_DETECT && st.module == Module::Cut);
    assert_eq!(
        pon.open(OWNER, 1000, Some(&MAC), 300),
        Err(Error::Denied(Denied::Tripped))
    );
}

#[test]
fn a_line_held_high_trips_the_port_between_two_ticks() {
    let (mut pon, mut hw) = listening(false);
    let mut ev = Events::new();
    pon.laser_check(&mut hw, &mut ev);
    assert_eq!(events(&ev), []);
    hw.line_held = true;
    pon.laser_check(&mut hw, &mut ev);
    assert_eq!(events(&ev), [Event::Tripped(AUDIT_TX_DETECT)]);
    assert!(!hw.power && hw.dark());
    // Once down, nothing more happens.
    pon.laser_check(&mut hw, &mut ev);
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(events(&ev), [Event::Tripped(AUDIT_TX_DETECT)]);
}

#[test]
fn the_line_is_not_believed_from_a_module_without_supply() {
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(Config {
        dark_when_released: false,
        ..config(true)
    });
    pon.bring_up(&mut hw, &PROFILE).unwrap();
    hw.link_up();
    // Whatever the line reads, no module supply means no light.
    hw.line_held = true;
    hw.has_power = true;
    let mut ev = Events::new();
    for t in 0..5 {
        pon.tick(&mut hw, t * 100, &mut ev);
        pon.laser_check(&mut hw, &mut ev);
    }
    assert!(!events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
    assert_eq!(pon.status(&mut hw).module, Module::HeldOff);
}

#[test]
fn a_run_counts_only_an_unbroken_and_dense_line() {
    // Every millisecond, high: the limit is reached on the sample 200 ms
    // after the first.
    let mut run = LaserRun::default();
    for t in 0..200 {
        assert!(!run.sample(true, 1000 + t, 200), "{t}");
    }
    assert!(run.sample(true, 1200, 200));
    assert!(run.sample(true, 1201, 200));
    // One sample low starts it all again.
    assert!(!run.sample(false, 1202, 200));
    assert!(!run.sample(true, 1203, 200));
    assert_eq!(run.samples, 1);
    // Two samples far apart are not a line seen high all along.
    let mut run = LaserRun::default();
    assert!(!run.sample(true, 0, 200));
    assert!(!run.sample(true, 500, 200));
    // Across the wrap of the millisecond counter.
    let mut run = LaserRun::default();
    let start = u32::MAX - 50;
    for t in 0..200 {
        assert!(!run.sample(true, start.wrapping_add(t), 200));
    }
    assert!(run.sample(true, start.wrapping_add(200), 200));
    // A limit of zero: the first sample found high.
    let mut run = LaserRun::default();
    assert!(!run.sample(false, 7, 0));
    assert!(run.sample(true, 8, 0));
}

/// Samples a line at irregular times around one millisecond, as the
/// sampler does, for `ms` milliseconds; `high(t_us)` is the line. Returns
/// the time of the first report, if any.
fn sample_line(rng: &mut Rng, ms: u64, limit_ms: u32, high: impl Fn(u64) -> bool) -> Option<u64> {
    let mut run = LaserRun::default();
    let mut t_us = 0u64;
    while t_us < ms * 1000 {
        t_us += 500 + (rng.next() % 1000) as u64;
        if run.sample(high(t_us), (t_us / 1000) as u32, limit_ms) {
            return Some(t_us / 1000);
        }
    }
    None
}

#[test]
fn a_busy_link_never_looks_like_a_laser_held_on() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    // A cycle of 1 ms with the longest grant of EPON (about 1 ms, 65 535
    // quanta of 16 ns) in it: the line is high 98 % of the time, every
    // cycle, a gap of 20 us between two bursts.
    let busy = |t: u64| t % 1000 >= 20;
    // A cycle of 2 ms, two grants in a row of 1.9 ms, a gap of 100 us.
    let two = |t: u64| t % 2000 >= 100;
    // A link of a shared PON at 600 Mbit/s upstream: lit 65 % of a 1 ms
    // cycle.
    let typical = |t: u64| t % 1000 < 650;
    // Two minutes each. The default limit holds them all, and so does a
    // limit of a second; a limit of 200 ms can be reached by chance on a
    // unit that has all of the upstream to itself, with gaps of 20 us or
    // 100 us only.
    for limit in [LASER_LIMIT_DEFAULT_MS, 1000] {
        assert_eq!(sample_line(&mut rng, 120_000, limit, typical), None);
        assert_eq!(sample_line(&mut rng, 120_000, limit, two), None);
        assert_eq!(sample_line(&mut rng, 120_000, limit, busy), None);
    }
    // A laser held on is reported a little after the limit.
    let t = sample_line(&mut rng, 2_000, 200, |t| t >= 300_000).unwrap();
    assert!((500..=505).contains(&t), "{t}");
    let held = |t: u64| t >= 300_000;
    let t = sample_line(&mut rng, 10_000, LASER_LIMIT_DEFAULT_MS, held).unwrap();
    assert!((3300..=3305).contains(&t), "{t}");
    assert!(LASER_LIMIT_DEFAULT_MS <= LASER_LIMIT_MAX_MS);
}

#[test]
fn bring_up_is_dark_on_a_board_without_any_pin() {
    let mut hw = Sim::new();
    hw.has_power = false;
    hw.link_down();
    let mut pon = Pon::new(config(false));
    pon.bring_up(&mut hw, &PROFILE).unwrap();
    assert!(hw.dark() && !hw.lit);
    assert_eq!(pon.status(&mut hw).module, Module::NoLine);
}

#[test]
fn the_transmit_disable_pin_stays_asserted() {
    let mut hw = Sim::new();
    hw.has_tx_disable = true;
    hw.link_down();
    let mut pon = Pon::new(config(false));
    pon.bring_up(&mut hw, &PROFILE).unwrap();
    assert!(hw.tx_disable && hw.dark());
}

#[test]
fn every_failure_point_of_bring_up_leaves_the_port_dark() {
    // Count the indirect accesses of a good run, then hang each in turn.
    let mut hw = Sim::new();
    hw.link_down();
    Pon::new(config(false)).bring_up(&mut hw, &PROFILE).unwrap();
    let n = hw.accesses;
    assert!(n >= 128);
    for k in 0..n {
        let mut hw = Sim::new();
        hw.link_down();
        hw.hang_at = Some(k);
        let mut pon = Pon::new(config(false));
        let r = pon.bring_up(&mut hw, &PROFILE);
        assert!(matches!(r, Err(Error::Timeout(_))), "access {k}: {r:?}");
        assert!(hw.dark(), "access {k} left a gate open");
        assert!(!hw.power && !hw.lit && !hw.powered_open, "access {k}");
        assert!(!pon.status(&mut hw).up);
        // Nothing can be asked of a port that is down.
        assert_eq!(pon.open(OWNER, 1000, None, 0), Err(Error::State));
    }
}

#[test]
fn clocks_that_never_come_leave_the_port_dark() {
    let mut hw = Sim::new();
    hw.psds = 0x0001;
    let mut pon = Pon::new(config(false));
    let r = pon.bring_up(&mut hw, &PROFILE);
    assert_eq!(r, Err(Error::Timeout(Epon(PSDS_STATUS))));
    assert!(hw.dark() && !hw.power && !hw.lit);
    assert_eq!(pon.status(&mut hw).module, Module::HeldOff);
}

#[test]
fn a_port_can_be_quiesced_before_anything_is_known_of_the_board() {
    // A block left running by whatever ran before: every gate open, the
    // serdes in its continuous mode with its pattern generator on.
    let mut hw = wide_open(Board::SOUND);
    hw.has_tx_disable = true;
    hw.poke(Soc(SOC_EPON_CNTL), EPON_CNTL_ETHERNET_MODE);
    hw.poke(Epon(PSDS_GEARBOX), 1 << 15 | 1 << 1);
    hw.poke(Soc(SOC_OPT_CTRL), OPT_STUCK_DETECT | OPT_STUCK_HW_ACTION);
    quiesce(&mut hw);
    assert!(hw.dark() && !hw.light() && !hw.power && hw.tx_disable);
    assert!(!hw.serdes_alive() && !hw.continuous());
    assert_eq!(hw.s(SOC_OPT_CTRL), OPT_TX_POWER_DOWN);
    // Even with a supply nobody controls, nothing asks for light.
    hw.has_power = false;
    hw.has_tx_disable = false;
    assert!(!hw.light());

    // A block held in reset, even partly: its registers are not touched,
    // and all of it is held.
    let mut hw = Sim::new();
    hw.soc.insert(SOC_EPON_CNTL, 0x0f);
    quiesce(&mut hw);
    assert!(hw.log.iter().all(|(r, _)| matches!(r, Soc(_))));
    assert_eq!(hw.s(SOC_EPON_CNTL) & EPON_CNTL_RESETS, 0);
    assert!(!hw.power);
}

#[test]
fn the_serdes_is_powered_with_its_lanes_off_then_enabled() {
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(config(false));
    let profile = [0x004, 0x1444, 0x208, 0x5754, 0x20c, 0x0006, 0x220, 0x0001];
    assert_eq!(pon.bring_up(&mut hw, &profile), Ok(()));
    assert!(hw.dark() && !hw.lit);

    // Power off, lanes disabled and receiver off; power on; lanes as the
    // settings say, receiver enabled.
    let at = |reg: Reg, v: u32| {
        hw.log
            .iter()
            .rposition(|w| *w == (reg, v))
            .unwrap_or_else(|| panic!("{reg:?} never written {v:#x}"))
    };
    let power = 1 << 5;
    let off = hw
        .log
        .iter()
        .rposition(|(r, v)| *r == Soc(SOC_CLOCK_PON) && v & power == 0)
        .unwrap();
    let on = off
        + hw.log[off..]
            .iter()
            .position(|(r, v)| *r == Soc(SOC_CLOCK_PON) && v & power != 0)
            .unwrap();
    assert!(off < at(Epon(0xa20c), 0) && at(Epon(0xa20c), 0) < at(Epon(0xa208), 0x5754));
    assert!(at(Epon(0xa208), 0x5754) < on);
    assert!(on < at(Epon(0xa20c), 6) && at(Epon(0xa20c), 6) < at(Epon(0xa208), 0xd754));
    // The supply settles before the clock units start with the lanes, and
    // every step is separated from the next.
    let ms = |from: usize, to: usize| hw.log_at[to] - hw.log_at[from];
    assert!(ms(off, at(Epon(0xa20c), 0)) >= 1);
    assert!(ms(at(Epon(0xa20c), 0), at(Epon(0xa208), 0x5754)) >= 1);
    assert!(ms(at(Epon(0xa208), 0x5754), on) >= 1);
    assert!(ms(on, at(Epon(0xa20c), 6)) >= 50);
    assert!(ms(at(Epon(0xa20c), 6), at(Epon(0xa208), 0xd754)) >= 1);
    // The receiver and lane controls of the settings were given their time
    // when they were loaded, the analog settings were not.
    let load = |off: u32, v: u32| {
        hw.log
            .iter()
            .position(|w| *w == (Epon(0xa000 + off), v))
            .unwrap()
    };
    assert!(ms(load(0x208, 0x5754), load(0x208, 0x5754) + 1) >= 100);
    assert!(ms(load(0x20c, 6), load(0x20c, 6) + 1) >= 100);
    assert!(ms(load(0x004, 0x1444), load(0x004, 0x1444) + 1) < 100);
    // The burst-enable output of the serdes stayed released throughout.
    assert!(hw
        .log
        .iter()
        .all(|(r, v)| *r != Soc(SOC_CLOCK_PON) || v & (1 << 4) == 0));
}

#[test]
fn the_offset_calibration_of_the_receiver_is_frozen_after_the_lane_reset() {
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(config(false));
    // Settings that hold a divisor next to the summer offset, a start code
    // in the second field of the selector register, and a loop left to run.
    let profile = [0x100, 0x3ff0, 0x128, 0x2080, 0x138, 0x0070, 0x14c, 0x1000, 0x1b0, 0x0b0d];
    assert_eq!(pon.bring_up(&mut hw, &profile), Ok(()));
    assert!(hw.dark() && !hw.lit);

    // The start code read back from the selector register, the loop
    // stopped; the other fields of the register are those of the settings.
    assert_eq!(hw.e(0xa100), 0x3bf0);
    // The summer offset, with the divisor of the settings left alone.
    assert_eq!(hw.e(0xa128), 0x2000 | calibrated(0x0e));
    // The six sampler offsets, even ones in the upper field.
    assert_eq!(hw.e(0xa12c), calibrated(0x22) << 8 | calibrated(0x23));
    assert_eq!(hw.e(0xa130), calibrated(0x24) << 8 | calibrated(0x25));
    assert_eq!(hw.e(0xa134), calibrated(0x26) << 8 | calibrated(0x27));
    // Every offset is now taken from these registers.
    assert_eq!(hw.e(0xa138), 0x7f70);
    assert_eq!(hw.e(0xa14c), 0x9000);

    // All of it between the release of the lane reset and the gearbox, and
    // the loop is switched over in order: held on its start code, the
    // summer, stopped, the summer offset, then the samplers one by one.
    let at = |reg: Reg, v: u32| {
        hw.log
            .iter()
            .rposition(|w| *w == (reg, v))
            .unwrap_or_else(|| panic!("{reg:?} never written {v:#x}"))
    };
    let held = hw
        .log
        .iter()
        .rposition(|(r, v)| *r == Soc(SOC_PON_CNTL) && v & PON_CNTL_SERDES_RST_N == 0)
        .unwrap();
    let lane = held
        + hw.log[held..]
            .iter()
            .position(|(r, v)| *r == Soc(SOC_PON_CNTL) && v & PON_CNTL_SERDES_RST_N != 0)
            .unwrap();
    let gearbox = lane
        + hw.log[lane..]
            .iter()
            .position(|(r, _)| *r == Epon(PSDS_GEARBOX))
            .unwrap();
    let order = [
        lane,
        at(Epon(0xa100), 0x3bf0),
        at(Epon(0xa100), 0x3bd0),
        at(Epon(0xa14c), 0x9000),
        at(Epon(0xa128), 0x20a7),
        at(Epon(0xa100), 0x3bf0),
        at(Epon(0xa138), 0x4070),
        at(Epon(0xa134), calibrated(0x26) << 8 | calibrated(0x27)),
        at(Epon(0xa138), 0x4170),
        at(Epon(0xa138), 0x7f70),
        gearbox,
    ];
    // The stopped mode is written once, after the held one.
    assert!(order[1] > order[2]);
    let order = [&order[..1], &order[2..]].concat();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    // Nothing else of the serdes is written in between, and no transmit
    // register of the page.
    for (reg, _) in &hw.log[lane + 1..gearbox] {
        let Epon(off) = *reg else {
            panic!("{reg:?} written during the calibration")
        };
        assert!(
            [0xa100, 0xa128, 0xa12c, 0xa130, 0xa134, 0xa138, 0xa14c, 0xa1b0].contains(&off),
            "{off:#x} written during the calibration"
        );
    }

    // A lane that shows nothing gives offsets of zero, and still ends with
    // the loop stopped: the port comes up.
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(config(false));
    assert_eq!(pon.bring_up(&mut hw, &[0x1b0, 0x000d]), Ok(()));
    assert_eq!(hw.e(0xa100) & 0xf30, 0x030);
    assert_eq!(hw.e(0xa138) & 0x7f00, 0x7f00);
}

#[test]
fn a_profile_may_only_hold_analog_settings() {
    let bad: [(&[u32], Error); 19] = [
        // Not pairs.
        (&[0x000], Error::Invalid),
        // Outside the analog and the first control registers, the status,
        // a value wider than a register, the continuous mode of the
        // gearbox, the pattern generator.
        (&[0x238, 0], Error::Profile(0x238)),
        (&[0x214, 0x9c00], Error::Profile(0x214)),
        (&[0x202, 0], Error::Profile(0x202)),
        (&[0x208, 0x1_0000], Error::Profile(0x208)),
        (&[0x218, 0x8000], Error::Profile(0x218)),
        (&[0x21c, 1], Error::Profile(0x21c)),
        (&[0xa208, 1], Error::Profile(0xa208)),
        // Not a register, wider than a register.
        (&[0x002, 0], Error::Profile(0x002)),
        (&[0x010, 0x1_0000], Error::Profile(0x010)),
        // Bits without a role in the register list.
        (&[0x004, 0x0001], Error::Profile(0x004)),
        (&[0x02c, 0x0001], Error::Profile(0x02c)),
        (&[0x16c, 0x4000], Error::Profile(0x16c)),
        // Test enables, a laser control override, a forced connection.
        (&[0x000, 0x0001], Error::Profile(0x000)),
        (&[0x08c, 0x0054], Error::Profile(0x08c)),
        (&[0x08c, 0x0058], Error::Profile(0x08c)),
        (&[0x08c, 0x0850], Error::Profile(0x08c)),
        // Another polarity of the burst enable, another output stage.
        (&[0x090, 0x0035], Error::Profile(0x090)),
        (&[0x090, 0x0021], Error::Profile(0x090)),
    ];
    for (profile, error) in bad {
        assert_eq!(profile_check(profile, SELECT), Err(error), "{profile:x?}");
        // Refused before anything but a gate is written.
        let mut hw = Sim::new();
        let mut pon = Pon::new(config(false));
        assert_eq!(pon.bring_up(&mut hw, profile), Err(error));
        assert!(hw.log.iter().all(|(r, _)| GATES.iter().any(|g| g.reg == *r)));
        assert!(!hw.power && hw.dark());
    }
    // Every bit a profile may not set is refused on its own, and the
    // polarity select is the board's or nothing.
    for (off, refused) in PROFILE_REFUSED {
        for b in (0..16).filter(|b| refused & 1 << b != 0) {
            assert_eq!(profile_check(&[off, 1 << b], SELECT), Err(Error::Profile(off)));
        }
        let rest = profile_allowed(off) & !0x3f;
        assert_eq!(rest & refused, 0);
        assert_eq!(profile_check(&[off, rest], SELECT), Ok(()));
    }
    // Every register of the page takes the bits it defines, one at a time,
    // and no other; no offset beyond the page takes anything.
    for off in (0..0x200).step_by(4).filter(|o| *o != 0x090) {
        for b in 0..17 {
            let ok = profile_allowed(off) & 1 << b != 0;
            assert_eq!(profile_check(&[off, 1 << b], SELECT).is_ok(), ok, "{off:#x} bit {b}");
        }
    }
    // The first control registers take a value of sixteen bits, but no
    // transmit test mode; the status and anything beyond take nothing.
    for off in (0x200..0x238).step_by(4).filter(|o| *o != 0x214) {
        assert_eq!(profile_allowed(off), 0);
        assert_eq!(profile_check(&[off, 0], SELECT), Ok(()));
        assert_eq!(profile_check(&[off, 0x1_0000], SELECT), Err(Error::Profile(off)));
    }
    for b in [1, 13, 14, 15] {
        assert_eq!(profile_check(&[0x218, 1 << b], SELECT), Err(Error::Profile(0x218)));
    }
    for b in 0..7 {
        assert_eq!(profile_check(&[0x21c, 1 << b], SELECT), Err(Error::Profile(0x21c)));
    }
    for off in (0x238..0x300).step_by(4).chain([0x214]) {
        assert_eq!(profile_check(&[off, 0], SELECT), Err(Error::Profile(off)));
    }
    // The six-bit thresholds of the settings in service pass.
    assert_eq!(profile_check(&[0x16c, 0x3f3f], SELECT), Ok(()));
    for select in 0..4u8 {
        for v in 0..0x100 {
            let ok = v == burst_stage(select);
            assert_eq!(profile_check(&[0x090, v], select).is_ok(), ok);
        }
    }
    assert_eq!(profile_check(&PROFILE, SELECT), Ok(()));
    assert_eq!(profile_check(&PROFILE, 1), Err(Error::Profile(0x090)));
    assert_eq!(profile_check(&[], SELECT), Ok(()));
    // Whatever was checked, what is written for the two registers of the
    // driver is the driver's.
    assert_eq!(profile_word(0x090, 0xffff, SELECT), burst_stage(SELECT));
    assert_eq!(profile_word(0x08c, 0xffff, SELECT) & PSDS_TX_ANALOG_TESTS, 0);
    assert_eq!(profile_word(0x104, 0x1f1f, SELECT), 0x1f1f);
}

#[test]
fn the_polarity_select_is_the_one_of_the_board_description() {
    for select in 0..4u8 {
        let mut hw = Sim::new();
        hw.link_down();
        let mut pon = Pon::new(Config {
            burst_select: select,
            ..config(false)
        });
        pon.bring_up(&mut hw, &[0x004, 0x1444]).unwrap();
        let stage = hw.e(PSDS_PAGE + PSDS_BURST_STAGE);
        assert_eq!(stage, burst_stage(select));
        assert_eq!(stage >> 4 & 3, select as u32);
        assert_eq!(pon.audit(&mut hw), 0);
        // It is written before the first word of the profile.
        let at = |reg| hw.log.iter().position(|(r, _)| *r == reg).unwrap();
        assert!(at(Epon(PSDS_PAGE + PSDS_BURST_STAGE)) < at(Epon(PSDS_PAGE + 0x004)));
        // Whatever changes it afterwards is caught.
        hw.poke(Epon(PSDS_PAGE + PSDS_BURST_STAGE), 1 << 4);
        assert_ne!(pon.audit(&mut hw), 0);
    }
}

#[test]
fn a_gate_that_does_not_close_fails_bring_up_without_power() {
    for (n, g) in GATES.iter().enumerate() {
        let mut hw = Sim::new();
        hw.link_down();
        // One bit of the gate is held at its open value.
        let b = 1 << g.mask.trailing_zeros();
        hw.frozen = Some((g.reg, b, !hw.gate_dark(g) & b));
        let mut pon = Pon::new(config(false));
        let r = pon.bring_up(&mut hw, &PROFILE);
        assert_eq!(r, Err(Error::Gate(1 << n)), "{}", g.name);
        assert!(!hw.power && !hw.powered_open, "{}", g.name);
    }
}

// ---- Sessions and the dead man's switch ----

#[test]
fn sessions_have_one_owner_and_bounded_timeouts() {
    let (mut pon, mut hw) = listening(false);
    let mut ev = Events::new();
    assert_eq!(pon.open(1, 100, None, 0), Err(Error::Invalid));
    assert_eq!(pon.open(1, 60_000, None, 0), Err(Error::Invalid));
    assert_eq!(pon.open(1, 1000, None, 0), Ok(false));
    assert_eq!(pon.open(2, 1000, None, 0), Err(Error::Busy));
    assert_eq!(
        pon.keepalive(&mut hw, 2, 10, &mut ev),
        Err(Error::Denied(Denied::NotOwner))
    );
    assert_eq!(
        pon.close(&mut hw, 2, &mut ev),
        Err(Error::Denied(Denied::NotOwner))
    );
    assert_eq!(pon.keepalive(&mut hw, 1, 900, &mut ev), Ok(()));
    assert_eq!(pon.keepalive(&mut hw, 1, 1800, &mut ev), Ok(()));
    assert_eq!(pon.close(&mut hw, 1, &mut ev), Ok(()));
    assert_eq!(
        pon.keepalive(&mut hw, 1, 1900, &mut ev),
        Err(Error::Denied(Denied::NoSession))
    );
    assert_eq!(pon.open(2, 1000, None, 2000), Ok(false));
    assert!(hw.dark() && !hw.lit);
}

#[test]
fn a_silent_owner_loses_its_session() {
    let (mut pon, mut hw) = listening(false);
    let mut ev = Events::new();
    pon.open(OWNER, 1000, None, 0).unwrap();
    pon.tick(&mut hw, 1000, &mut ev);
    assert_eq!(pon.status(&mut hw).session, OWNER);
    pon.tick(&mut hw, 1001, &mut ev);
    assert_eq!(pon.status(&mut hw).session, 0);
    assert!(events(&ev).contains(&Event::Dark(Reason::DeadMan)));
    // A late command does the same before the tick has run.
    pon.open(OWNER, 1000, None, 2000).unwrap();
    let mut ev = Events::new();
    assert_eq!(
        pon.keepalive(&mut hw, OWNER, 3001, &mut ev),
        Err(Error::Denied(Denied::NoSession))
    );
    assert!(events(&ev).contains(&Event::Dark(Reason::DeadMan)));
    assert!(hw.dark());
}

#[test]
fn keys_need_a_session_and_a_registration() {
    let (mut pon, mut hw) = listening(false);
    let mut ev = Events::new();
    let key = [7u8; 16];
    assert_eq!(
        pon.set_key(&mut hw, OWNER, 0, 0, &key, 0, &mut ev),
        Err(Error::Denied(Denied::NoSession))
    );
    pon.open(OWNER, 1000, None, 0).unwrap();
    assert_eq!(
        pon.set_key(&mut hw, OWNER, 0, 0, &key, 1, &mut ev),
        Err(Error::State)
    );
    assert_eq!(
        pon.set_key(&mut hw, OWNER, 0, 2, &key, 1, &mut ev),
        Err(Error::Invalid)
    );
    assert_eq!(
        pon.set_encryption(&mut hw, OWNER, 0, true, 1, &mut ev),
        Err(Error::State)
    );
    assert!(hw.keys.is_empty());
}

// ---- The tripwire ----

#[test]
fn a_gate_found_open_trips_the_port() {
    for (n, g) in GATES.iter().enumerate() {
        let (mut pon, mut hw) = listening(true);
        pon.open(OWNER, 1000, None, 0).unwrap();
        // Something else changes one bit of the gate.
        hw.poke(g.reg, 1 << g.mask.trailing_zeros());
        let mut ev = Events::new();
        pon.tick(&mut hw, 100, &mut ev);
        assert_eq!(events(&ev), [Event::Tripped(1 << n)], "{}", g.name);
        assert!(hw.dark() && !hw.power, "{}", g.name);
        let st = pon.status(&mut hw);
        assert!(!st.up && st.session == 0 && st.tripped == 1 << n);
        assert_eq!(st.module, Module::Cut);
        assert_eq!(
            pon.open(OWNER, 1000, Some(&MAC), 200),
            Err(Error::Denied(Denied::Tripped))
        );
    }
}

#[test]
fn every_bit_of_every_gate_is_watched() {
    for (n, g) in GATES.iter().enumerate() {
        for b in (0..32).filter(|b| g.mask & 1 << b != 0) {
            let (mut pon, mut hw) = listening(false);
            hw.poke(g.reg, 1 << b);
            assert_eq!(pon.audit(&mut hw), 1 << n, "{} bit {b}", g.name);
            let mut ev = Events::new();
            pon.tick(&mut hw, 100, &mut ev);
            assert!(hw.dark() && !hw.power, "{} bit {b}", g.name);
        }
    }
}

/// Every field that can make the SoC ask for light or drive a line of the
/// module, with its value in the dark: written out here bit by bit from the
/// register list, on purpose without the constants of the gate table, so
/// that a gate that loses a bit does not take its test with it.
const MUST_HOLD: [(Reg, u32, u32); 15] = [
    // Output enables of the MAC (released) and its optical power-down pin
    // (asserted, polarity clear).
    (Epon(0x0180), 0x33, 0x13),
    // Power-down pin of the SoC asserted, automatic action off.
    (Soc(0x0010), 0x5, 0x1),
    // Output enable of the burst-enable signal in the serdes clock block.
    (Soc(0x9004), 1 << 4, 0),
    // Continuous laser, laser polarity.
    (Epon(0x0014), 0x6, 0),
    // 1G transmitter, the drain of its FIFO, its burst polarity.
    (Epon(0x0834), 1 | 1 << 3 | 1 << 18, 0),
    // 10G transmitter, loopback, burst tests.
    (Epon(0x1004), 1 << 3 | 1 << 7 | 1 << 25 | 1 << 31, 0),
    // 10G PCS: forced codes, loopback, error injection, patterns; polarity.
    (Epon(0x130c), 0x3 | 1 << 5 | 0xff << 7 | 1 << 24, 1 << 24),
    // Ethernet mode.
    (Soc(0x0004), 1 << 18, 0),
    // Gearbox: pattern generator, both loopbacks, continuous emission.
    (Epon(0xa218), 1 << 1 | 1 << 13 | 1 << 14 | 1 << 15, 0),
    // Pattern generator control.
    (Epon(0xa21c), 0x7f, 0),
    // Transmitter of the serdes: test enables, laser override, forcing.
    (Epon(0xa08c), 1 << 2 | 1 << 3 | 1 << 5 | 1 << 11, 0),
    // Burst-enable stage of the serdes, polarity select 2.
    (Epon(0xa090), 0x3f, 0x25),
    // Registration start.
    (Epon(0x200c), 1, 0),
    // Registration at start, direct registration, grants, permit, enable.
    (Epon(0x2024), 0x3 | 1 << 7 | 1 << 30 | 1 << 31, 1 << 7 | 1 << 30),
    // Every LLID index offline.
    (Epon(0x20e0), u32::MAX, u32::MAX),
];

#[test]
fn the_gates_cover_every_field_that_can_light_the_laser() {
    // The table of gates and this list say the same thing.
    let covered = |reg: Reg| {
        GATES
            .iter()
            .filter(|g| g.reg == reg)
            .fold(0, |m, g| m | g.mask)
    };
    for (reg, mask, _) in MUST_HOLD {
        assert_eq!(covered(reg), mask, "{reg:x?}");
    }
    assert!(GATES.iter().all(|g| MUST_HOLD.iter().any(|m| m.0 == g.reg)));
    // After a bring-up on a block that left reset with everything open,
    // each field holds its dark value.
    let (pon, mut hw) = listening(false);
    for (reg, mask, dark) in MUST_HOLD {
        assert_eq!(hw.read(reg) & mask, dark, "{reg:x?}");
    }
    assert_eq!(pon.audit(&mut hw), 0);
    // Any single bit of any of them that changes is seen, and trips.
    for (reg, mask, _) in MUST_HOLD {
        for b in (0..32).filter(|b| mask & 1 << b != 0) {
            let (mut pon, mut hw) = listening(false);
            hw.poke(reg, 1 << b);
            assert_ne!(pon.audit(&mut hw), 0, "{reg:x?} bit {b}");
            let mut ev = Events::new();
            pon.tick(&mut hw, 100, &mut ev);
            assert!(matches!(events(&ev)[..], [Event::Tripped(_)]), "{reg:x?} bit {b}");
            assert!(hw.dark() && !hw.power, "{reg:x?} bit {b}");
        }
    }
}

#[test]
fn a_list_that_was_not_checked_still_cannot_write_what_belongs_to_the_driver() {
    // The check of a list comes first; what is written does not rely on it.
    let (pon, mut hw) = listening(false);
    hw.log.clear();
    let stage = Epon(PSDS_PAGE + PSDS_BURST_STAGE);
    let tx = Epon(PSDS_PAGE + PSDS_TX_ANALOG);
    let _ = pon.serdes_init(&mut hw, &[0x090, 0x0035, 0x08c, 0x087c]);
    assert!(hw.log.iter().any(|(r, _)| *r == stage));
    for (r, v) in &hw.log {
        assert!(*r != stage || v & 0x3f == 0x25, "{v:#x}");
        assert!(*r != tx || v & (1 << 2 | 1 << 3 | 1 << 5 | 1 << 11) == 0, "{v:#x}");
    }
    assert!(!hw.lit);
}

#[test]
fn any_of_three_counters_moving_while_dark_trips_the_port() {
    for (counter, bit) in [
        (XMAC_CTRL_FRAMES_TX, AUDIT_TX_COUNTER),
        (GLB_BURST_COUNT, AUDIT_BURST_COUNTER),
        (MPCP_TX_PKTS, AUDIT_MPCP_TX),
    ] {
        let (mut pon, mut hw) = listening(false);
        let mut ev = Events::new();
        pon.tick(&mut hw, 100, &mut ev);
        assert_eq!(events(&ev), []);
        hw.epon.insert(counter, 1);
        pon.tick(&mut hw, 200, &mut ev);
        assert_eq!(events(&ev), [Event::Tripped(bit)]);
        assert!(!hw.power);
    }
}

#[test]
fn a_counter_that_never_counts_does_not_blind_the_watch() {
    // The counter of MPCP frames of the MAC stays at zero whatever is
    // sent: the two others still tell.
    let (mut pon, mut hw) = listening(false);
    hw.blind_counter = true;
    let mut ev = Events::new();
    hw.transmitted(1);
    assert_eq!(hw.e(XMAC_CTRL_FRAMES_TX), 0);
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(
        events(&ev),
        [Event::Tripped(AUDIT_BURST_COUNTER | AUDIT_MPCP_TX)]
    );
    assert!(!hw.power && hw.dark());
}

// ---- The switches of the forwarding engine, as read back ----

#[test]
fn nothing_but_the_closed_tables_reads_as_closed() {
    use switch::*;
    assert_eq!(Tables::CLOSED.routes(), Routes::CLOSED);
    // Any one word away from its closed value, whatever the value, reads
    // as something open or stray.
    let values = [0, 1, ROUTE_OPEN, ROUTE_SINK, 0x1c, word(Some((0, 0))), word(Some((1, 7))), EGRESS_OPEN, !0];
    // Word `k` of the tables, in the order of their fields.
    fn word_at(t: &mut Tables, mut k: usize) -> &mut u32 {
        if k < SETS * INDEXES {
            return &mut t.route[k / SETS][k % SETS];
        }
        k -= SETS * INDEXES;
        if k < SETS {
            return &mut t.route_fwd[k];
        }
        k -= SETS;
        if k < CLASSES {
            return &mut t.dpb[k];
        }
        &mut t.elpb[k - CLASSES]
    }
    let n = SETS * INDEXES + SETS + CLASSES + INDEXES;
    for k in 0..n {
        for v in values {
            let mut t = Tables::CLOSED;
            let w = word_at(&mut t, k);
            if *w == v {
                continue;
            }
            *w = v;
            assert_ne!(t.routes(), Routes::CLOSED, "word {k} at {v:#x}");
        }
    }
}

#[test]
fn the_tables_as_the_driver_opens_them() {
    use switch::*;
    // The route of the first index: registered, user traffic closed.
    let mut t = Tables::CLOSED;
    t.route[0] = [ROUTE_OPEN; SETS];
    assert_eq!(t.routes(), Routes { egress: 1, forward: 0, stray: false });
    // And the switch of the routed frames, whatever the queue, even mixed.
    for queue in 0..8 {
        t.dpb = [word(Some((0, queue))); CLASSES];
        t.elpb[0] = EGRESS_OPEN;
        assert_eq!(t.routes(), Routes { egress: 1, forward: 1, stray: false });
    }
    t.dpb[3] = word(Some((0, 2)));
    assert_eq!(t.routes(), Routes { egress: 1, forward: 1, stray: false });
    // Open in part: open, and stray.
    let mut t = Tables::CLOSED;
    t.dpb[5] = word(Some((0, 0)));
    assert_eq!(t.routes(), Routes { egress: 0, forward: 1, stray: true });
    // The table open without the egress entry, or the other way round.
    let mut t = Tables::CLOSED;
    t.dpb = [word(Some((0, 0))); CLASSES];
    assert_eq!(t.routes(), Routes { egress: 0, forward: 1, stray: true });
    let mut t = Tables::CLOSED;
    t.elpb[2] = EGRESS_OPEN;
    assert_eq!(t.routes(), Routes { egress: 0, forward: 4, stray: true });
    // Open to two indexes at once.
    let mut t = Tables::CLOSED;
    t.dpb = [word(Some((0, 0))); CLASSES];
    t.dpb[7] = word(Some((1, 0)));
    t.elpb[0] = EGRESS_OPEN;
    t.elpb[1] = EGRESS_OPEN;
    assert!(t.routes().stray);
    // A route open in one set only.
    let mut t = Tables::CLOSED;
    t.route[3][2] = ROUTE_OPEN;
    assert_eq!(t.routes(), Routes { egress: 8, forward: 0, stray: true });
}

/// The switches of the engine as something outside the driver may leave
/// them: the switch of the routed frames open to the first index, a route
/// open, an entry the driver never writes.
const OUTSIDE_WRITES: [fn(&mut Sim); 3] = [
    |h| h.forward = 1,
    |h| h.egress = 1,
    |h| h.engine_stray = true,
];

#[test]
fn a_switch_of_the_engine_opened_from_outside_trips_the_port_and_is_closed() {
    for (n, write) in OUTSIDE_WRITES.into_iter().enumerate() {
        let (mut pon, mut hw) = listening(true);
        pon.open(OWNER, 1000, None, 0).unwrap();
        let mut ev = Events::new();
        pon.tick(&mut hw, 100, &mut ev);
        assert_eq!(events(&ev), [], "write {n}");
        write(&mut hw);
        pon.tick(&mut hw, 200, &mut ev);
        assert_eq!(events(&ev), [Event::Tripped(AUDIT_ENGINE)], "write {n}");
        // Closed again, the switch of the routed frames first.
        assert!(hw.dark() && !hw.power, "write {n}");
        assert_eq!(pon.audit(&mut hw), 0, "write {n}");
        // Down, it is still watched and closed.
        write(&mut hw);
        pon.tick(&mut hw, 300, &mut ev);
        assert!(hw.dark(), "write {n}");
        assert_eq!(events(&ev), [Event::Tripped(AUDIT_ENGINE)], "write {n}");
    }
}

#[test]
fn switches_of_the_engine_that_cannot_be_read_trip_the_port() {
    let (mut pon, mut hw) = listening(true);
    let mut ev = Events::new();
    hw.engine_unreadable = true;
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(events(&ev), [Event::Tripped(AUDIT_ENGINE)]);
    assert!(hw.dark() && !hw.power);
    // Every switch of every index was written closed all the same.
    for what in ["forward", "egress"] {
        for index in 0..LLID_INDEXES {
            assert!(
                hw.engine_log.iter().any(|&(w, i, open, _)| w == what && i == index && !open),
                "{what} {index}"
            );
        }
    }
}

#[test]
fn one_read_of_the_engine_that_fails_is_tried_again() {
    let (mut pon, mut hw) = listening(true);
    let mut ev = Events::new();
    hw.engine_read_failures = 1;
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(events(&ev), []);
    assert_eq!(hw.engine_read_failures, 0);
    assert!(hw.power);
    // Two in a row are a table that cannot be read.
    hw.engine_read_failures = 2;
    pon.tick(&mut hw, 200, &mut ev);
    assert_eq!(events(&ev), [Event::Tripped(AUDIT_ENGINE)]);
    assert!(hw.dark() && !hw.power);
}

#[test]
fn a_trip_cuts_the_module_before_it_closes_the_tables() {
    let (mut pon, mut hw) = listening(true);
    let mut ev = Events::new();
    let before = hw.engine_log.len();
    hw.engine_unreadable = true;
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(events(&ev), [Event::Tripped(AUDIT_ENGINE)]);
    assert!(hw.dark() && !hw.power);
    assert_eq!(hw.power_cut_after, Some(before));
    assert!(hw.engine_log.len() > before);
}

#[test]
fn a_registration_nobody_asked_for_trips_the_port() {
    let (mut pon, mut hw) = listening(false);
    let mut ev = Events::new();
    hw.epon.insert(MPCP_REG_BITMAP, 1);
    pon.tick(&mut hw, 100, &mut ev);
    assert_eq!(events(&ev), [Event::Tripped(AUDIT_REGISTERED)]);
    assert!(!hw.power && hw.dark());
}

#[test]
fn shutdown_closes_the_receiver_and_cuts_the_module() {
    let (mut pon, mut hw) = listening(false);
    let mut ev = Events::new();
    pon.open(OWNER, 1000, None, 0).unwrap();
    pon.shutdown(&mut hw, &mut ev);
    assert!(hw.dark() && !hw.power);
    assert_eq!(hw.e(XMAC_RX_CFG) & XMAC_RX_ENA, 0);
    assert_eq!(hw.s(SOC_OPT_CTRL) & OPT_STUCK_DETECT, 0);
}

/// Settings with the lane enables and the receiver control of a unit in
/// service: with them the simulated bus refuses a read while the enable of
/// the receiver is down.
const PROFILE_RX: [u32; 6] = [0x004, 0x1444, 0x208, 0xd754, 0x20c, 0x0006];

/// The writes of the receiver control since `from`.
fn rx_ctrl_writes(hw: &Sim, from: usize) -> Vec<u32> {
    hw.log[from..]
        .iter()
        .filter(|(r, _)| *r == Epon(PSDS_RX_CTRL))
        .map(|(_, v)| *v)
        .collect()
}

#[test]
fn a_signal_is_recovered_by_dropping_and_raising_the_receiver_enable() {
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(config(false));
    assert_eq!(pon.bring_up(&mut hw, &PROFILE_RX), Ok(()));
    let mut ev = Events::new();
    pon.tick(&mut hw, 0, &mut ev);

    // The fibre is plugged in: detected, not recovered. The signal is left
    // two ticks to settle.
    hw.signal_arrives();
    let from = hw.log.len();
    for t in 1..3 {
        pon.tick(&mut hw, t * 100, &mut ev);
    }
    assert!(rx_ctrl_writes(&hw, from).is_empty());
    assert!(!events(&ev).contains(&Event::Link(true)));

    // Third tick: enable down with the receiver powered down, then up,
    // nothing read in between (the simulated bus would have stopped), and
    // the receiver of the MAC closed around it.
    pon.tick(&mut hw, 300, &mut ev);
    assert_eq!(rx_ctrl_writes(&hw, from), [0x5f54, 0xd754]);
    let down = hw
        .log
        .iter()
        .rposition(|w| *w == (Epon(PSDS_RX_CTRL), 0x5f54))
        .unwrap();
    assert_eq!(hw.log[down + 1], (Epon(PSDS_RX_CTRL), 0xd754));
    let (reg, closed) = hw.log[down - 1];
    assert!(reg == Epon(XMAC_RX_CFG) && closed & XMAC_RX_ENA == 0);
    assert_eq!(hw.e(PSDS_MONITOR_CTRL), MONITOR_CLK156);
    assert_ne!(hw.e(XMAC_RX_CFG) & XMAC_RX_ENA, 0);

    // The link comes up, and a good link is never restarted.
    for t in 4..80 {
        pon.tick(&mut hw, t * 100, &mut ev);
    }
    assert!(events(&ev).contains(&Event::Link(true)));
    assert_eq!(rx_ctrl_writes(&hw, from).len(), 2);
    assert!(hw.dark() && !hw.lit);
}

#[test]
fn the_receiver_is_restarted_for_as_long_as_a_signal_does_not_synchronise() {
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(config(false));
    assert_eq!(pon.bring_up(&mut hw, &PROFILE_RX), Ok(()));
    let mut ev = Events::new();
    // A signal nothing can be recovered from.
    hw.psds = 0x9c00;
    let from = hw.log.len();
    let mut restarts = Vec::new();
    for t in 1..=70 {
        let before = rx_ctrl_writes(&hw, from).len();
        pon.tick(&mut hw, t * 100, &mut ev);
        if rx_ctrl_writes(&hw, from).len() != before {
            restarts.push(t);
        }
    }
    assert_eq!(restarts, [3, 33, 63]);
    assert!(!events(&ev).contains(&Event::Link(true)));

    // Without a signal the receiver is left alone.
    hw.link_down();
    let from = hw.log.len();
    for t in 71..200 {
        pon.tick(&mut hw, t * 100, &mut ev);
    }
    assert!(rx_ctrl_writes(&hw, from).is_empty());
    assert!(hw.dark());
}

#[test]
fn a_restart_reopens_the_receiver_of_the_mac_when_the_signal_went_away() {
    let mut hw = Sim::new();
    hw.link_down();
    let mut pon = Pon::new(config(false));
    assert_eq!(pon.bring_up(&mut hw, &PROFILE_RX), Ok(()));
    let mut ev = Events::new();
    hw.psds = 0x9c00;
    for t in 1..3 {
        pon.tick(&mut hw, t * 100, &mut ev);
    }
    // The signal indication drops before the restart: its wait runs out.
    hw.psds = 0x1c00;
    let slept = hw.slept;
    pon.tick(&mut hw, 300, &mut ev);
    assert!(hw.slept - slept >= 1000);
    assert_ne!(hw.e(XMAC_RX_CFG) & XMAC_RX_ENA, 0);
    assert!(hw.dark());
}

/// A small deterministic generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
}

/// One random command from a random caller.
fn random_command(pon: &mut Pon, hw: &mut Sim, rng: &mut Rng, now: u64, ev: &mut Events) {
    let owner = 1 + rng.next() % 3;
    let index = if rng.next() % 4 == 0 { rng.next() as u8 % 40 } else { 0 };
    let flag = rng.next() % 2 == 0;
    let key = [rng.next() as u8; 16];
    let unlock = match rng.next() % 3 {
        0 => None,
        1 => Some(MAC),
        _ => Some(OLT),
    };
    let thresholds = [rng.next() as u16; 4];
    let fec = |n: u32| match n % 3 {
        0 => None,
        n => Some(n == 1),
    };
    let _ = match rng.next() % 14 {
        0 => pon.open(owner, 500 + rng.next() % 2000, unlock.as_ref(), now).map(|_| ()),
        1 => pon.keepalive(hw, owner, now, ev),
        2 => pon.close(hw, owner, ev),
        3 => pon.arm(hw, owner, index, now, ev),
        4 => pon.disarm(hw, owner, now, ev),
        5 => pon.laser(hw, owner, flag, now, ev),
        6 => pon.set_traffic(hw, owner, index, flag, now, ev),
        7 => pon.set_key(hw, owner, index, flag as u8, &key, now, ev),
        8 => pon.set_encryption(hw, owner, index, flag, now, ev),
        9 => {
            pon.owner_gone(hw, owner, ev);
            Ok(())
        }
        12 => pon.set_fec(hw, owner, fec(rng.next()), fec(rng.next()), now, ev),
        13 => {
            let n = 1 + rng.next() as usize % 4;
            pon.set_report_thresholds(hw, owner, index, &thresholds[..n], now, ev)
        }
        10 => {
            if rng.next() % 8 == 0 {
                hw.olt_deregisters();
            }
            Ok(())
        }
        _ => {
            match rng.next() % 16 {
                0 => hw.hang_at = Some(hw.accesses + (rng.next() % 4) as usize),
                // The next write to a switch of the engine is not taken.
                1 => hw.engine_fails = 1,
                _ => {}
            }
            Ok(())
        }
    };
}

#[cfg(not(CONFIG_CORTINA_SATURN_EPON_TX))]
mod listen_only {
    use super::*;

    #[test]
    fn nothing_opens_a_gate() {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        let built = Err(Error::Denied(Denied::NotBuilt));
        // An unlock is refused, not ignored.
        assert_eq!(
            pon.open(OWNER, 1000, Some(&MAC), 0),
            Err(Error::Denied(Denied::NotBuilt))
        );
        assert_eq!(pon.open(OWNER, 1000, None, 0), Ok(false));
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 1, &mut ev), built);
        assert_eq!(pon.laser(&mut hw, OWNER, true, 2, &mut ev), built);
        assert_eq!(pon.set_traffic(&mut hw, OWNER, 0, true, 3, &mut ev), built);
        // Closing is always possible.
        assert_eq!(pon.laser(&mut hw, OWNER, false, 4, &mut ev), Ok(()));
        assert_eq!(pon.set_traffic(&mut hw, OWNER, 0, false, 5, &mut ev), Ok(()));
        assert_eq!(pon.disarm(&mut hw, OWNER, 6, &mut ev), Ok(()));
        assert!(hw.dark() && !hw.lit);
        assert_eq!((hw.egress, hw.forward), (0, 0));
        assert_eq!(pon.tx_index(), None);
    }

    #[test]
    fn nothing_of_the_transmit_path_is_written() {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        let built = Err(Error::Denied(Denied::NotBuilt));
        pon.open(OWNER, 1000, None, 0).unwrap();
        // The upstream encoder and the thresholds of the REPORT frames
        // belong to a kernel that can transmit.
        assert_eq!(pon.set_fec(&mut hw, OWNER, Some(true), None, 1, &mut ev), built);
        assert_eq!(
            pon.set_report_thresholds(&mut hw, OWNER, 0, &[100], 2, &mut ev),
            built
        );
        // Switching the encoder off is always possible, and does nothing.
        assert_eq!(pon.set_fec(&mut hw, OWNER, Some(false), None, 3, &mut ev), Ok(()));
        // The downstream decoder is a matter of reception: a session may
        // switch it, and it comes back with the end of the session.
        assert_eq!(pon.set_fec(&mut hw, OWNER, None, Some(false), 4, &mut ev), Ok(()));
        assert_eq!(hw.e(GLB_XGPCS_FEC_CFG), 1 << 4 | 1);
        assert!(!pon.status(&mut hw).fec_down);
        pon.close(&mut hw, OWNER, &mut ev).unwrap();
        assert_eq!(hw.e(GLB_XGPCS_FEC_CFG), 2 << 4 | 1);
        assert!(pon.status(&mut hw).fec_down);
        // No register of the upstream controller, of the framing or of the
        // FEC of the 1G transmitter was written since the port came up, and
        // the controller was never reset.
        for (reg, _) in &hw.log {
            let Epon(off) = *reg else { continue };
            assert!(!(0x8000..=0x9000).contains(&off), "{off:#x} written");
            assert!(![0x0810, 0x0838, 0x088c].contains(&off), "{off:#x} written");
        }
        assert_eq!(hw.puc_resets, 0);
        assert!(hw.dark() && !hw.lit);
    }

    #[test]
    fn no_sequence_of_commands_lights_the_laser() {
        for seed in 1..=40u64 {
            let (mut pon, mut hw) = listening(true);
            hw.has_tx_disable = seed % 2 == 0;
            hw.tx_disable = true;
            let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut now = 0;
            for _ in 0..2000 {
                let mut ev = Events::new();
                now += (rng.next() % 300) as u64;
                random_command(&mut pon, &mut hw, &mut rng, now, &mut ev);
                hw.run_mpcp();
                if rng.next() % 3 == 0 {
                    pon.tick(&mut hw, now, &mut ev);
                }
                assert!(hw.dark(), "seed {seed}");
                assert!(!hw.lit, "seed {seed}");
                assert!(!events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
            }
        }
    }

    #[test]
    fn no_sequence_of_commands_powers_a_module_the_board_did_not_vouch_for() {
        for seed in 1..=10u64 {
            let mut hw = Sim::on(Board::LIT_WHEN_RELEASED);
            hw.link_down();
            let mut pon = Pon::new(Config {
                dark_when_released: false,
                ..config(true)
            });
            pon.bring_up(&mut hw, &PROFILE).unwrap();
            hw.link_up();
            let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut now = 0;
            for _ in 0..2000 {
                let mut ev = Events::new();
                now += (rng.next() % 300) as u64;
                random_command(&mut pon, &mut hw, &mut rng, now, &mut ev);
                hw.run_mpcp();
                pon.tick(&mut hw, now, &mut ev);
                assert!(hw.dark() && !hw.power && !hw.lit, "seed {seed}");
            }
        }
    }
}

#[cfg(CONFIG_CORTINA_SATURN_EPON_TX)]
mod transmit {
    use super::*;

    /// A registered port: session unlocked, armed, the OLT answered.
    fn registered() -> (Pon, Sim) {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        assert_eq!(pon.open(OWNER, 1000, Some(&MAC), 0), Ok(true));
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 0, &mut ev), Ok(()));
        hw.run_mpcp();
        pon.tick(&mut hw, 100, &mut ev);
        assert!(events(&ev).contains(&Event::Registered {
            index: 0,
            llid: LLID
        }));
        (pon, hw)
    }

    #[test]
    fn a_unit_without_an_address_transmits_once_it_is_given_one() {
        const UNIT: [u8; 6] = [0x00, 0x00, 0x5e, 0x00, 0x53, 0x42];
        let wrong = Err(Error::Denied(Denied::WrongUnit));
        let mut hw = Sim::new();
        hw.link_down();
        let mut pon = Pon::new(Config {
            mac: None,
            ..config(true)
        });
        pon.bring_up(&mut hw, &PROFILE).unwrap();
        hw.link_up();
        let mut ev = Events::new();
        pon.tick(&mut hw, 0, &mut ev);

        // What the engine holds meanwhile is no address of a unit.
        assert_eq!(hw.e(GLB_ONU_MAC_LO), 0x5e00_5301);
        assert_eq!(pon.open(OWNER, 1000, Some(&NO_STATION), 0), wrong);
        assert_eq!(pon.open(OWNER, 1000, Some(&UNIT), 0), wrong);

        assert_eq!(pon.set_station(&mut hw, &[0; 6]), Err(Error::Invalid));
        assert_eq!(
            pon.set_station(&mut hw, &[0x01, 0, 0x5e, 0, 0x53, 0x42]),
            Err(Error::Invalid)
        );
        assert_eq!(pon.open(OWNER, 1000, Some(&UNIT), 0), wrong);

        // A session that only listens does not hold the address.
        assert_eq!(pon.open(OWNER, 1000, None, 0), Ok(false));
        assert_eq!(pon.set_station(&mut hw, &UNIT), Ok(()));
        assert_eq!(hw.e(GLB_ONU_MAC_HI) & 0xffff, 0x0000);
        assert_eq!(hw.e(GLB_ONU_MAC_LO), 0x5e00_5342);
        assert!(hw.dark() && !hw.lit);

        // One that may transmit does, from its opening to its end.
        assert_eq!(pon.open(OWNER, 1000, Some(&UNIT), 0), Ok(true));
        assert_eq!(pon.set_station(&mut hw, &MAC), Err(Error::Busy));
        assert_eq!(pon.set_station(&mut hw, &UNIT), Ok(()));
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 0, &mut ev), Ok(()));
        assert_eq!(pon.set_station(&mut hw, &MAC), Err(Error::Busy));
        assert_eq!(hw.e(GLB_ONU_MAC_LO), 0x5e00_5342);
        pon.close(&mut hw, OWNER, &mut ev).unwrap();
        assert_eq!(pon.set_station(&mut hw, &MAC), Ok(()));
        assert_eq!(pon.open(OWNER, 1000, Some(&UNIT), 0), wrong);
        assert_eq!(pon.open(OWNER, 1000, Some(&MAC), 0), Ok(true));
    }

    #[test]
    fn an_address_given_to_a_port_that_is_down_touches_no_register() {
        let mut hw = Sim::new();
        let mut pon = Pon::new(Config {
            mac: None,
            ..config(true)
        });
        assert_eq!(pon.set_station(&mut hw, &OLT), Ok(()));
        hw.link_down();
        pon.bring_up(&mut hw, &PROFILE).unwrap();
        assert_eq!(hw.e(GLB_ONU_MAC_LO), 0x5e00_53fe);
    }

    #[test]
    fn arming_needs_every_condition_at_once() {
        let mut ev = Events::new();
        fn denied<T>(d: Denied) -> Result<T, Error> {
            Err(Error::Denied(d))
        }

        // The board description does not allow it.
        let (mut pon, mut hw) = listening(false);
        assert_eq!(pon.open(OWNER, 1000, Some(&MAC), 0), denied(Denied::Board));
        pon.open(OWNER, 1000, None, 0).unwrap();
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 0, &mut ev), denied(Denied::Board));
        assert!(hw.dark());

        let (mut pon, mut hw) = listening(true);
        // No session.
        assert_eq!(
            pon.arm(&mut hw, OWNER, 0, 0, &mut ev),
            denied(Denied::NoSession)
        );
        // A session that names another unit.
        assert_eq!(
            pon.open(OWNER, 1000, Some(&OLT), 0),
            denied(Denied::WrongUnit)
        );
        // A session that did not unlock.
        pon.open(OWNER, 1000, None, 0).unwrap();
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 0, &mut ev), denied(Denied::Locked));
        assert_eq!(
            pon.laser(&mut hw, OWNER, true, 0, &mut ev),
            denied(Denied::Locked)
        );
        assert_eq!(
            pon.set_traffic(&mut hw, OWNER, 0, true, 0, &mut ev),
            denied(Denied::Locked)
        );
        // An unlocked session cannot be had over a locked one.
        assert_eq!(pon.open(OWNER, 1000, Some(&MAC), 0), Ok(true));
        assert_eq!(pon.open(OWNER, 1000, Some(&MAC), 0), Err(Error::State));
        // Someone else.
        assert_eq!(pon.arm(&mut hw, 7, 0, 0, &mut ev), denied(Denied::NotOwner));
        // Another index than the first.
        assert_eq!(pon.arm(&mut hw, OWNER, 1, 0, &mut ev), Err(Error::Invalid));
        // No link.
        hw.link_down();
        pon.tick(&mut hw, 10, &mut ev);
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 10, &mut ev), Err(Error::NoLink));
        assert!(hw.dark() && !hw.lit);
        // Everything at once.
        hw.link_up();
        pon.tick(&mut hw, 20, &mut ev);
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 20, &mut ev), Ok(()));
        assert!(!hw.dark() && hw.lit);
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 30, &mut ev), Err(Error::State));
        assert_eq!(pon.audit(&mut hw), 0);
    }

    #[test]
    fn an_armed_port_drives_its_lines_and_keeps_every_other_field() {
        let (pon, mut hw) = registered();
        // Outputs driven, optical power on with the polarity of service.
        assert_eq!(hw.e(GLB_MISC_CTRL) & (MISC_OUTPUTS_RELEASED | MISC_OPT_POWER), 0);
        assert_eq!(hw.s(SOC_OPT_CTRL) & (OPT_TX_POWER_DOWN | OPT_STUCK_HW_ACTION), 0);
        assert_ne!(hw.s(SOC_CLOCK_PON) & CLOCK_PON_BEN_OEN, 0);
        // The 1G transmitter and not the 10G one; grants honoured.
        assert_eq!(hw.e(MAC1G_TX_CFG), MAC1G_TX_ENA | MAC1G_TX_SIZE_LIMIT);
        assert_eq!(hw.e(XMAC_TX_CFG), 0);
        assert_eq!(
            hw.e(MPCP_CFG1) & (CFG1_LLID_EN | CFG1_CLR_PERMIT | CFG1_DIS_GRANTING | 3),
            CFG1_LLID_EN
        );
        // Opened from the source outwards: the transmitter, then the
        // output of the serdes, then the outputs of the MAC.
        let first = |reg, set: u32, clear: u32| {
            hw.log
                .iter()
                .position(|(r, v)| *r == reg && v & set == set && v & clear == 0)
                .unwrap()
        };
        let mac = first(Epon(MAC1G_TX_CFG), MAC1G_TX_ENA, 0);
        let serdes = first(Soc(SOC_CLOCK_PON), CLOCK_PON_BEN_OEN, 0);
        let outputs = first(Epon(GLB_MISC_CTRL), 0, MISC_OUTPUTS_RELEASED);
        assert!(mac < serdes && serdes < outputs);
        // The gates that never open did not.
        for g in GATES.iter().filter(|g| g.open == Open::Never) {
            assert!(hw.gate_closed(g), "{}", g.name);
        }
        assert_eq!(pon.audit(&mut hw), 0);
        // Any gate moving away from its open value is caught as well.
        hw.poke(Epon(MAC1G_TX_CFG), MAC1G_LASER_POLARITY);
        assert_ne!(pon.audit(&mut hw), 0);
    }

    #[test]
    fn symmetric_mode_opens_the_other_transmitter_with_its_polarity() {
        let mut hw = Sim::new();
        hw.mode = Mode::Sym10;
        hw.link_down();
        let mut pon = Pon::new(Config {
            mode: Mode::Sym10,
            ..config(true)
        });
        pon.bring_up(&mut hw, &PROFILE).unwrap();
        // The polarity of the laser control of the 10G PCS is set before
        // anything can transmit, not left at its reset value.
        assert_eq!(
            hw.e(XGPCS_TX_CTRL) & XGPCS_TX_LASER_POLARITY,
            XGPCS_TX_LASER_POLARITY
        );
        hw.link_up();
        let mut ev = Events::new();
        pon.tick(&mut hw, 0, &mut ev);
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        // With a gap of 12 bytes between frames.
        assert_eq!(hw.e(XMAC_TX_CFG), XMAC_TX_ENA | 12 << 12);
        assert_eq!(hw.e(MAC1G_TX_CFG), 0);
        assert_eq!(hw.e(XGPCS_TX_CTRL) & XGPCS_TX_BUS_SWAP, 0);
        assert_eq!(hw.e(XGPCS_TX_CTRL) >> 16 & 0x1f, 2);
        assert!(hw.light() && !hw.polarity_wrong());
        assert_eq!(pon.audit(&mut hw), 0);
        pon.close(&mut hw, OWNER, &mut ev).unwrap();
        assert!(hw.dark() && !hw.light());
    }

    #[test]
    fn a_loss_is_only_blamed_on_the_olt_when_it_sent_a_register_frame() {
        // The OLT takes the registration back with a REGISTER frame.
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.olt_deregisters();
        pon.tick(&mut hw, 300, &mut ev);
        let loss = lost(&ev);
        assert!(loss.remote());
        assert_eq!(loss.causes().collect::<Vec<_>>(), [" REGISTER"]);

        // The MAC drops it on its own, on a watchdog: the REGISTER frame of
        // the registration itself is not held against the OLT.
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.epon.insert(MPCP_REG_BITMAP, 0);
        hw.poke(Epon(MPCP_IRQ_STATUS), 1 | 1 << 3);
        pon.tick(&mut hw, 300, &mut ev);
        let loss = lost(&ev);
        assert!(!loss.remote() && loss.signal && loss.sync);
        assert_eq!(loss.causes().collect::<Vec<_>>(), [" MPCP-timeout"]);
        assert!(hw.dark());

        // The fibre is pulled out: whatever the MAC latched, the OLT is not
        // the one that ended the registration.
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.olt_deregisters();
        hw.link_down();
        pon.tick(&mut hw, 300, &mut ev);
        let loss = lost(&ev);
        assert!(!loss.remote() && !loss.signal);
        assert!(hw.dark());
    }

    #[test]
    fn receive_counters_that_restart_when_read_are_kept_as_totals() {
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        let (before, _) = pon.rx_counters(&mut hw);
        // Errors come in between two readings of the port, and more between
        // two requests of whoever shows them: none is lost.
        for round in 0..3u64 {
            hw.epon.insert(XGPCS_FEC_UNCORR, 5);
            hw.epon.insert(PDC_ERROR_PKTS, 2);
            for t in 0..COUNT_TICKS as u64 {
                pon.tick(&mut hw, 300 + 10 * round + t, &mut ev);
            }
            assert_eq!(hw.e(XGPCS_FEC_UNCORR), 0);
        }
        hw.epon.insert(XGPCS_FEC_UNCORR, 1);
        let (after, _) = pon.rx_counters(&mut hw);
        assert_eq!(pon.rx_counters(&mut hw).0, after);
        let at = |off| RX_RESTARTING.iter().position(|r| *r == off).unwrap();
        assert_eq!(after[at(XGPCS_FEC_UNCORR)] - before[at(XGPCS_FEC_UNCORR)], 16);
        assert_eq!(after[at(PDC_ERROR_PKTS)] - before[at(PDC_ERROR_PKTS)], 6);
    }

    #[test]
    fn mpcp_frames_nobody_knows_are_reported_and_not_more_than_once_a_minute() {
        let (mut pon, mut hw) = registered();
        let mut now = 300;
        let mut second = |pon: &mut Pon, hw: &mut Sim| {
            let mut ev = Events::new();
            for _ in 0..COUNT_TICKS {
                now += 1;
                pon.tick(hw, now, &mut ev);
            }
            events(&ev)
                .iter()
                .filter_map(|e| match e {
                    Event::UnknownMpcp(n) => Some(*n),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // OAM frames, the low half of the word, are not concerned.
        hw.epon.insert(MIB_RX_DATA, 40);
        assert_eq!(second(&mut pon, &mut hw), []);
        hw.epon.insert(MIB_RX_DATA, 3 << 16 | 41);
        assert_eq!(second(&mut pon, &mut hw), [3]);
        // One more each second: one report, with the count, after a minute.
        let mut told = Vec::new();
        for n in 0..=UNKNOWN_REPORT {
            hw.epon.insert(MIB_RX_DATA, (4 + n) << 16);
            told.extend(second(&mut pon, &mut hw));
        }
        assert_eq!(told, [UNKNOWN_REPORT + 1]);
        assert!(!hw.dark());
    }

    #[test]
    fn arming_sets_the_upstream_path_up_before_any_gate_opens() {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        // Listening, the upstream controller holds its reset values and no
        // queue of any index is valid.
        assert_eq!(hw.puc_resets, 0);
        assert!(hw.puc_queues.is_empty());
        hw.log.clear();
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        hw.run_mpcp();
        pon.tick(&mut hw, 100, &mut ev);
        assert_eq!(pon.tx_index(), Some(0));

        // The controller was reset once, then set up: the eight queues of
        // index 0 are the upstream queues 0 to 7, strict priority, and a
        // frame of any of them leaves in a grant. No other index has one.
        assert_eq!(hw.puc_resets, 1);
        assert_eq!(hw.puc_queues[&0], [0, 0, 0x10, 0x8786_8584, 0x8382_8180]);
        assert_eq!(hw.puc_queues.len(), 1);
        for queue in 0..8 {
            assert!(hw.upstream_serves(0, queue), "queue {queue}");
            assert!(!hw.upstream_serves(1, queue));
        }
        assert_eq!(hw.e(0x804c), 2);
        // Buffer limits and the limit each queue obeys.
        assert_eq!([hw.e(0x80a0), hw.e(0x80a4), hw.e(0x80a8)], [0x5000, 0x800, 0x400]);
        for word in 0..4 {
            assert_eq!(hw.e(0x8090 + 4 * word), 0xfea9_fea9);
        }
        // Two queue sets, the first with totals, thresholds at their
        // highest, no FEC overhead; the overheads of reset are kept.
        assert_eq!(hw.e(0x8054), 0x0100_c081);
        assert_eq!([hw.e(0x8078), hw.e(0x807c)], [0x8000_8000; 2]);
        // Backpressure on, towards the queue of the same priority.
        assert_eq!(hw.e(0x80b4), 0x0100_0001);
        assert_eq!(hw.puc_backpressure.len(), 64);
        assert!(hw.puc_backpressure.iter().all(|(voq, q)| *q == voq & 7));
        // Bursts with 20 bytes of overhead per frame, scheduler on.
        assert_eq!(hw.e(0x8050), 0x0100_0114);
        // Counting modes, the single-LLID bit of reset kept; no interrupt.
        assert_eq!(hw.e(0x808c), 0x8002_0002);
        assert_eq!(hw.e(0x9000), 2);
        assert_eq!(hw.e(0x80c4), 0);
        // Framing of the 1G transmitter: 12 bytes of gap, frames limited to
        // 0x3000 bytes, both ways. The delay of its laser control is never
        // written.
        assert_eq!(hw.e(0x0834), 1 << 30 | 1);
        assert_eq!(hw.e(0x0838), 0x3000_3000);
        assert_eq!(hw.e(0x088c), 1 << 8);
        assert_eq!(hw.e(0x0810), 0);

        // All of it before the first gate opens, and after the reset of
        // the controller.
        let open = hw
            .log
            .iter()
            .position(|(r, v)| {
                GATES
                    .iter()
                    .any(|g| g.reg == *r && v & g.mask != hw.gate_dark(g))
            })
            .unwrap();
        let reset = hw
            .log
            .iter()
            .position(|(r, v)| *r == Soc(SOC_PON_CNTL) && v & 1 << 8 == 0)
            .unwrap();
        for (n, (reg, _)) in hw.log.iter().enumerate() {
            let Epon(off) = *reg else { continue };
            if (0x8000..=0x9000).contains(&off) || [0x0838, 0x088c].contains(&off) {
                assert!(reset < n && n < open, "{off:#x} written at {n}");
            }
        }
        assert_eq!(pon.audit(&mut hw), 0);
    }

    #[test]
    fn the_upstream_controller_is_reset_whenever_the_port_goes_dark() {
        type Exit = fn(&mut Pon, &mut Sim, &mut Events);
        let exits: [Exit; 4] = [
            |p, h, e| p.close(h, OWNER, e).unwrap(),
            |p, h, e| p.owner_gone(h, OWNER, e),
            |p, h, e| p.tick(h, 5000, e),
            |p, h, e| {
                h.olt_deregisters();
                p.tick(h, 300, e)
            },
        ];
        for (n, exit) in exits.into_iter().enumerate() {
            let (mut pon, mut hw) = registered();
            let mut ev = Events::new();
            assert!(hw.upstream_serves(0, 7));
            exit(&mut pon, &mut hw, &mut ev);
            assert_eq!(hw.puc_resets, 2, "exit {n}");
            assert!(hw.puc_queues.is_empty(), "exit {n}");
            assert_eq!(hw.e(0x8054), 0x1000_c081, "exit {n}");
            assert!(!hw.upstream_serves(0, 7), "exit {n}");
        }

        // Armed and never registered: the same.
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        assert_eq!(hw.puc_queues.len(), 1);
        pon.disarm(&mut hw, OWNER, 100, &mut ev).unwrap();
        assert!(hw.puc_queues.is_empty() && hw.dark());

        // Armed again, it is set up again from its reset values.
        pon.arm(&mut hw, OWNER, 0, 200, &mut ev).unwrap();
        hw.run_mpcp();
        pon.tick(&mut hw, 300, &mut ev);
        assert!(hw.upstream_serves(0, 7));
        assert_eq!(hw.puc_resets, 3);
    }

    #[test]
    fn a_controller_that_never_gets_ready_leaves_the_port_dark() {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        hw.puc_ready = false;
        assert_eq!(
            pon.arm(&mut hw, OWNER, 0, 0, &mut ev),
            Err(Error::Timeout(Epon(0x8110)))
        );
        assert!(hw.dark() && !hw.lit);
        let st = pon.status(&mut hw);
        assert!(!st.armed && !st.laser && st.session == OWNER && st.tripped == 0);
        // Nothing of it was written, and the port still listens.
        assert!(hw.puc_queues.is_empty());
        pon.tick(&mut hw, 100, &mut ev);
        assert_eq!(events(&ev), []);
        // Once it is ready, arming works.
        hw.puc_ready = true;
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 200, &mut ev), Ok(()));
    }

    #[test]
    fn fec_follows_the_olt_and_ends_with_the_registration() {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        // The encoder needs a registered link, even armed.
        assert_eq!(
            pon.set_fec(&mut hw, OWNER, Some(true), None, 0, &mut ev),
            Err(Error::State)
        );
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        assert_eq!(
            pon.set_fec(&mut hw, OWNER, Some(true), Some(false), 0, &mut ev),
            Err(Error::State)
        );
        // A refusal changes nothing, the decoder included.
        assert_eq!(hw.e(GLB_XGPCS_FEC_CFG), 2 << 4 | 1);
        assert_eq!(pon.set_fec(&mut hw, OWNER, None, None, 0, &mut ev), Err(Error::Invalid));
        assert_eq!(
            pon.set_fec(&mut hw, 7, None, Some(false), 0, &mut ev),
            Err(Error::Denied(Denied::NotOwner))
        );
        hw.run_mpcp();
        pon.tick(&mut hw, 100, &mut ev);

        // The encoder of the 1G transmitter, and its overhead in the
        // bursts and in the REPORT frames; the 1G decoder stays off.
        pon.set_fec(&mut hw, OWNER, Some(true), None, 200, &mut ev).unwrap();
        assert_eq!(hw.e(0x0810), 1 << 1);
        assert_eq!(hw.e(0x0180) & 1 << 19, 1 << 19);
        assert_eq!(hw.e(0x8050), 0x0110_0114);
        assert_eq!(hw.e(0x8054), 0x0110_c081);
        assert!(pon.status(&mut hw).fec_up);
        // The gates of the same register did not move.
        assert_eq!(pon.audit(&mut hw), 0);
        assert!(hw.light());
        // The decoder of the 10G receiver, on its own.
        pon.set_fec(&mut hw, OWNER, None, Some(false), 300, &mut ev).unwrap();
        assert_eq!(hw.e(GLB_XGPCS_FEC_CFG), 1 << 4 | 1);
        assert_eq!(hw.e(0x0810), 1 << 1);
        // Off again.
        pon.set_fec(&mut hw, OWNER, Some(false), Some(true), 400, &mut ev).unwrap();
        assert_eq!(hw.e(0x0810), 0);
        assert_eq!(hw.e(0x0180) & 1 << 19, 0);
        assert_eq!(hw.e(0x8050), 0x0100_0114);
        assert_eq!(hw.e(0x8054), 0x0100_c081);
        assert_eq!(hw.e(GLB_XGPCS_FEC_CFG), 2 << 4 | 1);

        // Left on, both are back to the state of bring-up when the port
        // goes dark, before the controller is reset.
        pon.set_fec(&mut hw, OWNER, Some(true), Some(false), 500, &mut ev).unwrap();
        let mut ev = Events::new();
        pon.tick(&mut hw, 600, &mut ev);
        assert_eq!(events(&ev), []);
        hw.olt_deregisters();
        pon.tick(&mut hw, 700, &mut ev);
        assert!(hw.dark());
        assert_eq!(hw.e(0x0810), 0);
        assert_eq!(hw.e(0x0180) & 1 << 19, 0);
        assert_eq!(hw.e(GLB_XGPCS_FEC_CFG), 2 << 4 | 1);
        let st = pon.status(&mut hw);
        assert!(!st.fec_up && st.fec_down);
        assert_eq!(pon.audit(&mut hw), 0);
    }

    #[test]
    fn report_thresholds_are_those_of_a_registered_link() {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        assert_eq!(
            pon.set_report_thresholds(&mut hw, OWNER, 0, &[1], 0, &mut ev),
            Err(Error::State)
        );
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        hw.run_mpcp();
        pon.tick(&mut hw, 100, &mut ev);
        let mut set = |pon: &mut Pon, hw: &mut Sim, index, t: &[u16]| {
            pon.set_report_thresholds(hw, OWNER, index, t, 200, &mut ev)
        };
        assert_eq!(set(&mut pon, &mut hw, 0, &[]), Err(Error::Invalid));
        assert_eq!(set(&mut pon, &mut hw, 0, &[1, 2, 3, 4, 5]), Err(Error::Invalid));
        assert_eq!(set(&mut pon, &mut hw, 1, &[1]), Err(Error::State));
        assert_eq!([hw.e(0x8078), hw.e(0x807c)], [0x8000_8000; 2]);
        // Those given are written, the others stay.
        assert_eq!(set(&mut pon, &mut hw, 0, &[0x1111, 0x2222, 0x3333]), Ok(()));
        assert_eq!([hw.e(0x8078), hw.e(0x807c)], [0x2222_1111, 0x8000_3333]);
        assert_eq!(set(&mut pon, &mut hw, 0, &[0x0abc]), Ok(()));
        assert_eq!([hw.e(0x8078), hw.e(0x807c)], [0x2222_0abc, 0x8000_3333]);
        assert_eq!(set(&mut pon, &mut hw, 0, &[1, 2, 3, 4]), Ok(()));
        assert_eq!([hw.e(0x8078), hw.e(0x807c)], [0x0002_0001, 0x0004_0003]);
    }

    #[test]
    fn a_registered_port_gets_keys_and_traffic() {
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        let st = pon.status(&mut hw);
        assert!(st.registered && st.armed && st.laser && st.unlocked);
        assert_eq!((st.llid, st.olt), (LLID, OLT));
        assert_eq!(pon.tx_index(), Some(0));
        assert_eq!(hw.e(XGPCS_TX_SEED_1) & 0xffff, 0x0000);
        assert_eq!(hw.e(XGPCS_TX_SEED_0), 0x5e00_53fe);
        // The discovery synchronisation time was only written to arm.
        assert_eq!(hw.e(MPCP_SYNC_TIME_CFG), 0x1f << 11);

        let key: [u8; 16] = core::array::from_fn(|i| 0x10 + i as u8);
        pon.set_key(&mut hw, OWNER, 0, 1, &key, 200, &mut ev).unwrap();
        assert_eq!(
            hw.keys[&(0, 1)],
            [0x1011_1213, 0x1415_1617, 0x1819_1a1b, 0x1c1d_1e1f]
        );
        assert!(!hw.keys.contains_key(&(0, 0)));
        // The key does not stay in the data registers.
        assert_eq!(hw.e(SEC_RX_SA_KEY1), 0);
        pon.set_encryption(&mut hw, OWNER, 0, true, 300, &mut ev).unwrap();
        assert_eq!(hw.e(GLB_CORESEC10_CFG) & 3, 1);
        assert_eq!(hw.e(SEC_RX_LLID_SA_DATA), 1 << 16 | LLID as u32);

        assert_eq!(
            pon.set_traffic(&mut hw, OWNER, 1, true, 400, &mut ev),
            Err(Error::State)
        );
        assert_eq!(hw.forward, 0);
        pon.set_traffic(&mut hw, OWNER, 0, true, 400, &mut ev).unwrap();
        assert_eq!((hw.egress, hw.forward), (1, 1));
        pon.tick(&mut hw, 500, &mut ev);
        assert_eq!(events(&ev), []);
        assert!(!hw.routed_astray);
    }

    #[test]
    fn the_engine_routes_a_registered_index_to_the_mac_for_its_oam() {
        // Armed, not registered yet: still to the sink.
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        pon.tick(&mut hw, 50, &mut ev);
        assert_eq!(hw.egress, 0);
        // Registered: the OAM of the link can leave, user traffic cannot.
        hw.run_mpcp();
        pon.tick(&mut hw, 100, &mut ev);
        assert_eq!(hw.egress, 1);
        assert_eq!(pon.tx_index(), Some(0));
        assert!(!pon.user_traffic(0));
        // The switch of the user traffic is not the route.
        pon.set_traffic(&mut hw, OWNER, 0, true, 200, &mut ev).unwrap();
        assert!(pon.user_traffic(0) && hw.egress == 1);
        pon.set_traffic(&mut hw, OWNER, 0, false, 300, &mut ev).unwrap();
        assert!(!pon.user_traffic(0) && hw.egress == 1);
        pon.set_traffic(&mut hw, OWNER, 0, true, 350, &mut ev).unwrap();
        // The end of the registration closes both.
        hw.olt_deregisters();
        pon.tick(&mut hw, 400, &mut ev);
        assert_eq!(hw.egress, 0);
        assert!(!pon.user_traffic(0));
        assert_eq!(pon.tx_index(), None);
    }

    #[test]
    fn the_engine_routes_by_itself_only_to_an_index_whose_user_traffic_is_open() {
        // Armed, then registered: the OAM of the link has its route, the
        // engine routes nothing there by itself.
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        pon.tick(&mut hw, 50, &mut ev);
        assert_eq!((hw.egress, hw.forward), (0, 0));
        // User traffic cannot be opened before the registration.
        assert_eq!(
            pon.set_traffic(&mut hw, OWNER, 0, true, 60, &mut ev),
            Err(Error::State)
        );
        assert_eq!(hw.forward, 0);
        hw.run_mpcp();
        pon.tick(&mut hw, 100, &mut ev);
        assert_eq!((hw.egress, hw.forward), (1, 0));
        // Nobody but the owner of the session opens it, and no other index.
        assert!(pon.set_traffic(&mut hw, OWNER + 1, 0, true, 150, &mut ev).is_err());
        assert!(pon.set_traffic(&mut hw, OWNER, 1, true, 150, &mut ev).is_err());
        assert_eq!(hw.forward, 0);
        // Open, closed, open again: the switch of the engine follows the
        // user traffic, the route stays.
        pon.set_traffic(&mut hw, OWNER, 0, true, 200, &mut ev).unwrap();
        assert_eq!((hw.egress, hw.forward), (1, 1));
        pon.set_traffic(&mut hw, OWNER, 0, false, 300, &mut ev).unwrap();
        assert_eq!((hw.egress, hw.forward), (1, 0));
        pon.set_traffic(&mut hw, OWNER, 0, true, 350, &mut ev).unwrap();
        pon.set_traffic(&mut hw, OWNER, 0, true, 360, &mut ev).unwrap();
        assert_eq!((hw.egress, hw.forward), (1, 1));
        // Holding the laser off darkens the transmitter and leaves both
        // switches as the OLT set them: frames may queue, none leaves.
        hw.has_tx_disable = true;
        pon.laser(&mut hw, OWNER, false, 370, &mut ev).unwrap();
        assert!(!hw.light() && hw.tx_disable);
        assert_eq!((hw.egress, hw.forward), (1, 1));
        assert_eq!(pon.audit(&mut hw), 0);
        // The registration ends: both close, the switch of the engine
        // first.
        hw.olt_deregisters();
        pon.tick(&mut hw, 400, &mut ev);
        assert_eq!((hw.egress, hw.forward), (0, 0));
        assert!(!hw.routed_astray);
        // A new registration starts closed.
        pon.arm(&mut hw, OWNER, 0, 450, &mut ev).unwrap();
        hw.run_mpcp();
        pon.tick(&mut hw, 500, &mut ev);
        assert_eq!((hw.egress, hw.forward), (1, 0));
        assert!(!pon.user_traffic(0));
        assert!(!hw.routed_astray);
    }

    #[test]
    fn a_trip_closes_what_the_engine_routes_by_itself() {
        let (mut pon, mut hw) = provisioned();
        let mut ev = Events::new();
        assert_eq!((hw.egress, hw.forward), (1, 1));
        // A registration nobody asked for, beside the one that is armed.
        let map = hw.e(MPCP_REG_BITMAP);
        hw.epon.insert(MPCP_REG_BITMAP, map | 2);
        pon.tick(&mut hw, 300, &mut ev);
        assert!(events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
        assert_eq!((hw.egress, hw.forward), (0, 0));
        assert!(!hw.routed_astray);
        // Tripped: nothing opens it again.
        assert!(pon.set_traffic(&mut hw, OWNER, 0, true, 400, &mut ev).is_err());
        assert_eq!(hw.forward, 0);
    }

    /// Every gate of the MAC closed and no light, whatever the engine does.
    fn gates_closed(hw: &Sim) -> bool {
        GATES.iter().all(|g| hw.gate_closed(g)) && !hw.light()
    }

    #[test]
    fn a_switch_that_does_not_close_takes_the_port_dark_and_trips() {
        let (mut pon, mut hw) = provisioned();
        let mut ev = Events::new();
        hw.stuck_forward = true;
        assert_eq!(
            pon.set_traffic(&mut hw, OWNER, 0, false, 300, &mut ev),
            Err(Error::Engine)
        );
        // The other switch, the route, closed behind it, and the gates of
        // the MAC: nothing the engine routes can leave. The port cannot
        // show the switch closed: it trips.
        assert_eq!(hw.egress, 0);
        assert!(gates_closed(&hw) && !hw.power);
        assert!(events(&ev)
            .iter()
            .any(|e| matches!(e, Event::Tripped(a) if a & AUDIT_ENGINE != 0)));
        assert!(!pon.user_traffic(0));
        assert_eq!(pon.tx_index(), None);
        // Down, the switch is tried again at every tick until it closes.
        let tries = hw.engine_log.len();
        pon.tick(&mut hw, 400, &mut ev);
        assert!(hw.engine_log.len() > tries);
        hw.stuck_forward = false;
        pon.tick(&mut hw, 500, &mut ev);
        assert!(hw.dark());
        assert_eq!(pon.audit(&mut hw), 0);
    }

    #[test]
    fn a_switch_that_closes_on_the_second_try_ends_dark_without_a_trip() {
        let (mut pon, mut hw) = provisioned();
        let mut ev = Events::new();
        hw.engine_fails = 1;
        assert_eq!(
            pon.set_traffic(&mut hw, OWNER, 0, false, 300, &mut ev),
            Err(Error::Engine)
        );
        assert_eq!(events(&ev), [Event::Dark(Reason::Closed)]);
        assert!(hw.dark() && hw.power);
        assert!(!hw.routed_astray);
        // The switch was closed before the route, both times.
        let writes: Vec<_> = hw.engine_log.iter().rev().take(3).rev().copied().collect();
        assert_eq!(
            writes,
            [("forward", 0, false, false), ("forward", 0, false, true), ("egress", 0, false, true)]
        );
    }

    #[test]
    fn a_route_that_does_not_close_trips_with_the_switch_closed_before_it() {
        type Exit = fn(&mut Pon, &mut Sim, &mut Events);
        let exits: [Exit; 4] = [
            |p, h, e| p.close(h, OWNER, e).unwrap(),
            |p, h, e| p.owner_gone(h, OWNER, e),
            |p, h, e| p.tick(h, 5000, e),
            |p, h, e| {
                h.olt_deregisters();
                p.tick(h, 300, e)
            },
        ];
        for (n, exit) in exits.into_iter().enumerate() {
            let (mut pon, mut hw) = provisioned();
            let mut ev = Events::new();
            hw.stuck_egress = true;
            exit(&mut pon, &mut hw, &mut ev);
            assert_eq!(hw.forward, 0, "exit {n}");
            assert!(gates_closed(&hw) && !hw.power, "exit {n}");
            assert!(
                events(&ev).iter().any(|e| matches!(e, Event::Tripped(a) if a & AUDIT_ENGINE != 0)),
                "exit {n}"
            );
            assert!(!hw.routed_astray, "exit {n}");
        }
    }

    #[test]
    fn a_switch_that_does_not_open_is_closed_again() {
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.engine_fails = 1;
        // The route is open since the registration: the failed write is
        // the switch. The user traffic of the CPU opens all the same.
        assert_eq!(pon.set_traffic(&mut hw, OWNER, 0, true, 200, &mut ev), Ok(()));
        assert!(pon.user_traffic(0));
        assert_eq!((hw.egress, hw.forward), (1, 0));
        assert_eq!(pon.audit(&mut hw), 0);
        pon.tick(&mut hw, 300, &mut ev);
        assert_eq!(events(&ev), []);
        // Half open and impossible to close: dark, then tripped.
        let (mut pon, mut hw) = registered();
        hw.engine_unreadable = true;
        assert_eq!(
            pon.set_traffic(&mut hw, OWNER, 0, true, 200, &mut ev),
            Err(Error::Engine)
        );
        assert!(events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
        assert_eq!((hw.egress, hw.forward), (0, 0));
        assert!(gates_closed(&hw) && !hw.power);
    }

    #[test]
    fn a_route_that_does_not_open_at_registration_leaves_the_link_mute() {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        hw.run_mpcp();
        hw.engine_fails = 1;
        pon.tick(&mut hw, 100, &mut ev);
        // Registered, the route back at the sink and read back so.
        assert_eq!(events(&ev), [Event::Registered { index: 0, llid: LLID }]);
        assert_eq!(hw.egress, 0);
        assert_eq!(pon.audit(&mut hw), 0);
        // Opening the user traffic tries the route again.
        pon.set_traffic(&mut hw, OWNER, 0, true, 200, &mut ev).unwrap();
        assert_eq!((hw.egress, hw.forward), (1, 1));
        assert!(!hw.routed_astray);

        // A route that can be shown neither open nor closed: dark.
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        pon.arm(&mut hw, OWNER, 0, 0, &mut ev).unwrap();
        hw.run_mpcp();
        hw.engine_unreadable = true;
        pon.tick(&mut hw, 100, &mut ev);
        assert!(events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
        assert_eq!(hw.egress, 0);
        assert!(gates_closed(&hw) && !hw.power);
    }

    #[test]
    fn the_audit_catches_a_switch_changed_under_a_registered_port() {
        for (n, write) in OUTSIDE_WRITES.into_iter().enumerate() {
            // Registered, user traffic closed: the switch of the routed
            // frames must be closed, the route open.
            let (mut pon, mut hw) = registered();
            let mut ev = Events::new();
            write(&mut hw);
            pon.tick(&mut hw, 200, &mut ev);
            let tripped = events(&ev).contains(&Event::Tripped(AUDIT_ENGINE));
            // The route is open there already: opening it again changes
            // nothing the audit could see.
            assert_eq!(tripped, n != 1, "write {n}");
            if tripped {
                assert!(hw.dark() && !hw.power, "write {n}");
            }
        }
        // Provisioned: the switch closed from outside is no longer what
        // the state set either.
        let (mut pon, mut hw) = provisioned();
        let mut ev = Events::new();
        hw.forward = 0;
        pon.tick(&mut hw, 300, &mut ev);
        assert_eq!(events(&ev), [Event::Tripped(AUDIT_ENGINE)]);
        assert!(hw.dark() && !hw.power);
    }

    #[test]
    fn a_failure_of_the_engine_at_any_point_of_a_session_still_ends_dark() {
        let session = |hw: &mut Sim| {
            let mut pon = Pon::new(config(true));
            let mut ev = Events::new();
            hw.link_down();
            pon.bring_up(hw, &PROFILE).unwrap();
            hw.link_up();
            pon.tick(hw, 0, &mut ev);
            pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
            let _ = pon.arm(hw, OWNER, 0, 0, &mut ev);
            hw.run_mpcp();
            pon.tick(hw, 100, &mut ev);
            let _ = pon.set_traffic(hw, OWNER, 0, true, 200, &mut ev);
            let _ = pon.set_traffic(hw, OWNER, 0, false, 300, &mut ev);
            let _ = pon.set_traffic(hw, OWNER, 0, true, 400, &mut ev);
            hw.olt_deregisters();
            pon.tick(hw, 500, &mut ev);
            let _ = pon.arm(hw, OWNER, 0, 600, &mut ev);
            hw.run_mpcp();
            pon.tick(hw, 700, &mut ev);
            let _ = pon.set_traffic(hw, OWNER, 0, true, 800, &mut ev);
            // The owner dies.
            pon.tick(hw, 5000, &mut ev);
            (pon.status(hw), events(&ev))
        };
        let mut hw = Sim::new();
        session(&mut hw);
        let n = hw.engine_log.len();
        assert!(n >= 10);
        for k in 0..n {
            // One write not taken: never a trip, always dark.
            let mut hw = Sim::new();
            hw.engine_fail_at = Some(k);
            let (st, ev) = session(&mut hw);
            assert!(hw.dark() && !hw.light(), "write {k}");
            assert!(!hw.routed_astray, "write {k}");
            assert_eq!(st.tripped, 0, "write {k}: {ev:?}");
            // From that write on, one switch or both take nothing any
            // more: what stays open has tripped the port, behind the
            // gates of the MAC and without module supply, and the two
            // switches stay open together under closed user traffic only
            // when neither takes anything.
            for stuck in [(true, false), (false, true), (true, true)] {
                let mut hw = Sim::new();
                (hw.stuck_forward, hw.stuck_egress) = stuck;
                hw.stuck_from = k;
                let (st, ev) = session(&mut hw);
                let why = format!("write {k}, stuck {stuck:?}: {ev:?}");
                assert!(GATES.iter().all(|g| hw.gate_closed(g)) && !hw.light(), "{why}");
                if hw.forward | hw.egress != 0 {
                    assert!(st.tripped & AUDIT_ENGINE != 0 && !hw.power, "{why}");
                }
                if hw.forward & hw.egress & !hw.traffic != 0 {
                    assert_eq!(stuck, (true, true), "{why}");
                }
            }
        }
    }

    #[test]
    fn counters_that_restart_when_read_are_totalled_and_do_not_trip_at_the_end() {
        let (mut pon, mut hw) = registered();
        hw.clear_on_read = true;
        let mut ev = Events::new();
        let before = pon.tx_counters(&mut hw);
        for t in 0..10u64 {
            hw.transmitted(300 + 7 * t as u32);
            pon.tick(&mut hw, 110 + 10 * t, &mut ev);
        }
        // Read between two ticks: nothing of it is lost.
        hw.transmitted(5);
        let mid = pon.tx_counters(&mut hw);
        hw.transmitted(4);
        pon.disarm(&mut hw, OWNER, 300, &mut ev).unwrap();
        hw.epon.insert(MPCP_REG_BITMAP, 0);
        for t in 0..QUIET_TICKS as u64 + 3 {
            pon.tick(&mut hw, 310 + 10 * t, &mut ev);
        }
        assert!(!events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
        assert!(hw.dark() && hw.power);
        let sent: u32 = (0..10).map(|t| 300 + 7 * t).sum();
        assert_eq!(mid[1].wrapping_sub(before[1]), sent + 5);
        assert_eq!(mid[2].wrapping_sub(before[2]), sent + 5);
        let after = pon.tx_counters(&mut hw);
        assert_eq!(after[1].wrapping_sub(mid[1]), 4);
    }

    #[test]
    fn a_counter_read_for_the_statistics_is_still_judged_by_the_watch() {
        for clear in [false, true] {
            let (mut pon, mut hw) = listening(false);
            hw.clear_on_read = clear;
            let mut ev = Events::new();
            pon.tick(&mut hw, 100, &mut ev);
            hw.transmitted(1);
            // The statistics see it first.
            let _ = pon.tx_counters(&mut hw);
            assert_eq!(events(&ev), []);
            pon.tick(&mut hw, 200, &mut ev);
            assert!(
                events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))),
                "clear on read: {clear}"
            );
            assert!(!hw.power);
        }
    }

    fn assert_undone(pon: &mut Pon, hw: &mut Sim) {
        assert!(hw.dark(), "a gate is open");
        assert!(!hw.light());
        assert_eq!((hw.egress, hw.forward), (0, 0));
        assert!(!hw.routed_astray);
        assert_eq!(pon.tx_index(), None);
        let st = pon.status(hw);
        assert!(!st.armed && !st.laser && !st.registered && st.session == 0);
        assert_eq!(st.encrypted | st.traffic, 0);
    }

    fn provisioned() -> (Pon, Sim) {
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        pon.set_key(&mut hw, OWNER, 0, 0, &[9; 16], 200, &mut ev).unwrap();
        pon.set_encryption(&mut hw, OWNER, 0, true, 200, &mut ev).unwrap();
        pon.set_traffic(&mut hw, OWNER, 0, true, 200, &mut ev).unwrap();
        (pon, hw)
    }

    fn assert_forgotten(hw: &Sim) {
        assert!(hw.keys.is_empty() && hw.core_resets == 1);
        assert_eq!(hw.e(GLB_CORESEC10_CFG) & 3, 3);
        assert_eq!(hw.e(GLB_LLID_TABLE + 20), 0);
        assert_eq!(hw.e(SEC_RX_LLID_SA_DATA), 0x3f << 17);
    }

    #[test]
    fn the_dead_man_switch_undoes_everything() {
        let (mut pon, mut hw) = provisioned();
        let mut ev = Events::new();
        pon.tick(&mut hw, 1200, &mut ev);
        assert!(!hw.dark());
        pon.tick(&mut hw, 1201, &mut ev);
        assert_eq!(events(&ev), [Event::Dark(Reason::DeadMan)]);
        assert_undone(&mut pon, &mut hw);
        assert_forgotten(&hw);
        // The MAC drops the registration; nothing trips, nothing re-arms.
        for t in 0..100 {
            hw.run_mpcp();
            pon.tick(&mut hw, 1300 + 100 * t, &mut ev);
        }
        assert_eq!(events(&ev), [Event::Dark(Reason::DeadMan)]);
        assert!(hw.dark() && hw.power);
        assert_eq!(hw.e(MPCP_REG_BITMAP), 0);
    }

    #[test]
    fn every_way_out_ends_dark() {
        type Exit = fn(&mut Pon, &mut Sim, &mut Events);
        let exits: [(Exit, Reason); 6] = [
            (|p, h, e| p.close(h, OWNER, e).unwrap(), Reason::Closed),
            (|p, h, e| p.owner_gone(h, OWNER, e), Reason::OwnerGone),
            (|p, h, e| p.shutdown(h, e), Reason::Shutdown),
            (|p, h, e| p.disarm(h, OWNER, 300, e).unwrap(), Reason::Closed),
            (
                |p, h, e| {
                    h.olt_deregisters();
                    p.tick(h, 300, e)
                },
                Reason::Deregistered,
            ),
            (
                |p, h, e| {
                    h.link_down();
                    p.tick(h, 300, e)
                },
                Reason::Deregistered,
            ),
        ];
        for (n, (exit, reason)) in exits.into_iter().enumerate() {
            let (mut pon, mut hw) = provisioned();
            let mut ev = Events::new();
            exit(&mut pon, &mut hw, &mut ev);
            assert!(events(&ev).contains(&Event::Dark(reason)), "exit {n}");
            assert!(hw.dark() && !hw.light(), "exit {n}");
            assert_eq!((hw.egress, hw.forward), (0, 0), "exit {n}");
            assert!(!hw.routed_astray, "exit {n}");
            assert_eq!(pon.tx_index(), None, "exit {n}");
            assert_forgotten(&hw);
            // A session may survive (disarm, deregistration): it holds
            // nothing open.
            let st = pon.status(&mut hw);
            assert!(!st.armed && !st.laser && !st.registered, "exit {n}");
        }
    }

    #[test]
    fn what_the_mac_still_builds_after_a_registration_ends_does_not_trip() {
        type Exit = fn(&mut Pon, &mut Sim, &mut Events);
        let exits: [Exit; 3] = [
            |p, h, e| p.disarm(h, OWNER, 300, e).unwrap(),
            |p, h, e| p.owner_gone(h, OWNER, e),
            |p, h, e| {
                h.olt_deregisters();
                p.tick(h, 300, e)
            },
        ];
        for (n, exit) in exits.into_iter().enumerate() {
            let (mut pon, mut hw) = registered();
            let mut ev = Events::new();
            // Bursts since the counters were last read, then the end.
            hw.transmitted(7);
            exit(&mut pon, &mut hw, &mut ev);
            hw.epon.insert(MPCP_REG_BITMAP, 0);
            // The MAC answers the grants it still holds, behind the gates.
            for t in 0..4u64 {
                hw.transmitted(1);
                pon.tick(&mut hw, 400 + 100 * t, &mut ev);
            }
            for t in 0..QUIET_TICKS as u64 + 2 {
                pon.tick(&mut hw, 800 + 100 * t, &mut ev);
            }
            assert!(
                !events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))),
                "exit {n}: {:?}",
                events(&ev)
            );
            assert!(hw.dark() && hw.power, "exit {n}");
            // At rest, the counters are watched again.
            hw.transmitted(1);
            pon.tick(&mut hw, 5000, &mut ev);
            assert!(
                events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))),
                "exit {n}"
            );
            assert!(!hw.power, "exit {n}");
        }
    }

    #[test]
    fn counters_that_never_come_to_rest_after_a_registration_trip_the_port() {
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        pon.disarm(&mut hw, OWNER, 300, &mut ev).unwrap();
        hw.epon.insert(MPCP_REG_BITMAP, 0);
        for t in 0..LINGER_TICKS as u64 {
            hw.transmitted(1);
            pon.tick(&mut hw, 400 + 100 * t, &mut ev);
        }
        assert!(!events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
        hw.transmitted(1);
        pon.tick(&mut hw, 400 + 100 * LINGER_TICKS as u64, &mut ev);
        assert!(events(&ev)
            .iter()
            .any(|e| *e == Event::Tripped(AUDIT_TX_COUNTER | AUDIT_BURST_COUNTER | AUDIT_MPCP_TX)));
        assert!(!hw.power);
    }

    #[test]
    fn a_registration_that_does_not_go_away_trips_the_port() {
        let (mut pon, mut hw) = provisioned();
        let mut ev = Events::new();
        pon.close(&mut hw, OWNER, &mut ev).unwrap();
        // The MAC keeps claiming it is registered.
        for t in 0..LINGER_TICKS as u64 - 1 {
            pon.tick(&mut hw, 300 + 100 * t, &mut ev);
        }
        assert_eq!(events(&ev), [Event::Dark(Reason::Closed)]);
        let mut ev = Events::new();
        pon.tick(&mut hw, 10_000, &mut ev);
        assert_eq!(events(&ev), [Event::Tripped(AUDIT_REGISTERED)]);
        assert!(!hw.power);
    }

    #[test]
    fn the_laser_can_be_held_off_by_its_owner_and_only_reopened_with_the_right() {
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.has_tx_disable = true;
        pon.laser(&mut hw, OWNER, false, 200, &mut ev).unwrap();
        assert!(!hw.light() && hw.tx_disable);
        assert_eq!(pon.tx_index(), None);
        assert_eq!(pon.audit(&mut hw), 0);
        // Still registered as far as the MAC is concerned.
        pon.tick(&mut hw, 300, &mut ev);
        assert!(pon.status(&mut hw).registered);
        pon.laser(&mut hw, OWNER, true, 400, &mut ev).unwrap();
        assert!(hw.light() && !hw.tx_disable);
        assert_eq!(events(&ev), []);
    }

    #[test]
    fn a_failure_at_any_point_of_a_session_still_ends_dark() {
        let run = |hang: Option<usize>| {
            let (mut pon, mut hw) = listening(true);
            let start = hw.accesses;
            hw.hang_at = hang.map(|k| start + k);
            let mut ev = Events::new();
            pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
            // Arming fails when the access that hangs is one of the set-up
            // of the upstream controller: nothing was opened then.
            let armed = pon.arm(&mut hw, OWNER, 0, 0, &mut ev);
            assert!(armed.is_ok() || (hw.dark() && !hw.light()), "hang {hang:?}");
            hw.run_mpcp();
            pon.tick(&mut hw, 100, &mut ev);
            let _ = pon.set_fec(&mut hw, OWNER, Some(true), Some(false), 150, &mut ev);
            let _ = pon.set_report_thresholds(&mut hw, OWNER, 0, &[1, 2, 3, 4], 150, &mut ev);
            let _ = pon.set_key(&mut hw, OWNER, 0, 0, &[9; 16], 200, &mut ev);
            let _ = pon.set_key(&mut hw, OWNER, 0, 1, &[8; 16], 200, &mut ev);
            let _ = pon.set_encryption(&mut hw, OWNER, 0, true, 200, &mut ev);
            let _ = pon.set_traffic(&mut hw, OWNER, 0, true, 200, &mut ev);
            let _ = pon.rx_encrypted(&mut hw, 0);
            // The owner dies.
            pon.tick(&mut hw, 5000, &mut ev);
            assert!(hw.dark() && !hw.light(), "hang {hang:?}");
            assert_eq!((hw.egress, hw.forward), (0, 0));
            assert!(!hw.routed_astray, "hang {hang:?}");
            assert_eq!(pon.tx_index(), None);
            assert!(!events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
            hw.accesses - start
        };
        let n = run(None);
        assert!(n >= 138);
        for k in 0..n {
            run(Some(k));
        }
    }

    #[test]
    fn light_is_only_possible_under_a_live_unlocked_armed_session() {
        let mut routed_total = 0;
        let mut refused = 0;
        for seed in 1..=40u64 {
            let (mut pon, mut hw) = listening(true);
            hw.has_tx_disable = seed % 2 == 0;
            hw.tx_disable = true;
            // On some boards the detector watches the laser: bursts inside
            // grants must not fire it.
            if seed % 3 == 0 {
                hw.board.detector = Watched::Laser;
            }
            let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut now = 0u64;
            let mut armed_runs = 0;
            let mut routed_runs = 0;
            for _ in 0..3000 {
                let mut ev = Events::new();
                now += (rng.next() % 300) as u64;
                random_command(&mut pon, &mut hw, &mut rng, now, &mut ev);
                hw.run_mpcp();
                pon.tick(&mut hw, now, &mut ev);
                let st = pon.status(&mut hw);
                if hw.light() {
                    assert!(st.session != 0 && st.unlocked && st.armed && st.laser);
                    armed_runs += 1;
                }
                if !st.armed {
                    assert!(hw.dark(), "seed {seed}");
                }
                if st.session == 0 {
                    assert!(hw.dark() && hw.egress == 0, "seed {seed}");
                }
                // The engine routes by itself to an index only while that
                // index is registered, routed, and has its user traffic
                // open under a session that may transmit.
                if hw.forward != 0 {
                    assert_eq!(hw.forward, 1, "seed {seed}");
                    assert!(
                        st.registered
                            && st.armed
                            && st.traffic & 1 != 0
                            && hw.egress & 1 != 0
                            && st.session != 0
                            && st.unlocked,
                        "seed {seed}"
                    );
                    routed_runs += 1;
                }
                assert!(hw.forward & !st.traffic == 0, "seed {seed}");
                assert!(!hw.routed_astray, "seed {seed}");
                assert!(!events(&ev).iter().any(|e| matches!(e, Event::Tripped(_))));
            }
            assert!(armed_runs > 0, "seed {seed} never armed");
            routed_total += routed_runs;
            // Whatever state it was left in: silence, then darkness.
            let mut ev = Events::new();
            pon.tick(&mut hw, now + 20_000, &mut ev);
            assert!(hw.dark() && !hw.light());
            assert!(!hw.routed_astray, "seed {seed}");
            refused += hw.engine_log.iter().filter(|w| !w.3).count();
        }
        // The property above was put to the test, with the engine
        // refusing a write now and then.
        assert!(routed_total > 0, "user traffic was never open");
        assert!(refused > 0, "the engine never refused a write");
    }

    #[test]
    fn nothing_is_armed_while_the_line_is_not_watched() {
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        hw.laser_alive = false;
        assert_eq!(pon.open(OWNER, 1000, Some(&MAC), 0), Ok(true));
        let denied = Err(Error::Denied(Denied::LaserWatch));
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 0, &mut ev), denied);
        assert_eq!(pon.laser(&mut hw, OWNER, true, 0, &mut ev), denied);
        assert_eq!(pon.set_traffic(&mut hw, OWNER, 0, true, 0, &mut ev), denied);
        assert!(hw.dark() && !hw.lit);
        // Once it runs.
        hw.laser_alive = true;
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 10, &mut ev), Ok(()));
        assert!(hw.lit);
    }

    #[test]
    fn a_watch_that_stops_takes_an_armed_port_dark() {
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.laser_alive = false;
        pon.tick(&mut hw, 200, &mut ev);
        assert!(events(&ev).contains(&Event::Dark(Reason::LaserWatch)));
        assert!(hw.dark() && !hw.light());
        let st = pon.status(&mut hw);
        assert!(st.up && !st.armed && st.tripped == 0 && st.session == OWNER);
        // Between two ticks too.
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.laser_alive = false;
        pon.laser_check(&mut hw, &mut ev);
        assert!(events(&ev).contains(&Event::Dark(Reason::LaserWatch)));
        assert!(hw.dark() && !hw.light());
        // Back, the same session arms again.
        hw.laser_alive = true;
        pon.tick(&mut hw, 300, &mut ev);
        assert_eq!(pon.arm(&mut hw, OWNER, 0, 300, &mut ev), Ok(()));
    }

    #[test]
    fn a_line_held_high_trips_an_armed_port() {
        // At the next tick.
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.line_held = true;
        pon.tick(&mut hw, 200, &mut ev);
        assert!(events(&ev).contains(&Event::Tripped(AUDIT_TX_DETECT)));
        assert!(hw.dark() && !hw.power && !hw.light());
        // At once, when the sampler says so.
        let (mut pon, mut hw) = registered();
        let mut ev = Events::new();
        hw.line_held = true;
        pon.laser_check(&mut hw, &mut ev);
        assert_eq!(events(&ev), [Event::Tripped(AUDIT_TX_DETECT)]);
        assert!(hw.dark() && !hw.power && !hw.light());
        let st = pon.status(&mut hw);
        assert!(!st.up && st.session == 0 && st.module == Module::Cut);
        // A command that could open something finds it too.
        let (mut pon, mut hw) = listening(true);
        let mut ev = Events::new();
        pon.open(OWNER, 1000, Some(&MAC), 0).unwrap();
        hw.line_held = true;
        assert_eq!(
            pon.arm(&mut hw, OWNER, 0, 0, &mut ev),
            Err(Error::Denied(Denied::Tripped))
        );
        assert_eq!(events(&ev), [Event::Tripped(AUDIT_TX_DETECT)]);
        assert!(hw.dark() && !hw.lit);
    }
}
