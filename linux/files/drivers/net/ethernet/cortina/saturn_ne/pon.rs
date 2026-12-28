// SPDX-License-Identifier: GPL-2.0-or-later

//! The PON port: hardware access for the EPON state machine, its periodic
//! work, and the control interface.
//!
//! The state machine itself, with the rules that keep the transmitter off,
//! is in `epon_core.rs`. This file gives it registers, pins and time, and
//! exposes it to user space as the generic netlink family `saturn-epon`
//! (`include/uapi/linux/saturn_epon.h`):
//!
//! - anyone may read the status and the counters;
//! - changing anything needs `CAP_NET_ADMIN` and a *session*, which belongs
//!   to the netlink socket that opened it. The owner must show up within the
//!   timeout it chose; when it does not, or when its socket is released, the
//!   port goes dark and what the session had set up is undone;
//! - every command and its outcome is logged, with the netlink port of the
//!   sender. Key material is never logged;
//! - what the OLT provisions on a registered link is passed on by its own
//!   commands: decryption keys, FEC, the thresholds of the REPORT frames,
//!   user traffic.
//!
//! One PON MAC exists per SoC, and its control state is created once: after
//! the transmitter was found open without cause, transmission stays locked
//! until the next boot.

use kernel::device::{self, property::FwNode};
use kernel::gpio;
use kernel::io::mem::DevresIoMem;
use kernel::io::Io;
use kernel::net::dev::Syscon;
use kernel::net::netlink::{
    self, Command, Family, MulticastGroup, Policy, ReleaseNotifier, ReleaseRegistration, Request,
};
use kernel::prelude::*;
use kernel::reboot;
use kernel::sync::aref::ARef;
use kernel::sync::atomic::{Atomic, Relaxed};
use kernel::sync::{new_mutex, new_spinlock_irq, Arc, Mutex, SetOnce, SpinLockIrq};
use kernel::time::{delay::fsleep, msecs_to_jiffies, Delta, Instant, Monotonic};
use kernel::workqueue::{self, impl_has_delayed_work, new_delayed_work, DelayedWork, WorkItem};
use kernel::ModuleMetadata;

use crate::engine::Engine;
use crate::epon_core::{
    self as core_, Config, Denied, Detector, Error as PonError, Event, Events, Hold, Hw,
    LaserWatch, Module, Pin as Line, Pon, Reason, Reg, Routes, Status, EPON_SIZE,
};
use crate::laser::LaserSampler;
use kernel::time::hrtimer::ArcHrTimerHandle;

// ---- User interface: commands, attributes ----

pub(crate) const CMD_GET_STATUS: u8 = 1;
pub(crate) const CMD_GET_STATS: u8 = 2;
pub(crate) const CMD_SESSION_OPEN: u8 = 3;
pub(crate) const CMD_KEEPALIVE: u8 = 4;
pub(crate) const CMD_SESSION_CLOSE: u8 = 5;
pub(crate) const CMD_SET_REGISTRATION: u8 = 6;
pub(crate) const CMD_SET_LASER: u8 = 7;
pub(crate) const CMD_SET_KEY: u8 = 8;
pub(crate) const CMD_SET_ENCRYPTION: u8 = 9;
pub(crate) const CMD_SET_TRAFFIC: u8 = 10;
pub(crate) const CMD_EVENT: u8 = 11;
pub(crate) const CMD_SET_FEC: u8 = 12;
pub(crate) const CMD_SET_REPORT_THRESHOLDS: u8 = 13;
pub(crate) const CMD_SET_DYING_GASP: u8 = 14;

const A_UP: usize = 1;
const A_LINK: usize = 2;
const A_SIGNAL: usize = 3;
const A_SERDES: usize = 4;
const A_AUDIT: usize = 5;
const A_TRIPPED: usize = 6;
const A_SESSION: usize = 7;
const A_UNLOCKED: usize = 8;
const A_ARMED: usize = 9;
const A_LASER: usize = 10;
const A_REGISTERED: usize = 11;
const A_LLID: usize = 12;
const A_OLT_MAC: usize = 13;
const A_ENCRYPTED: usize = 14;
const A_TRAFFIC: usize = 15;
const A_TX_BUILT: usize = 16;
const A_TX_ALLOWED: usize = 17;
const A_TIMEOUT_MS: usize = 18;
const A_UNLOCK_MAC: usize = 19;
const A_INDEX: usize = 20;
const A_ENABLE: usize = 21;
const A_KEY_NUMBER: usize = 22;
const A_KEY: usize = 23;
const A_EVENT: usize = 24;
const A_REASON: usize = 25;
const A_STATS: usize = 26;
const A_BOARD_GATES: usize = 27;
const A_MODULE: usize = 28;
const A_DETECTOR: usize = 29;
const A_FEC_UP: usize = 30;
const A_FEC_DOWN: usize = 31;
const A_THRESHOLDS: usize = 32;
const A_UP_QUEUES: usize = 33;
const A_DYING_GASP: usize = 34;

/// The longest dying gasp frame, without its FCS.
pub(crate) const GASP_MAX: usize = 64;

static POLICY: [Policy; 35] = [
    Policy::unused(),
    Policy::u8(),
    Policy::u8(),
    Policy::u8(),
    Policy::u32(),
    Policy::u32(),
    Policy::u32(),
    Policy::u32(),
    Policy::u8(),
    Policy::u8(),
    Policy::u8(),
    Policy::u8(),
    Policy::u16(),
    Policy::binary(6),
    Policy::u32(),
    Policy::u32(),
    Policy::u8(),
    Policy::u8(),
    Policy::u32(),
    Policy::binary(6),
    Policy::u8(),
    Policy::u8(),
    Policy::u8(),
    Policy::binary(16),
    Policy::u8(),
    Policy::u8(),
    Policy::binary(4 * STATS as u16),
    Policy::u32(),
    Policy::u8(),
    Policy::u8(),
    Policy::u8(),
    Policy::u8(),
    Policy::binary(2 * core_::REPORT_QUEUE_SET_MAX as u16),
    Policy::u8(),
    Policy::binary(GASP_MAX as u16),
];

static COMMANDS: [Command; 13] = [
    Command::new::<Ctl>(CMD_GET_STATUS, false),
    Command::new::<Ctl>(CMD_GET_STATS, false),
    Command::new::<Ctl>(CMD_SESSION_OPEN, true),
    Command::new::<Ctl>(CMD_KEEPALIVE, true),
    Command::new::<Ctl>(CMD_SESSION_CLOSE, true),
    Command::new::<Ctl>(CMD_SET_REGISTRATION, true),
    Command::new::<Ctl>(CMD_SET_LASER, true),
    Command::new::<Ctl>(CMD_SET_KEY, true),
    Command::new::<Ctl>(CMD_SET_ENCRYPTION, true),
    Command::new::<Ctl>(CMD_SET_TRAFFIC, true),
    Command::new::<Ctl>(CMD_SET_FEC, true),
    Command::new::<Ctl>(CMD_SET_REPORT_THRESHOLDS, true),
    Command::new::<Ctl>(CMD_SET_DYING_GASP, true),
];

static GROUPS: [MulticastGroup; 1] = [MulticastGroup::const_new(c"events")];

static FAMILY: Family = Family::const_new_with_commands(
    &<crate::LocalModule as ModuleMetadata>::THIS_MODULE,
    b"saturn-epon\0",
    2,
    &GROUPS,
    &COMMANDS,
    &POLICY,
);

static RELEASE: ReleaseNotifier = ReleaseNotifier::const_new::<Ctl>();

static REBOOT: reboot::Notifier = reboot::Notifier::const_new::<Ctl>();

/// The control state of the PON MAC of the SoC.
static CTL: SetOnce<Arc<Ctl>> = SetOnce::new();

/// The control state of the PON, once it was taken.
#[cfg(CONFIG_CORTINA_SATURN_NE_FAULTS)]
pub(crate) fn ctl() -> Option<&'static Arc<Ctl>> {
    CTL.as_ref()
}

// Events.
const EV_LINK_DOWN: u8 = 0;
const EV_LINK_UP: u8 = 1;
const EV_REGISTERED: u8 = 2;
const EV_DEREGISTERED: u8 = 3;
const EV_DARK: u8 = 4;
const EV_TRIPPED: u8 = 5;

/// Words of the statistics blob, in order.
const STATS: usize = 29;

/// Period of the housekeeping work.
const TICK_MS: u32 = 100;

/// No LLID index may transmit.
const NO_TX: u32 = u32::MAX;

// ---- Hardware ----

/// Registers and lines of the PON MAC.
pub(crate) struct PonHw {
    io: DevresIoMem<EPON_SIZE>,
    soc: Syscon,
    tx_disable: Option<gpio::Output>,
    power: Option<gpio::Output>,
    ne: Arc<Engine>,
    /// The last write to a switch of the engine read back as asked.
    engine_ok: bool,
    /// The sampler of the transmit-detect line. Without one, nothing is
    /// watched and nothing can be armed.
    laser: Option<Arc<LaserSampler>>,
}

impl Hw for PonHw {
    fn rd(&mut self, reg: Reg) -> u32 {
        match reg {
            // A register that would not answer is not touched: it would
            // stop the bus. It reads as zero, like a block that is gone
            // (the device is being unbound and its gates were closed first).
            Reg::Epon(off) => {
                if !core_::reachable(self, off, false) {
                    return 0;
                }
                self.io
                    .try_access()
                    .and_then(|g| (*g).try_read32(off as usize).ok())
                    .unwrap_or(0)
            }
            Reg::Soc(off) => self.soc.read(off).unwrap_or(0),
        }
    }

    fn wr(&mut self, reg: Reg, value: u32) {
        match reg {
            Reg::Epon(off) => {
                if !core_::reachable(self, off, true) {
                    return;
                }
                if let Some(g) = self.io.try_access() {
                    let _ = (*g).try_write32(value, off as usize);
                }
            }
            Reg::Soc(off) => {
                let _ = self.soc.write(off, value);
            }
        }
    }

    fn sleep_ms(&mut self, ms: u32) {
        fsleep(Delta::from_millis(ms.into()));
    }

    fn pin(&mut self, pin: Line, asserted: bool) -> bool {
        let line = match pin {
            Line::TxDisable => &self.tx_disable,
            Line::ModulePower => &self.power,
        };
        match line {
            Some(l) => {
                l.set(asserted);
                true
            }
            None => false,
        }
    }

    fn egress(&mut self, index: u8, open: bool) -> bool {
        let r = self.ne.set_pon_egress(index.into(), open);
        self.engine_result("route", index, open, r)
    }

    fn forward(&mut self, index: u8, open: bool) -> bool {
        let r = self.ne.set_pon_forward(index.into(), open);
        self.engine_result("switch of the routed frames", index, open, r)
    }

    fn routes(&mut self) -> Option<Routes> {
        self.ne.pon_tables().ok().map(|t| t.routes())
    }

    fn laser_watch(&mut self) -> LaserWatch {
        self.laser.as_ref().map_or(LaserWatch::default(), |l| l.report())
    }
}

impl PonHw {
    /// What a switch of the engine that does not read back as asked means
    /// is for the state machine to decide; the log only tells it, once
    /// until the engine reads back as asked again: a port that stays down
    /// tries again at every tick.
    fn engine_result(&mut self, what: &str, index: u8, open: bool, r: Result) -> bool {
        match r {
            Ok(()) => {
                if !self.engine_ok {
                    pr_info!("pon: the switches of the forwarding engine read back as asked again\n");
                    self.engine_ok = true;
                }
                true
            }
            Err(e) => {
                if self.engine_ok {
                    pr_err!(
                        "pon: {} of LLID index {} does not read back {} ({:?})\n",
                        what,
                        index,
                        if open { "open" } else { "closed" },
                        e
                    );
                    self.engine_ok = false;
                }
                false
            }
        }
    }

    /// Takes the registers and the lines of the PON, and closes what can be
    /// closed at once: whatever the rest of the probe decides, including
    /// giving up, the transmitter is gated, the module has no supply and the
    /// serdes is held in reset.
    pub(crate) fn take(
        node: &FwNode,
        io: DevresIoMem<EPON_SIZE>,
        soc: Syscon,
        ne: Arc<Engine>,
    ) -> Result<Self> {
        // Both lines are taken in their safe state: transmitter disabled,
        // module without supply.
        let tx_disable = gpio::Output::get_optional(node, c"tx-disable", true, c"pon-tx-disable");
        let power = gpio::Output::get_optional(node, c"module-power", false, c"pon-power");
        let mut hw = PonHw {
            io,
            soc,
            tx_disable: None,
            power: None,
            ne,
            engine_ok: true,
            laser: None,
        };
        // A line that is described but cannot be had is an error, after
        // the registers have been dealt with.
        hw.tx_disable = match tx_disable {
            Ok(l) => l,
            Err(e) => {
                core_::quiesce(&mut hw);
                return Err(e);
            }
        };
        hw.power = match power {
            Ok(l) => l,
            Err(e) => {
                core_::quiesce(&mut hw);
                return Err(e);
            }
        };
        core_::quiesce(&mut hw);
        Ok(hw)
    }

    /// Gives the port the sampler of its transmit-detect line.
    pub(crate) fn set_laser(&mut self, laser: Arc<LaserSampler>) {
        self.laser = Some(laser);
    }
}

struct Inner {
    pon: Pon,
    hw: PonHw,
}

/// The PON MAC and everything that may touch it.
#[pin_data]
pub(crate) struct Ctl {
    dev: ARef<device::Device>,
    start: Instant<Monotonic>,
    tx_built: bool,
    tx_allowed: bool,
    #[pin]
    inner: Mutex<Inner>,
    /// LLID index whose frames may be handed to the MAC, or [`NO_TX`].
    tx_index: Atomic<u32>,
    /// Whether the user traffic of that index is open.
    tx_user: Atomic<u32>,
    /// The receiver is synchronised.
    link: Atomic<u32>,
    stopped: Atomic<u32>,
    #[pin]
    work: DelayedWork<Ctl>,
    /// The frame to send when the supply fails, taken in interrupt context.
    #[pin]
    gasp: SpinLockIrq<Gasp>,
}

/// A dying gasp frame and the session it belongs to; `len` 0: none.
struct Gasp {
    owner: u32,
    index: u8,
    len: usize,
    frame: [u8; GASP_MAX],
}

/// Destination of the slow protocols, EtherType and OAM subtype.
const SLOW_PROTOCOLS: [u8; 6] = [0x01, 0x80, 0xc2, 0x00, 0x00, 0x02];
const OAM_ETHERTYPE_SUBTYPE: [u8; 3] = [0x88, 0x09, 0x03];
/// Ethernet header, subtype, flags and code of an OAMPDU.
const OAMPDU_MIN: usize = 18;

/// Whether `frame` is an OAMPDU that a dying gasp may be.
fn gasp_valid(frame: &[u8]) -> bool {
    (OAMPDU_MIN..=GASP_MAX).contains(&frame.len())
        && frame[..6] == SLOW_PROTOCOLS
        && frame[12..15] == OAM_ETHERTYPE_SUBTYPE
}

impl_has_delayed_work! {
    impl HasDelayedWork<Self> for Ctl { self.work }
}

impl WorkItem for Ctl {
    type Pointer = Arc<Ctl>;

    fn run(this: Arc<Ctl>) {
        this.tick();
        if this.stopped.load(Relaxed) == 0 {
            let _ = workqueue::system_dfl().enqueue_delayed(this, msecs_to_jiffies(TICK_MS));
        }
    }
}

/// Keeps the control interface registered. Dropping it takes the interface
/// away, then closes the port for good.
pub(crate) struct PonControl {
    /// Stops the sampler of the transmit-detect line when dropped; after
    /// the port is closed by `drop`.
    _laser_timer: Option<ArcHrTimerHandle<LaserSampler>>,
    laser: Option<Arc<LaserSampler>>,
    ctl: Arc<Ctl>,
    _reboot: reboot::Registration,
    _release: ReleaseRegistration,
    _family: netlink::Registration,
}

impl Drop for PonControl {
    fn drop(&mut self) {
        self.ctl.shutdown();
    }
}

impl PonControl {
    pub(crate) fn ctl(&self) -> &Arc<Ctl> {
        &self.ctl
    }

    pub(crate) fn laser(&self) -> Option<&Arc<LaserSampler>> {
        self.laser.as_ref()
    }
}

/// The sampler of the transmit-detect line saw something: the state
/// machine acts on it now.
pub(crate) fn laser_check() {
    if let Some(ctl) = CTL.as_ref() {
        ctl.laser_check();
    }
}

impl Ctl {
    /// Takes the PON MAC: closes its transmit gates, brings the receiver up
    /// and registers the control interface. The interface is registered
    /// even when the receiver could not be brought up, so that the reason
    /// can be read.
    pub(crate) fn start(
        dev: &device::Device,
        mut hw: PonHw,
        config: Config,
        profile: KVec<u32>,
    ) -> Result<(PonControl, bool)> {
        let has_tx_disable = hw.tx_disable.is_some();
        let tx_allowed = config.tx_allowed;
        let laser = hw.laser.clone();
        let mut pon = Pon::new(config);

        let up = pon.bring_up(&mut hw, &profile);
        let st = pon.status(&mut hw);
        match up {
            Ok(()) => {
                let (held, board) = core_::gate_counts();
                dev_info!(
                    dev,
                    "pon: receive only, transmitter gated: {} gates hold the transmit path off inside the SoC and read back closed\n",
                    held
                );
                dev_warn!(
                    dev,
                    "pon: {} more gates only release an output or drive a pin: what they do to the optical module depends on the board, was not measured, and is not counted\n",
                    board
                );
                dev_info!(
                    dev,
                    "pon: tx-disable line: {}, laser detector: {}, serdes settings: {}\n",
                    if has_tx_disable { "held" } else { "none" },
                    match st.detector {
                        Detector::Off => "not used",
                        Detector::Unusable => "fires without module supply, not used",
                        Detector::Watching => "watching",
                    },
                    profile.len() / 2
                );
            }
            Err(PonError::Gate(bad)) => {
                log_audit(dev, bad, "does not close");
                dev_err!(dev, "pon: left down\n");
            }
            Err(PonError::Profile(offset)) => dev_err!(
                dev,
                "pon: serdes setting at offset {:#x} refused: a list may only hold analog registers and bits that have a role there, without test, override or forcing bits, and may not change the burst-enable output; left down\n",
                offset
            ),
            Err(e) => dev_err!(dev, "pon: bring-up failed ({:?}), left dark\n", e),
        }
        match st.module {
            Module::On => dev_info!(dev, "pon: module supply on\n"),
            Module::HeldOff if up.is_ok() => dev_warn!(
                dev,
                "pon: module supply held off, nothing will be received: the device tree does not state that the module is dark while the outputs of the SoC are released (cortina,pon-dark-when-released)\n"
            ),
            Module::HeldOff | Module::Cut => dev_info!(dev, "pon: module supply off\n"),
            Module::NoLine => dev_warn!(
                dev,
                "pon: no module supply line: the module may be powered whatever this driver does\n"
            ),
        }

        let ctl = Arc::pin_init(
            try_pin_init!(Ctl {
                dev: dev.into(),
                start: Instant::now(),
                tx_built: cfg!(CONFIG_CORTINA_SATURN_EPON_TX),
                tx_allowed,
                inner <- new_mutex!(Inner { pon, hw }),
                tx_index: Atomic::new(NO_TX),
                tx_user: Atomic::new(0),
                link: Atomic::new(0),
                stopped: Atomic::new(0),
                work <- new_delayed_work!("saturn_ne::pon"),
                gasp <- new_spinlock_irq!(Gasp {
                    owner: 0,
                    index: 0,
                    len: 0,
                    frame: [0; GASP_MAX],
                }),
            }),
            GFP_KERNEL,
        )?;
        if !CTL.populate(ctl.clone()) {
            dev_err!(dev, "pon: already taken once since boot\n");
            return Err(EBUSY);
        }
        // The line is sampled before anybody can ask for anything.
        let laser_timer = laser.as_ref().and_then(|l| l.start_sampling());
        let family = FAMILY.register()?;
        let release = RELEASE.register()?;
        let reboot = REBOOT.register()?;
        let _ = workqueue::system_dfl().enqueue_delayed(ctl.clone(), msecs_to_jiffies(TICK_MS));
        match &laser {
            Some(l) if l.is_on() => dev_info!(
                dev,
                "pon: laser watch: transmit-detect line sampled about every millisecond, the port trips when it stays high {} ms\n",
                l.limit_ms()
            ),
            _ => dev_warn!(
                dev,
                "pon: laser watch off: the transmit-detect line is not sampled, transmission cannot be armed\n"
            ),
        }
        Ok((
            PonControl {
                _laser_timer: laser_timer,
                laser,
                ctl,
                _reboot: reboot,
                _release: release,
                _family: family,
            },
            up.is_ok(),
        ))
    }

    /// Closes the port for good: the driver is unbound, or the machine is
    /// going down.
    fn shutdown(&self) {
        self.stopped.store(1, Relaxed);
        let mut ev = Events::new();
        {
            let mut g = self.inner.lock();
            let Inner { pon, hw } = &mut *g;
            pon.shutdown(hw, &mut ev);
            if let Some(l) = &hw.laser {
                l.stop();
            }
            self.refresh(pon);
        }
        self.publish(&ev);
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// What the sampler of the transmit-detect line reported, acted on
    /// between two ticks.
    fn laser_check(&self) {
        let mut ev = Events::new();
        {
            let mut g = self.inner.lock();
            let Inner { pon, hw } = &mut *g;
            pon.laser_check(hw, &mut ev);
            self.refresh(pon);
        }
        self.publish(&ev);
    }

    /// Publishes what the atomic context needs to know.
    fn refresh(&self, pon: &Pon) {
        let index = pon.tx_index();
        // The switch of the user traffic first when it closes, last when
        // it opens: it is never seen open beside an index it is not of.
        let user = index.is_some_and(|i| pon.user_traffic(i));
        if !user {
            self.tx_user.store(0, Relaxed);
        }
        self.tx_index.store(index.map_or(NO_TX, u32::from), Relaxed);
        if user {
            self.tx_user.store(1, Relaxed);
        }
        // The dying gasp of a session lives as long as the session.
        let mut g = self.gasp.lock();
        if g.len != 0 && pon.session_owner() != Some(g.owner) {
            g.len = 0;
        }
    }

    /// Copies the dying gasp frame of LLID index `index` into `out`, and
    /// returns its length, 0 when there is none. Interrupt context.
    pub(crate) fn dying_gasp(&self, index: u32, out: &mut [u8; GASP_MAX]) -> usize {
        let g = self.gasp.lock();
        if g.len == 0 || u32::from(g.index) != index {
            return 0;
        }
        out[..g.len].copy_from_slice(&g.frame[..g.len]);
        g.len
    }

    /// Gives the unit its station address, that of the network device of
    /// the link.
    pub(crate) fn set_station(&self, mac: &[u8; 6]) -> Result {
        let mut g = self.inner.lock();
        let Inner { pon, hw } = &mut *g;
        pon.set_station(hw, mac).map_err(errno)
    }

    /// The LLID index whose frames may be transmitted, if any.
    pub(crate) fn tx_index(&self) -> Option<u32> {
        match self.tx_index.load(Relaxed) {
            NO_TX => None,
            i => Some(i),
        }
    }

    /// Whether the receiver of the PON may have light: a signal, or a
    /// serdes that cannot tell. For what only a port without fibre may do.
    #[cfg(CONFIG_CORTINA_SATURN_NE_FAULTS)]
    pub(crate) fn signal(&self) -> bool {
        let mut g = self.inner.lock();
        let Inner { pon, hw } = &mut *g;
        let st = pon.status(hw);
        // A status word that cannot be read says signal.
        st.signal || st.link
    }

    /// Whether frames other than the OAM of the link may be transmitted.
    pub(crate) fn tx_user(&self) -> bool {
        self.tx_user.load(Relaxed) != 0
    }

    pub(crate) fn link(&self) -> bool {
        self.link.load(Relaxed) != 0
    }

    fn tick(&self) {
        let mut ev = Events::new();
        {
            let mut g = self.inner.lock();
            let Inner { pon, hw } = &mut *g;
            pon.tick(hw, self.now(), &mut ev);
            self.refresh(pon);
        }
        self.publish(&ev);
    }

    /// Logs events and sends them to the listeners of the family.
    fn publish(&self, ev: &Events) {
        for e in ev.iter() {
            let (code, index, llid, reason) = match e {
                Event::Link(up) => {
                    self.link.store(up.into(), Relaxed);
                    dev_info!(self.dev, "pon: link {}\n", if up { "up" } else { "down" });
                    (if up { EV_LINK_UP } else { EV_LINK_DOWN }, 0, 0, 0)
                }
                Event::Registered { index, llid } => {
                    dev_warn!(self.dev, "pon: LLID index {} registered\n", index);
                    (EV_REGISTERED, index, llid, 0)
                }
                Event::Deregistered { index, loss } => {
                    let mut causes = [""; 4];
                    for (slot, cause) in causes.iter_mut().zip(loss.causes()) {
                        *slot = cause;
                    }
                    dev_warn!(
                        self.dev,
                        "pon: LLID index {} deregistered{}: MPCP status {:#x}{}{}{}{}, signal {}, synchronised {}\n",
                        index,
                        if loss.remote() { " by the OLT" } else { "" },
                        loss.status,
                        causes[0],
                        causes[1],
                        causes[2],
                        causes[3],
                        loss.signal,
                        loss.sync
                    );
                    (EV_DEREGISTERED, index, 0, loss.remote().into())
                }
                Event::UnknownMpcp(frames) => {
                    dev_warn!(
                        self.dev,
                        "pon: {} MPCP frame(s) with an unknown opcode received from the OLT\n",
                        frames
                    );
                    continue;
                }
                Event::Dark(reason) => {
                    dev_warn!(self.dev, "pon: transmitter gated: {:?}\n", reason);
                    (EV_DARK, 0, 0, reason_code(reason))
                }
                Event::Tripped(audit) => {
                    log_audit(&self.dev, audit, "open without cause");
                    dev_crit!(
                        self.dev,
                        "pon: tripped (audit {:#x}): port down, module supply cut, transmission locked\n",
                        audit
                    );
                    self.link.store(0, Relaxed);
                    (EV_TRIPPED, 0, 0, 0)
                }
            };
            let _ = self.notify(code, index, llid, reason, e);
        }
    }

    fn notify(&self, code: u8, index: u8, llid: u16, reason: u8, e: Event) -> Result {
        if !FAMILY.has_listeners(0) {
            return Ok(());
        }
        let skb = netlink::NetlinkSkBuff::new(netlink::GENLMSG_DEFAULT_SIZE, GFP_KERNEL)?;
        let mut msg = skb.genlmsg_put(0, 0, &FAMILY, CMD_EVENT)?;
        msg.put_u8(A_EVENT as _, code)?;
        msg.put_u8(A_INDEX as _, index)?;
        msg.put_u16(A_LLID as _, llid)?;
        msg.put_u8(A_REASON as _, reason)?;
        if let Event::Tripped(audit) = e {
            msg.put_u32(A_TRIPPED as _, audit)?;
        }
        msg.multicast(&FAMILY, 0, 0, GFP_KERNEL)
    }

    fn command(&self, req: &Request<'_>) -> Result {
        let owner = req.portid();
        let now = self.now();
        let cmd = req.cmd();
        let index = req.u8(A_INDEX).unwrap_or(0);
        let enable = req.u8(A_ENABLE).unwrap_or(0) != 0;
        let fec_up = req.u8(A_FEC_UP).map(|v| v != 0);
        let fec_down = req.u8(A_FEC_DOWN).map(|v| v != 0);
        let mut ev = Events::new();

        let mut g = self.inner.lock();
        let Inner { pon, hw } = &mut *g;
        let result = match cmd {
            CMD_GET_STATUS => {
                let st = pon.status(hw);
                drop(g);
                return self.send_status(req, &st);
            }
            CMD_GET_STATS => {
                let stats = read_stats(pon, hw);
                drop(g);
                return send_stats(req, &stats);
            }
            CMD_SESSION_OPEN => {
                let timeout = req.u32(A_TIMEOUT_MS).unwrap_or(core_::TIMEOUT_DEFAULT_MS);
                let unlock: Option<[u8; 6]> = match req.bytes(A_UNLOCK_MAC) {
                    None => None,
                    Some(b) => Some(b.try_into().map_err(|_| EINVAL)?),
                };
                pon.open(owner, timeout, unlock.as_ref(), now).map(|_| ())
            }
            CMD_KEEPALIVE => pon.keepalive(hw, owner, now, &mut ev),
            CMD_SESSION_CLOSE => pon.close(hw, owner, &mut ev),
            CMD_SET_REGISTRATION if enable => pon.arm(hw, owner, index, now, &mut ev),
            CMD_SET_REGISTRATION => pon.disarm(hw, owner, now, &mut ev),
            CMD_SET_LASER => pon.laser(hw, owner, enable, now, &mut ev),
            CMD_SET_KEY => {
                let slot = req.u8(A_KEY_NUMBER).ok_or(EINVAL)?;
                let key: [u8; 16] = req
                    .bytes(A_KEY)
                    .ok_or(EINVAL)?
                    .try_into()
                    .map_err(|_| EINVAL)?;
                pon.set_key(hw, owner, index, slot, &key, now, &mut ev)
            }
            CMD_SET_ENCRYPTION => pon.set_encryption(hw, owner, index, enable, now, &mut ev),
            CMD_SET_TRAFFIC => pon.set_traffic(hw, owner, index, enable, now, &mut ev),
            CMD_SET_FEC => pon.set_fec(hw, owner, fec_up, fec_down, now, &mut ev),
            CMD_SET_DYING_GASP => {
                let frame = req.bytes(A_DYING_GASP);
                if frame.is_some_and(|f| !gasp_valid(f)) {
                    return Err(EINVAL);
                }
                pon.keepalive(hw, owner, now, &mut ev).map(|()| {
                    let mut g = self.gasp.lock();
                    g.len = 0;
                    if let Some(f) = frame {
                        g.frame[..f.len()].copy_from_slice(f);
                        g.owner = owner;
                        g.index = index;
                        g.len = f.len();
                    }
                })
            }
            CMD_SET_REPORT_THRESHOLDS => {
                // One 16-bit word per queue set, native byte order.
                let bytes = req.bytes(A_THRESHOLDS).ok_or(EINVAL)?;
                if bytes.len() % 2 != 0 || bytes.len() > 2 * core_::REPORT_QUEUE_SET_MAX {
                    return Err(EINVAL);
                }
                let mut words = [0u16; core_::REPORT_QUEUE_SET_MAX];
                for (w, b) in words.iter_mut().zip(bytes.chunks_exact(2)) {
                    *w = u16::from_ne_bytes([b[0], b[1]]);
                }
                let thresholds = &words[..bytes.len() / 2];
                pon.set_report_thresholds(hw, owner, index, thresholds, now, &mut ev)
            }
            _ => return Err(EOPNOTSUPP),
        };
        self.refresh(pon);
        drop(g);

        // For the journal, the encoder of a FEC command stands for its flag.
        let enable = if cmd == CMD_SET_FEC {
            fec_up == Some(true)
        } else {
            enable
        };
        let enable = if cmd == CMD_SET_DYING_GASP {
            req.flag(A_DYING_GASP)
        } else {
            enable
        };
        self.journal(cmd, owner, index, enable, req.flag(A_UNLOCK_MAC), &result);
        self.publish(&ev);
        result.map_err(errno)
    }

    /// One line per command: who asked for what, and what came of it.
    fn journal(
        &self,
        cmd: u8,
        owner: u32,
        index: u8,
        enable: bool,
        unlock: bool,
        result: &core::result::Result<(), PonError>,
    ) {
        let name = match cmd {
            CMD_SESSION_OPEN if unlock => "open a session with the transmit unlock",
            CMD_SESSION_OPEN => "open a session",
            CMD_KEEPALIVE => "keep-alive",
            CMD_SESSION_CLOSE => "close its session",
            CMD_SET_REGISTRATION if enable => "arm registration",
            CMD_SET_REGISTRATION => "disarm registration",
            CMD_SET_LASER if enable => "release the transmitter",
            CMD_SET_LASER => "hold the transmitter off",
            CMD_SET_KEY => "load a key",
            CMD_SET_ENCRYPTION if enable => "enable decryption",
            CMD_SET_ENCRYPTION => "disable decryption",
            CMD_SET_TRAFFIC if enable => "open user traffic",
            CMD_SET_TRAFFIC => "close user traffic",
            CMD_SET_FEC if enable => "set FEC, upstream encoder on",
            CMD_SET_FEC => "set FEC, upstream encoder off or unchanged",
            CMD_SET_REPORT_THRESHOLDS => "set the thresholds of the REPORT frames",
            CMD_SET_DYING_GASP if enable => "set the dying gasp frame",
            CMD_SET_DYING_GASP => "clear the dying gasp frame",
            _ => "?",
        };
        // Whatever can lead to a transmission is logged loudly, granted or
        // not; the keep-alive only when it fails.
        let opens = matches!(
            cmd,
            CMD_SET_REGISTRATION | CMD_SET_LASER | CMD_SET_TRAFFIC
        ) && enable
            || unlock;
        match result {
            Ok(()) if cmd == CMD_KEEPALIVE => {}
            Ok(()) if opens => dev_warn!(
                self.dev,
                "pon: port {}: {} (LLID index {}): GRANTED\n",
                owner,
                name,
                index
            ),
            Ok(()) => dev_info!(
                self.dev,
                "pon: port {}: {} (LLID index {})\n",
                owner,
                name,
                index
            ),
            Err(e) => dev_warn!(
                self.dev,
                "pon: port {}: {} (LLID index {}): refused, {:?}\n",
                owner,
                name,
                index,
                e
            ),
        }
    }

    fn send_status(&self, req: &Request<'_>, st: &Status) -> Result {
        let mut msg = req.answer(&FAMILY, netlink::GENLMSG_DEFAULT_SIZE)?;
        msg.put_u8(A_UP as _, st.up.into())?;
        msg.put_u8(A_LINK as _, st.link.into())?;
        msg.put_u8(A_SIGNAL as _, st.signal.into())?;
        msg.put_u32(A_SERDES as _, st.serdes)?;
        msg.put_u32(A_AUDIT as _, st.audit)?;
        msg.put_u32(A_TRIPPED as _, st.tripped)?;
        msg.put_u32(A_SESSION as _, st.session)?;
        msg.put_u8(A_UNLOCKED as _, st.unlocked.into())?;
        msg.put_u8(A_ARMED as _, st.armed.into())?;
        msg.put_u8(A_LASER as _, st.laser.into())?;
        msg.put_u8(A_REGISTERED as _, st.registered.into())?;
        msg.put_u16(A_LLID as _, st.llid)?;
        msg.put_bytes(A_OLT_MAC as _, &st.olt)?;
        msg.put_u32(A_ENCRYPTED as _, st.encrypted)?;
        msg.put_u32(A_TRAFFIC as _, st.traffic)?;
        msg.put_u8(A_TX_BUILT as _, self.tx_built.into())?;
        msg.put_u8(A_TX_ALLOWED as _, self.tx_allowed.into())?;
        msg.put_u32(A_BOARD_GATES as _, core_::board_gates())?;
        msg.put_u8(
            A_MODULE as _,
            match st.module {
                Module::NoLine => 0,
                Module::HeldOff => 1,
                Module::On => 2,
                Module::Cut => 3,
            },
        )?;
        msg.put_u8(
            A_DETECTOR as _,
            match st.detector {
                Detector::Off => 0,
                Detector::Unusable => 1,
                Detector::Watching => 2,
            },
        )?;
        msg.put_u8(A_FEC_UP as _, st.fec_up.into())?;
        msg.put_u8(A_FEC_DOWN as _, st.fec_down.into())?;
        msg.put_u8(A_UP_QUEUES as _, core_::UPSTREAM_QUEUES)?;
        msg.reply(req)
    }
}

impl netlink::Handler for Ctl {
    fn doit(req: &Request<'_>) -> Result {
        CTL.as_ref().ok_or(ENODEV)?.command(req)
    }
}

impl reboot::Handler for Ctl {
    fn going_down() {
        if let Some(ctl) = CTL.as_ref() {
            ctl.shutdown();
        }
    }
}

impl netlink::Released for Ctl {
    fn released(portid: u32) {
        let Some(ctl) = CTL.as_ref() else {
            return;
        };
        let mut ev = Events::new();
        {
            let mut g = ctl.inner.lock();
            let Inner { pon, hw } = &mut *g;
            pon.owner_gone(hw, portid, &mut ev);
            ctl.refresh(pon);
        }
        ctl.publish(&ev);
    }
}

/// Names what an audit word holds, one line per cause.
fn log_audit(dev: &device::Device, audit: u32, what: &str) {
    for (n, g) in core_::GATES.iter().enumerate() {
        if audit & (1 << n) != 0 {
            dev_crit!(
                dev,
                "pon: transmit gate \"{}\" {}{}\n",
                g.name,
                what,
                match g.hold {
                    Hold::Logic => "",
                    Hold::Pin => " (a pin that may not reach the module)",
                    Hold::Released => " (an output enable)",
                }
            );
        }
    }
    if audit & core_::AUDIT_ENGINE != 0 {
        dev_crit!(
            dev,
            "pon: the forwarding engine routes to the PON otherwise than the port allows, or cannot be read back\n"
        );
    }
    for (bit, text) in [
        (core_::AUDIT_TX_COUNTER, "the MAC counted an MPCP frame sent"),
        (core_::AUDIT_REGISTERED, "the MAC registered"),
        (core_::AUDIT_BURST_COUNTER, "the upstream controller built a burst"),
        (core_::AUDIT_MPCP_TX, "the MPCP engine sent a frame"),
        (core_::AUDIT_LASER_STUCK, "the detector of the SoC saw the laser stay on"),
    ] {
        if audit & bit != 0 {
            dev_crit!(dev, "pon: {} while gated\n", text);
        }
    }
    if audit & core_::AUDIT_TX_DETECT != 0 {
        dev_crit!(
            dev,
            "pon: the transmit-detect line of the optical module stayed high longer than a burst may last\n"
        );
    }
}

fn reason_code(reason: Reason) -> u8 {
    match reason {
        Reason::Closed => 0,
        Reason::DeadMan => 1,
        Reason::OwnerGone => 2,
        Reason::Deregistered => 3,
        Reason::Shutdown => 4,
        Reason::LaserWatch => 5,
    }
}

fn errno(e: PonError) -> Error {
    match e {
        PonError::Timeout(_) | PonError::Gate(_) => EIO,
        PonError::Denied(Denied::NotBuilt) => EOPNOTSUPP,
        PonError::Denied(Denied::Board) => EACCES,
        PonError::Denied(Denied::NoSession) => ENOTCONN,
        PonError::Denied(Denied::NotOwner) | PonError::Busy => EBUSY,
        PonError::Denied(Denied::Locked) => EPERM,
        PonError::Denied(Denied::WrongUnit) => EADDRNOTAVAIL,
        PonError::Denied(Denied::Tripped) => ESHUTDOWN,
        PonError::Denied(Denied::LaserWatch) => EHOSTDOWN,
        PonError::Invalid | PonError::Profile(_) => EINVAL,
        PonError::NoLink => ENETDOWN,
        PonError::State => EPROTO,
        PonError::Engine => EIO,
    }
}

/// The counters, in the order of the statistics blob.
fn read_stats(pon: &mut Pon, hw: &mut PonHw) -> [u32; STATS] {
    let mut s = [0; STATS];
    let direct = [
        core_::PSDS_STATUS,
        core_::GLB_STATUS,
        core_::XGPCS_LINK_STATUS,
        core_::MPCP_LOCAL_TIME,
        core_::MPCP_RX_PKTS,
        core_::XMAC_CTRL_FRAMES_RX,
        core_::XMAC_CTRL_FRAMES_TX,
        core_::PDC_GOOD_PKTS,
        core_::PDC_ERROR_PKTS,
        core_::XGPCS_FEC_GOOD,
        core_::XGPCS_FEC_ERR,
        core_::XGPCS_FEC_CORR,
        core_::XGPCS_FEC_UNCORR,
    ];
    // The transmit counters the watch reads are read through it: a read
    // behind its back would hide from it what they counted.
    let tx = pon.tx_counters(hw);
    // Those that restart when read are totals the port keeps.
    let (rx, rx_encrypted) = pon.rx_counters(hw);
    for (n, off) in direct.into_iter().enumerate() {
        s[n] = if off == core_::XMAC_CTRL_FRAMES_TX {
            tx[0]
        } else if let Some(i) = core_::RX_RESTARTING.iter().position(|r| *r == off) {
            rx[i]
        } else {
            hw.rd(Reg::Epon(off))
        };
    }
    let mut n = direct.len();
    for (tx, index) in [
        (false, core_::MIB_PORT_INDEX),
        (true, core_::MIB_PORT_INDEX),
        (false, 0),
        (true, 0),
    ] {
        for counter in 0..2 {
            s[n] = core_::mib(hw, tx, index, counter);
            n += 1;
        }
    }
    s[n] = rx_encrypted;
    // The two other transmit counters of the watch, then the lines of the
    // optical module as the SoC sees them.
    s[n + 1] = tx[1];
    s[n + 2] = tx[2];
    s[n + 3] = hw.rd(Reg::Soc(core_::SOC_OPT_STATUS));
    s[n + 4] = hw.rd(Reg::Soc(core_::SOC_OPT_INTERRUPT));
    // MPCP frames of the link the MAC did not know, grants it dropped.
    s[n + 5] = core_::mib(hw, false, 0, 1) >> 16;
    s[n + 6] = hw.rd(Reg::Epon(core_::MPCP_GRANT_DROP_0));
    s[n + 7] = hw.rd(Reg::Epon(core_::MPCP_GRANT_DROP_1));
    s
}

fn send_stats(req: &Request<'_>, stats: &[u32; STATS]) -> Result {
    let mut blob = [0u8; 4 * STATS];
    for (n, w) in stats.iter().enumerate() {
        blob[4 * n..4 * n + 4].copy_from_slice(&w.to_ne_bytes());
    }
    let mut msg = req.answer(&FAMILY, netlink::GENLMSG_DEFAULT_SIZE)?;
    msg.put_bytes(A_STATS as _, &blob)?;
    msg.reply(req)
}
