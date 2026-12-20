//! A minimal OLT, for tests.
//!
//! It runs OAM discovery in active mode, then plays the provisioning
//! sequence of a DPoE line, one request at a time, and judges each answer
//! the way an OLT does:
//!
//! | # | OLT | What ends the registration |
//! | -: | --- | --- |
//! | 1 | capability Gets: manufacturer information, firmware information, organization name; for a gateway identity, model number and software bundle | model number or software bundle not answered with a value |
//! | 2 | (gateway identity) operator probe | nothing: after 3.8 s without answer the OLT goes on |
//! | 3 | Set encryption mode and key expiry, then the queue configuration | a status other than success |
//! | 4 | Set the user port disabled | idem |
//! | 5 | Set the rules of the user port | idem |
//! | 6 | Set the report threshold | idem |
//! | 7 | Set the rules of the PON port | idem |
//! | 8 | Set the user port enabled | idem |
//! | 9 | (gateway identity) operator gate | any answer other than the request with the response bit; no answer within 2 s |
//! | 10 | Set "enable user traffic" | a status other than success |
//!
//! A gateway identity is one the OLT also speaks the operator's private OAM
//! to: it is selected by giving the simulator the operator's OUI.
//!
//! The OLT never acknowledges a key: it records each Key Exchange message
//! and switches to the key number it names. It can also offer a file, as an
//! OLT that wants to update the ONU does.
//!
//! Two scripts are played ([`Script`]): the sequence of the published
//! description of the line, and the sequence measured on a live line, which
//! reads two capabilities more, sets the encryption without object context
//! and sends the results of a rule in another order.
//!
//! Two behaviors are the simulator's own and not properties of a real OLT:
//!
//! - a Get or a Set left without any response ends the registration after
//!   [`OltConfig::response_timeout_ms`];
//! - with [`OltConfig::read_back`], each Set is followed by a Get of what it
//!   set, and an answer that differs from what was set ends the
//!   registration: the ONU must answer from the state it is in.
#![no_std]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use dpoe_oam::classify::{Incoming, classify};
use dpoe_oam::discovery::{self, Discovery, Mode};
use dpoe_oam::dpoe::file::{FileTransfer, response};
use dpoe_oam::dpoe::key::{KEY_LEN, KeyExchange};
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::queue::{QueueConfig, ReportThresholds};
use dpoe_oam::dpoe::rule::{self, Clause, Field, FieldRef, QueueRef, Rule, RuleResult};
use dpoe_oam::dpoe::{self, Dialect, ListWriter, Opcode, Payload, Statuses, Tlvs, Variable, branch, status};
use dpoe_oam::operator::{self, Message};
use dpoe_oam::pdu::{self, Code, Header, Pdu};
use dpoe_oam::{MacAddr, Oui};

/// Delay between an accepted answer and the next request.
const STEP_GAP_MS: u64 = 10;
/// How long the OLT waits for the answer to its probe before going on.
const PROBE_PATIENCE_MS: u64 = 3_800;
/// How long the OLT waits for the answer to its gate.
const GATE_PATIENCE_MS: u64 = 2_000;
/// How long an ONU has to complete OAM discovery.
const DISCOVERY_PATIENCE_MS: u64 = 8_000;
/// Data blocks sent to an ONU that accepts a file.
const FILE_BLOCKS: u16 = 3;

/// The line the OLT provisions.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OltConfig {
    pub mac: MacAddr,
    /// The OUI of the operator's private OAM. `Some`: the ONU is treated as
    /// a gateway identity.
    pub operator_oui: Option<Oui>,
    pub key_expiry_s: u16,
    pub queue_config: QueueConfig,
    /// The customer VLANs of the line.
    pub vlans: Vec<u16>,
    pub report_threshold: u16,
    /// Offer a file before anything else.
    pub push_file: bool,
    pub response_timeout_ms: u64,
    pub script: Script,
    /// Read back what each Set set, and deregister on a difference.
    pub read_back: bool,
}

/// Which provisioning sequence the OLT plays.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Script {
    /// The order of the published description of the line.
    Published,
    /// The order and the encodings measured on a live line: capability
    /// reads `0006, 0003, 000E, 0012, 0015, 0006`, the encryption Set
    /// without object context, and the downstream rule that rewrites the
    /// priority with its results as Set, Replace, Copy, Queue, Forward.
    Measured,
}

impl OltConfig {
    /// A line with two VLANs, a 600 s key expiry and one link and one user
    /// port of two queues each.
    pub fn new(mac: MacAddr, operator_oui: Option<Oui>) -> Self {
        Self {
            mac,
            operator_oui,
            key_expiry_s: 600,
            queue_config: QueueConfig { links: vec![vec![0x14, 0x5A]], ports: vec![vec![0x0A, 0x0A]] },
            vlans: vec![835, 836],
            report_threshold: 0x8000,
            push_file: false,
            response_timeout_ms: 1_000,
            script: Script::Published,
            read_back: false,
        }
    }

    /// The line as measured, every Set read back.
    pub fn measured(mac: MacAddr, operator_oui: Option<Oui>) -> Self {
        Self { script: Script::Measured, read_back: true, ..Self::new(mac, operator_oui) }
    }
}

/// Why the OLT deregistered the ONU.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Reason {
    /// No response at all to the named request.
    NoAnswer(&'static str),
    /// A capability the OLT requires was not answered with a value.
    CapabilityMissing(Variable),
    SetRefused {
        step: &'static str,
        variable: Variable,
        status: u8,
    },
    /// A Set Response with fewer or more entries than the request.
    SetIncomplete {
        step: &'static str,
    },
    GateUnanswered,
    GateRefused,
    /// A Get after a Set did not give back what the Set set.
    ReadBackMismatch {
        step: &'static str,
        variable: Variable,
    },
}

/// Where the registration stands.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Verdict {
    Idle,
    Provisioning,
    InService,
    Deregistered(Reason),
}

/// What became of the file the OLT offered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileOutcome {
    NotOffered,
    /// Offered, no answer yet.
    Offered,
    /// The ONU acknowledged with an error code.
    Refused(u8),
    /// The ONU did not answer the offer.
    Ignored,
    /// The ONU took the write request and that many data blocks.
    Accepted {
        blocks: u16,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Step {
    FilePush,
    Get {
        variable: Variable,
        required: bool,
    },
    Probe,
    Set {
        name: &'static str,
        body: Vec<u8>,
        entries: usize,
    },
    /// A Get of what a Set set: the values each variable must have, in
    /// order (a variable with several values, such as the rules of a port,
    /// is answered with several containers).
    ReadBack {
        name: &'static str,
        object: Object,
        expect: Vec<(Variable, Vec<Vec<u8>>)>,
    },
    Gate,
}

impl Step {
    fn name(&self) -> &'static str {
        match self {
            Self::FilePush => "file offer",
            Self::Get { .. } => "capability get",
            Self::Probe => "operator probe",
            Self::Set { name, .. } | Self::ReadBack { name, .. } => name,
            Self::Gate => "operator gate",
        }
    }
}

/// The values a Get of the rules of a port answers: each part of each
/// rule, in order.
fn rule_values(rules: &[Rule]) -> Vec<Vec<u8>> {
    rules.iter().flat_map(Rule::parts).map(|part| part.encode()).collect()
}

const PROBE: Message<'static> = Message { kind: operator::kind::PROBE, response: false, body: &[] };
const GATE: Message<'static> = Message { kind: operator::kind::GATE, response: false, body: &[0, 0, 0, 1] };

/// The simulated OLT, serving one ONU.
#[derive(Clone, Debug)]
pub struct Olt {
    cfg: OltConfig,
    dialect: Dialect,
    discovery: Discovery,
    verdict: Verdict,
    steps: Vec<Step>,
    next: usize,
    /// When the request of the current step was sent.
    waiting_since: Option<u64>,
    next_step_at: u64,
    started_at: u64,
    completed: Vec<&'static str>,
    attributes: BTreeMap<(u8, u16), Vec<u8>>,
    keys: BTreeMap<u8, Vec<u8>>,
    active_key: Option<u8>,
    key_exchanges: u32,
    probe_answered: bool,
    file: FileOutcome,
    outbox: Vec<Vec<u8>>,
}

/// A Set body: the object context, then what `fill` appends. Returns the
/// body and the number of containers that expect a status.
fn set_body(object: Object, fill: impl FnOnce(&mut ListWriter)) -> (Vec<u8>, usize) {
    let dialect = Dialect::default();
    let mut w = ListWriter::for_frame(dialect);
    object.write(&mut w).expect("an empty list has room");
    fill(&mut w);
    let body = w.finish();
    let entries = Tlvs::new(&body, dialect).filter(|t| matches!(t, Ok(t) if !t.variable.is_object())).count();
    (body, entries)
}

fn rules_body(port: Object, rules: &[Rule]) -> (Vec<u8>, usize) {
    set_body(port, |w| {
        for rule in rules {
            rule.write(w).expect("the rules of a line fit one frame");
            w.code(rule::ADD, status::OK).expect("room for the commit");
        }
    })
}

impl Olt {
    pub fn new(cfg: OltConfig) -> Self {
        let discovery = Discovery::new(discovery::Config::new(Mode::Active, Oui([0x00, 0x00, 0x5E]), [0; 4]));
        let steps = Self::script(&cfg);
        Self {
            cfg,
            dialect: Dialect::default(),
            discovery,
            verdict: Verdict::Idle,
            steps,
            next: 0,
            waiting_since: None,
            next_step_at: 0,
            started_at: 0,
            completed: Vec::new(),
            attributes: BTreeMap::new(),
            keys: BTreeMap::new(),
            active_key: None,
            key_exchanges: 0,
            probe_answered: false,
            file: FileOutcome::NotOffered,
            outbox: Vec::new(),
        }
    }

    /// The requests of one registration, in order.
    fn script(cfg: &OltConfig) -> Vec<Step> {
        let gateway = cfg.operator_oui.is_some();
        let link = Object::link(0);
        let user_port = Object::user_port(0);
        let mut steps = Vec::new();
        if cfg.push_file {
            steps.push(Step::FilePush);
        }
        let measured = cfg.script == Script::Measured;
        for leaf in [0x0006, 0x0003, 0x000E] {
            steps.push(Step::Get { variable: Variable::attribute(leaf), required: false });
        }
        if gateway {
            for leaf in [0x0012, 0x0015] {
                steps.push(Step::Get { variable: Variable::attribute(leaf), required: true });
            }
            if measured {
                steps.push(Step::Get { variable: Variable::attribute(0x0006), required: false });
            }
            steps.push(Step::Probe);
        }
        let set = |name, (body, entries)| Step::Set { name, body, entries };
        // After a Set, when asked: a Get of what it set.
        let read_back = |steps: &mut Vec<Step>, name, object, expect: Vec<(Variable, Vec<Vec<u8>>)>| {
            if cfg.read_back {
                steps.push(Step::ReadBack { name, object, expect });
            }
        };
        let admin_state = Variable::new(branch::STD_ATTRIBUTE, 0x0025);
        let admin = |value: u8| {
            set_body(user_port, |w| {
                w.value(Variable::new(branch::STD_ACTION, 0x0005), &[0, 0, 0, value]).expect("room");
            })
        };
        let encryption = |w: &mut ListWriter| {
            w.value(Variable::attribute(0x0402), &[2]).expect("room");
            w.value(Variable::attribute(0x0401), &cfg.key_expiry_s.to_be_bytes()).expect("room");
        };
        if measured {
            // No object context: the ONU.
            let mut w = ListWriter::for_frame(Dialect::default());
            encryption(&mut w);
            steps.push(Step::Set { name: "encryption", body: w.finish(), entries: 2 });
        } else {
            steps.push(set("encryption", set_body(link, encryption)));
        }
        read_back(
            &mut steps,
            "read back: encryption",
            if measured { Object::ONU } else { link },
            vec![
                (Variable::attribute(0x0402), vec![vec![2]]),
                (Variable::attribute(0x0401), vec![cfg.key_expiry_s.to_be_bytes().to_vec()]),
            ],
        );
        let queues = cfg.queue_config.encode().expect("a queue configuration that has an encoding");
        steps.push(set(
            "queue configuration",
            set_body(Object::ONU, |w| {
                w.value(Variable::attribute(0x010D), &queues).expect("room");
            }),
        ));
        read_back(
            &mut steps,
            "read back: queue configuration",
            Object::ONU,
            vec![(Variable::attribute(0x010D), vec![queues.clone()])],
        );
        steps.push(set("user port disabled", admin(1)));
        read_back(&mut steps, "read back: user port disabled", user_port, vec![(admin_state, vec![vec![0, 0, 0, 1]])]);
        // Upstream: each VLAN of the line to its own queue of the link.
        let upstream: Vec<Rule> = (0u8..)
            .zip(&cfg.vlans)
            .map(|(i, &vid)| Rule {
                precedence: 9 + i,
                clauses: vec![Clause::c_vlan(vid)],
                results: vec![RuleResult::Forward, RuleResult::Queue(QueueRef { owner: 2, instance: 0, queue: i })],
            })
            .collect();
        steps.push(set("user-port rules", rules_body(user_port, &upstream)));
        read_back(&mut steps, "read back: user-port rules", user_port, vec![(rule::ATTRIBUTE, rule_values(&upstream))]);
        let thresholds = ReportThresholds { values_per_set: 1, sets: vec![vec![cfg.report_threshold]] };
        let thresholds = thresholds.encode().expect("one threshold");
        steps.push(set(
            "report threshold",
            set_body(link, |w| {
                w.value(Variable::attribute(0x000B), &thresholds).expect("room");
            }),
        ));
        read_back(
            &mut steps,
            "read back: report threshold",
            link,
            vec![(Variable::attribute(0x000B), vec![thresholds.clone()])],
        );
        // Downstream: each VLAN to its own queue of the user port; the first
        // one, the management VLAN, has its priority rewritten to 7.
        let downstream: Vec<Rule> = (0u8..)
            .zip(&cfg.vlans)
            .map(|(i, &vid)| {
                let set = RuleResult::Set { on: FieldRef::whole(Field::CVlan), value: vec![0x81, 0x00, 0xE0, 0x00] };
                let copy = RuleResult::Copy(FieldRef::C_VLAN_ID);
                let replace = RuleResult::Replace { field: Field::CVlan, instance: 0 };
                let queue = RuleResult::Queue(QueueRef { owner: 3, instance: 0, queue: i });
                let results = match (i, measured) {
                    (0, false) => vec![set, copy, replace, RuleResult::Forward, queue],
                    (0, true) => vec![set, replace, copy, queue, RuleResult::Forward],
                    _ => vec![RuleResult::Forward, queue],
                };
                Rule { precedence: 9 + i, clauses: vec![Clause::c_vlan(vid)], results }
            })
            .collect();
        let pon_port = Object::network_port(0);
        steps.push(set("PON-port rules", rules_body(pon_port, &downstream)));
        read_back(&mut steps, "read back: PON-port rules", pon_port, vec![(rule::ATTRIBUTE, rule_values(&downstream))]);
        steps.push(set("user port enabled", admin(2)));
        read_back(&mut steps, "read back: user port enabled", user_port, vec![(admin_state, vec![vec![0, 0, 0, 2]])]);
        if gateway {
            steps.push(Step::Gate);
        }
        steps.push(set(
            "enable user traffic",
            set_body(link, |w| {
                w.code(Variable::action(0x0601), status::OK).expect("room");
            }),
        ));
        read_back(&mut steps, "read back: user traffic", link, vec![(Variable::attribute(0x000C), vec![vec![1]])]);
        steps
    }

    pub fn verdict(&self) -> &Verdict {
        &self.verdict
    }

    /// The names of the steps the ONU passed, in order.
    pub fn completed(&self) -> &[&'static str] {
        &self.completed
    }

    /// The value the ONU answered for a capability.
    pub fn attribute(&self, variable: Variable) -> Option<&[u8]> {
        self.attributes.get(&(variable.branch, variable.leaf)).map(Vec::as_slice)
    }

    /// The key number the OLT encrypts with.
    pub fn active_key(&self) -> Option<u8> {
        self.active_key
    }

    /// The key the ONU supplied for a key number.
    pub fn key(&self, number: u8) -> Option<&[u8]> {
        self.keys.get(&number).map(Vec::as_slice)
    }

    pub fn key_exchanges(&self) -> u32 {
        self.key_exchanges
    }

    pub fn probe_answered(&self) -> bool {
        self.probe_answered
    }

    pub fn file_outcome(&self) -> FileOutcome {
        self.file
    }

    /// The ONU has registered at MPCP level: OAM starts.
    pub fn start(&mut self, now: u64) {
        self.verdict = Verdict::Provisioning;
        self.started_at = now;
        self.next_step_at = now;
        self.discovery.link_up(now);
    }

    fn deregister(&mut self, reason: Reason) {
        self.verdict = Verdict::Deregistered(reason);
        self.waiting_since = None;
        self.discovery.link_down();
        self.outbox.clear();
    }

    fn advance(&mut self, now: u64) {
        if let Some(step) = self.steps.get(self.next) {
            self.completed.push(step.name());
        }
        self.next += 1;
        self.waiting_since = None;
        self.next_step_at = now + STEP_GAP_MS;
        if self.next >= self.steps.len() {
            self.verdict = Verdict::InService;
        }
    }

    fn request(&self, step: &Step) -> Vec<u8> {
        let flags = self.discovery.flags();
        let mac = self.cfg.mac;
        let built = match step {
            Step::FilePush => FileTransfer::WriteRequest { name: b"image" }.frame(mac, flags),
            Step::Get { variable, .. } => {
                let mut w = ListWriter::for_frame(self.dialect);
                Object::ONU.write(&mut w).expect("room");
                w.request(*variable).expect("room");
                dpoe::frame(mac, flags, Opcode::GetRequest, &w.finish())
            }
            Step::ReadBack { object, expect, .. } => {
                let mut w = ListWriter::for_frame(self.dialect);
                object.write(&mut w).expect("room");
                for (variable, _) in expect {
                    w.request(*variable).expect("room");
                }
                dpoe::frame(mac, flags, Opcode::GetRequest, &w.finish())
            }
            Step::Set { body, .. } => dpoe::frame(mac, flags, Opcode::SetRequest, body),
            Step::Probe | Step::Gate => {
                let message = if *step == Step::Probe { PROBE } else { GATE };
                // The operator steps exist only when the OUI is known.
                message.frame(mac, flags, self.cfg.operator_oui.unwrap_or(Oui([0; 3])))
            }
        };
        built.expect("the requests of the script fit an OAMPDU")
    }

    /// Run the timers; returns the frames to send to the ONU.
    pub fn poll(&mut self, now: u64) -> Vec<Vec<u8>> {
        if !matches!(self.verdict, Verdict::Provisioning | Verdict::InService) {
            return Vec::new();
        }
        let mut frames = Vec::new();
        let poll = self.discovery.poll(now);
        if poll.lost {
            self.deregister(Reason::NoAnswer("OAM keepalive"));
            return frames;
        }
        if let Some((flags, data)) = poll.information {
            let header = Header::new(self.cfg.mac, flags, Code::Information);
            frames.push(pdu::build(&header, &data).expect("an Information OAMPDU fits"));
        }
        frames.append(&mut self.outbox);
        if !self.discovery.is_complete() {
            if self.verdict == Verdict::Provisioning && now.saturating_sub(self.started_at) >= DISCOVERY_PATIENCE_MS {
                self.deregister(Reason::NoAnswer("OAM discovery"));
            }
            return frames;
        }
        let Some(step) = self.steps.get(self.next).cloned() else {
            return frames;
        };
        match self.waiting_since {
            None if now >= self.next_step_at => {
                frames.push(self.request(&step));
                self.waiting_since = Some(now);
                if step == Step::FilePush {
                    self.file = FileOutcome::Offered;
                }
            }
            None => {}
            Some(since) => {
                let waited = now.saturating_sub(since);
                match step {
                    Step::Probe if waited >= PROBE_PATIENCE_MS => self.advance(now),
                    Step::Gate if waited >= GATE_PATIENCE_MS => self.deregister(Reason::GateUnanswered),
                    Step::FilePush if waited >= self.cfg.response_timeout_ms => {
                        if self.file == FileOutcome::Offered {
                            self.file = FileOutcome::Ignored;
                        }
                        self.advance(now);
                    }
                    Step::Get { .. } | Step::Set { .. } | Step::ReadBack { .. }
                        if waited >= self.cfg.response_timeout_ms =>
                    {
                        self.deregister(Reason::NoAnswer(step.name()));
                    }
                    _ => {}
                }
            }
        }
        frames
    }

    /// A frame from the ONU.
    pub fn on_frame(&mut self, now: u64, frame: &[u8]) {
        if !matches!(self.verdict, Verdict::Provisioning | Verdict::InService) {
            return;
        }
        let Ok(incoming) = classify(frame, self.cfg.operator_oui) else {
            return;
        };
        if let Ok(pdu) = Pdu::parse(frame) {
            self.discovery.on_pdu(now, &pdu);
        }
        let step = if self.waiting_since.is_some() { self.steps.get(self.next).cloned() } else { None };
        match incoming {
            Incoming::Dpoe { opcode: Opcode::KeyExchange, body, .. } => {
                if let Ok(KeyExchange { key_number, key }) = KeyExchange::parse(body)
                    && key.len() == KEY_LEN
                    && key_number <= 1
                {
                    self.keys.insert(key_number, key);
                    self.active_key = Some(key_number);
                    self.key_exchanges += 1;
                }
            }
            Incoming::Dpoe { opcode: Opcode::GetResponse, body, .. } => {
                if let Some(Step::ReadBack { name, expect, .. }) = &step {
                    let answered: Vec<(Variable, Vec<u8>)> = Tlvs::new(body, self.dialect)
                        .map_while(Result::ok)
                        .filter(|t| !t.variable.is_object())
                        .map(|t| match t.payload {
                            Payload::Value(v) => (t.variable, v.to_vec()),
                            // A code is no value: it differs from any.
                            Payload::Code(c) => (t.variable, vec![0xFF, c, 0xFF]),
                        })
                        .collect();
                    for (variable, values) in expect {
                        let got: Vec<&Vec<u8>> =
                            answered.iter().filter(|(v, _)| v == variable).map(|(_, value)| value).collect();
                        if got.len() != values.len() || got.iter().zip(values).any(|(a, b)| *a != b) {
                            self.deregister(Reason::ReadBackMismatch { step: name, variable: *variable });
                            return;
                        }
                    }
                    self.advance(now);
                    return;
                }
                let Some(Step::Get { variable, required }) = step else {
                    return;
                };
                let value = Tlvs::new(body, self.dialect)
                    .map_while(Result::ok)
                    .find(|t| t.variable == variable)
                    .and_then(|t| match t.payload {
                        Payload::Value(v) if !v.is_empty() => Some(v.to_vec()),
                        _ => None,
                    });
                match value {
                    Some(v) => {
                        self.attributes.insert((variable.branch, variable.leaf), v);
                        self.advance(now);
                    }
                    None if required => self.deregister(Reason::CapabilityMissing(variable)),
                    None => self.advance(now),
                }
            }
            Incoming::Dpoe { opcode: Opcode::SetResponse, body, .. } => {
                let Some(Step::Set { name, entries, .. }) = step else {
                    return;
                };
                let mut seen = 0;
                for entry in Statuses::new(body, self.dialect) {
                    match entry {
                        Ok((_, status::OK)) => seen += 1,
                        Ok((variable, status)) => {
                            self.deregister(Reason::SetRefused { step: name, variable, status });
                            return;
                        }
                        Err(_) => break,
                    }
                }
                if seen == entries {
                    self.advance(now);
                } else {
                    self.deregister(Reason::SetIncomplete { step: name });
                }
            }
            Incoming::Dpoe { opcode: Opcode::FileTransfer, body, .. } => {
                if step != Some(Step::FilePush) {
                    return;
                }
                match FileTransfer::parse(body) {
                    Ok(FileTransfer::Ack { block, code: response::OK }) => {
                        self.file = FileOutcome::Accepted { blocks: block };
                        if block < FILE_BLOCKS {
                            let data = FileTransfer::Data { block: block + 1, data: &[0xA5; 32] };
                            if let Ok(frame) = data.frame(self.cfg.mac, self.discovery.flags()) {
                                self.outbox.push(frame);
                            }
                        } else {
                            self.advance(now);
                        }
                    }
                    Ok(FileTransfer::Ack { code, .. }) => {
                        self.file = FileOutcome::Refused(code);
                        self.advance(now);
                    }
                    _ => {}
                }
            }
            Incoming::Operator { message: Ok(m), .. } => match step {
                Some(Step::Probe) if m.kind == PROBE.kind => {
                    self.probe_answered = true;
                    self.advance(now);
                }
                Some(Step::Gate) => {
                    if m.kind == GATE.kind && m.response && m.body == GATE.body {
                        self.advance(now);
                    } else {
                        self.deregister(Reason::GateRefused);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}
