//! A bench: the ONU state machine on a simulated hardware, facing the
//! simulated OLT, with a clock that advances in steps of 10 ms.
#![allow(dead_code)]

use dpoe_oam::dpoe::Variable;
use dpoe_oam::operator::AnswerTable;
use dpoe_oam::{MacAddr, Oui};
use olt_sim::{Olt, OltConfig, Verdict};
use onu_oam::sim::SimPlatform;
use onu_oam::{Config, Event, MpcpStatus, Onu, Output, Permissions};

pub const ONU_MAC: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);
pub const OLT_MAC: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0xFE]);
/// The OUI the tests use for the operator's private OAM: a documentation
/// value.
pub const OPERATOR: Oui = Oui([0x00, 0x00, 0x5E]);
pub const LLID: u16 = 0x1234;
pub const STEP_MS: u64 = 10;

pub const MODEL: &[u8] = b"MODEL-X";
pub const BUNDLE: &[u8] = b"bundle-0.0";

/// The configuration of a gateway identity: every capability the OLT reads
/// has a value, and the operator's OAM is answered as an OLT expects.
pub fn gateway_config() -> Config {
    let mut cfg = Config::new(ONU_MAC, Oui([0x00, 0x00, 0x5E]), [0; 4]);
    cfg.operator_oui = Some(OPERATOR);
    cfg.operator_answers = AnswerTable::observed();
    cfg.attributes = vec![
        (Variable::attribute(0x0006), b"XXXXXXXXXXXXXXXX".to_vec()),
        (Variable::attribute(0x0003), vec![0; 12]),
        (Variable::attribute(0x000E), b"example".to_vec()),
        (Variable::attribute(0x0012), MODEL.to_vec()),
        (Variable::attribute(0x0015), BUNDLE.to_vec()),
    ];
    cfg
}

pub fn gateway_olt() -> OltConfig {
    OltConfig::new(OLT_MAC, Some(OPERATOR))
}

pub struct Bench {
    pub onu: Onu,
    pub hw: SimPlatform,
    pub olt: Olt,
    pub now: u64,
    /// Every frame the ONU sent.
    pub sent: Vec<Vec<u8>>,
    /// Every frame the OLT sent.
    pub heard: Vec<Vec<u8>>,
    pub events: Vec<Event>,
    /// The fibre carries the OLT's frames to the ONU.
    pub downstream_up: bool,
    /// Start the OLT's dialogue even though the ONU is not registered: what
    /// a listening ONU overhears.
    pub olt_speaks_anyway: bool,
}

impl Bench {
    /// An ONU on a fibre with an OLT, started.
    pub fn new(cfg: Config, permissions: Permissions, olt: OltConfig) -> Self {
        Self::with_hardware(cfg, permissions, olt, SimPlatform::new(Some(LLID)))
    }

    pub fn with_hardware(cfg: Config, permissions: Permissions, olt: OltConfig, hw: SimPlatform) -> Self {
        let mut bench = Self {
            onu: Onu::new(cfg, permissions),
            hw,
            olt: Olt::new(olt),
            now: 0,
            sent: Vec::new(),
            heard: Vec::new(),
            events: Vec::new(),
            downstream_up: true,
            olt_speaks_anyway: false,
        };
        let out = bench.onu.start(0, &mut bench.hw);
        bench.take(out);
        bench
    }

    fn take(&mut self, out: Output) {
        for frame in out.frames {
            self.olt.on_frame(self.now, &frame);
            self.sent.push(frame);
        }
        self.events.extend(out.events);
    }

    /// Give a frame to the ONU as if the OLT had sent it; returns what the
    /// ONU sent back.
    pub fn inject(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let out = self.onu.on_frame(self.now, frame, &mut self.hw);
        let frames = out.frames.clone();
        self.take(out);
        frames
    }

    /// Advance the clock by one step.
    pub fn step(&mut self) {
        self.now += STEP_MS;
        let registered = matches!(self.onu.mpcp(), MpcpStatus::Registered { .. });
        if *self.olt.verdict() == Verdict::Idle && (registered || self.olt_speaks_anyway) {
            self.olt.start(self.now);
        }
        // A deregistration reaches the MAC, not the OAM agent.
        if matches!(self.olt.verdict(), Verdict::Deregistered(_)) {
            self.hw.olt_llid = None;
            self.hw.forced_llid = None;
        }
        for frame in self.olt.poll(self.now) {
            if self.downstream_up {
                let out = self.onu.on_frame(self.now, &frame, &mut self.hw);
                self.take(out);
            }
            self.heard.push(frame);
        }
        let out = self.onu.poll(self.now, &mut self.hw);
        self.take(out);
        // The hardware sees which key the OLT encrypts with.
        self.hw.rx_key = self.olt.active_key();
    }

    pub fn run_for(&mut self, ms: u64) {
        let end = self.now + ms;
        while self.now < end {
            self.step();
        }
    }

    /// Step until `done` or for `max_ms`. Returns whether `done` held.
    pub fn run_until(&mut self, max_ms: u64, done: impl Fn(&Self) -> bool) -> bool {
        let end = self.now + max_ms;
        while self.now < end {
            if done(self) {
                return true;
            }
            self.step();
        }
        done(self)
    }

    pub fn in_service(&self) -> bool {
        *self.olt.verdict() == Verdict::InService
    }

    pub fn settled(&self) -> bool {
        matches!(self.olt.verdict(), Verdict::InService | Verdict::Deregistered(_))
    }
}
