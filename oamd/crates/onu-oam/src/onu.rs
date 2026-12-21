//! The state machine of the ONU.
//!
//! ```text
//!   start --> dark (registration disarmed, transmitter off)
//!         --> armed, when the laser permission is held
//!   MAC registered --> OAM discovery --> provisioning by the OLT
//!         --> user traffic enabled: in service
//!   MAC deregistered, or OLT silent --> provisioning dropped, data path closed
//! ```
//!
//! The OLT drives the provisioning: capability Gets, the encryption mode
//! and key expiry, the queue configuration, the classification rules, the
//! report thresholds, the state of the user port, and at last the action
//! that opens the data path. Every request is answered from tables: the
//! configured attribute values for a Get, [`SET_HANDLERS`] for a Set.
//!
//! Downstream encryption: once the OLT has set the mode, the ONU draws a
//! key, installs it in the slot the OLT is not using, and sends it upstream
//! in a Key Exchange message. It does so again at every key expiry.

use crate::classifier::{PortRule, Refusal};
use crate::config::{Config, FileTransferPolicy, Permissions, ResetPolicy, UnhandledSet};
use crate::event::Event;
use crate::platform::{EncryptionMode, Laser, MpcpStatus, Platform, PlatformError};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use dpoe_oam::classify::{Incoming, classify};
use dpoe_oam::discovery::{self, Discovery};
use dpoe_oam::dpoe::dict::{self, Access, PHY_ADMIN_STATE};
use dpoe_oam::dpoe::file::{FileTransfer, response};
use dpoe_oam::dpoe::key::KeyExchange;
use dpoe_oam::dpoe::object::{Object, ObjectKind};
use dpoe_oam::dpoe::queue::{QueueConfig, ReportThresholds};
use dpoe_oam::dpoe::rule::{self, Assembler, Part, Rule};
use dpoe_oam::dpoe::{self, ListWriter, Opcode, Requested, Requests, Tlv, Tlvs, Variable, branch, status};
use dpoe_oam::module::{self, ReadRequest};
use dpoe_oam::operator::{self, Message};
use dpoe_oam::pdu::{self, Code, Flags, Header, Pdu};
use dpoe_oam::{MacAddr, info};

/// How often the registration state of the MAC is read.
const STATUS_POLL_MS: u64 = 100;
/// Delay before a key exchange that failed is tried again.
const KEY_RETRY_MS: u64 = 1_000;
/// The shortest key expiry an OLT may ask for, in seconds.
const KEY_EXPIRY_MIN_S: u16 = 10;
/// Most file-transfer refusals sent per second.
const FILE_REFUSALS_PER_SECOND: u32 = 10;
/// The longest dying gasp frame the hardware holds, without FCS.
const DYING_GASP_MAX_LEN: usize = 64;

/// What a call into the state machine produced.
#[derive(Debug, Default)]
pub struct Output {
    /// Frames to send, in order, without FCS.
    pub frames: Vec<Vec<u8>>,
    pub events: Vec<Event>,
}

/// What the Set of a variable does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Handler {
    EncryptionMode,
    KeyExpiry,
    FecMode,
    QueueConfig,
    ReportThresholds,
    RulePart,
    RuleAdd,
    RuleDelete,
    RuleClear,
    PortAdmin,
    TrafficOn,
    TrafficOff,
    LaserOff,
    Reset,
}

/// The variables a Set acts on. A settable variable of the dictionary that
/// is not here is answered according to the policy, without effect.
static SET_HANDLERS: &[(Variable, Handler)] = &[
    (Variable::attribute(0x0402), Handler::EncryptionMode),
    (Variable::attribute(0x0401), Handler::KeyExpiry),
    (Variable::attribute(0x0605), Handler::FecMode),
    (Variable::attribute(0x010D), Handler::QueueConfig),
    (Variable::attribute(0x000B), Handler::ReportThresholds),
    (rule::ATTRIBUTE, Handler::RulePart),
    (rule::ADD, Handler::RuleAdd),
    (rule::DELETE, Handler::RuleDelete),
    (rule::CLEAR, Handler::RuleClear),
    (Variable::new(branch::STD_ACTION, 0x0005), Handler::PortAdmin),
    (Variable::action(0x0601), Handler::TrafficOn),
    (Variable::action(0x0602), Handler::TrafficOff),
    (Variable::action(0x0605), Handler::LaserOff),
    (Variable::action(0x0001), Handler::Reset),
];

/// What the Sets of one registration leave behind.
#[derive(Debug, Default)]
struct Provisioning {
    /// Per link, the downstream and upstream FEC the OLT asked for.
    fec: BTreeMap<u8, (bool, bool)>,
    queues: Option<QueueConfig>,
    thresholds: BTreeMap<u8, ReportThresholds>,
    assembler: Assembler,
    rules: Vec<(Object, Rule)>,
    user_ports: BTreeMap<u8, bool>,
    traffic: BTreeMap<u8, bool>,
}

/// The downstream encryption of one registration.
#[derive(Clone, Copy, Debug, Default)]
struct Encryption {
    on: bool,
    link: u8,
    /// The key expiry the OLT asked for, in seconds; 0: no renewal.
    expiry_s: u16,
    last_number: Option<u8>,
    last_at: Option<u64>,
    /// When the next key exchange is due.
    due_at: Option<u64>,
    exchanges: u32,
}

/// The dying gasp frame the hardware holds, to send when the supply fails.
#[derive(Debug, Default)]
struct DyingGasp {
    /// The last frame offered to the platform, taken or not: a frame is
    /// offered again only when it changes.
    offered: Option<Vec<u8>>,
    /// The platform holds a frame.
    held: bool,
    /// The platform cannot hold one: not asked again.
    unsupported: bool,
    /// The frame is longer than the hardware holds: said once.
    too_long: bool,
}

/// The OAM agent of an ONU.
#[derive(Debug)]
pub struct Onu {
    cfg: Config,
    permissions: Permissions,
    started: bool,
    mpcp: MpcpStatus,
    status_failed: bool,
    next_status_at: u64,
    discovery: Discovery,
    provisioning: Provisioning,
    encryption: Encryption,
    dying_gasp: DyingGasp,
    /// The second being counted and the refusals sent in it.
    file_window: (u64, u32),
}

fn link_of(object: Object) -> u8 {
    if object.kind == ObjectKind::Link { object.instance } else { 0 }
}

fn is_port(object: Object) -> bool {
    matches!(object.kind, ObjectKind::NetworkPort | ObjectKind::UserPort)
}

/// Bytes as text for a log: printable ASCII kept, the rest replaced, cut at
/// 64 characters.
fn printable(bytes: &[u8]) -> String {
    bytes.iter().take(64).map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' }).collect()
}

impl Onu {
    pub fn new(cfg: Config, permissions: Permissions) -> Self {
        let discovery = Discovery::new(cfg.discovery.clone());
        Self {
            cfg,
            permissions,
            started: false,
            mpcp: MpcpStatus::Unregistered,
            status_failed: false,
            next_status_at: 0,
            discovery,
            provisioning: Provisioning::default(),
            encryption: Encryption::default(),
            dying_gasp: DyingGasp::default(),
            file_window: (0, 0),
        }
    }

    pub fn permissions(&self) -> Permissions {
        self.permissions
    }

    pub fn mpcp(&self) -> MpcpStatus {
        self.mpcp
    }

    pub fn discovery_state(&self) -> discovery::State {
        self.discovery.state()
    }

    /// True once the OLT has enabled user traffic on a link.
    pub fn in_service(&self) -> bool {
        self.provisioning.traffic.values().any(|&on| on)
    }

    /// The classification rules the OLT has committed, with their port.
    pub fn rules(&self) -> &[(Object, Rule)] {
        &self.provisioning.rules
    }

    /// Key exchanges sent in this registration.
    pub fn key_exchanges(&self) -> u32 {
        self.encryption.exchanges
    }

    fn registered(&self) -> bool {
        matches!(self.mpcp, MpcpStatus::Registered { .. })
    }

    /// Record a platform failure. Returns `true` on success.
    fn check(out: &mut Output, operation: &'static str, result: Result<(), PlatformError>) -> bool {
        match result {
            Ok(()) => true,
            Err(error) => {
                out.events.push(Event::Platform { operation, error });
                false
            }
        }
    }

    /// The status answered to a Set, from what the hardware did with it.
    fn applied(&self, out: &mut Output, operation: &'static str, result: Result<(), PlatformError>) -> u8 {
        if Self::check(out, operation, result) || self.cfg.policy.acknowledge_unapplied {
            status::OK
        } else {
            status::HARDWARE_FAILURE
        }
    }

    /// The status answered to a change of the classification rules, and
    /// whether the hardware enforces it. A platform without a classifier is
    /// overruled by the policy for a rule that was translated: the rule is
    /// kept, and said not to be enforced.
    fn rule_applied(
        &self,
        out: &mut Output,
        operation: &'static str,
        result: Result<(), PlatformError>,
        translated: bool,
    ) -> (u8, bool) {
        match result {
            Ok(()) => (status::OK, true),
            Err(PlatformError::Unsupported) if translated && self.cfg.policy.accept_unenforced_rules => {
                (status::OK, false)
            }
            Err(error) => (self.applied(out, operation, Err(error)), false),
        }
    }

    /// The rules of `port` as a Get answers them: each rule as the run of
    /// containers it came as, in the order they were committed; a port
    /// without rules, one terminator. `None` when they do not fit `room`.
    fn rule_list(&self, port: Object, room: usize) -> Option<Vec<u8>> {
        let mut w = ListWriter::new(room, self.cfg.dialect);
        let mut any = false;
        for (_, r) in self.provisioning.rules.iter().filter(|(p, _)| *p == port) {
            r.write(&mut w).ok()?;
            any = true;
        }
        if !any {
            w.value(rule::ATTRIBUTE, &Part::Terminator.encode()).ok()?;
        }
        let mut list = w.finish();
        list.pop();
        Some(list)
    }

    /// The last line of defense of listen-only: whatever the code above did,
    /// no frame leaves without the transmit permission.
    fn seal(&self, mut out: Output) -> Output {
        if !self.permissions.may_transmit() && !out.frames.is_empty() {
            out.events.push(Event::Note(format!("listen-only: {} frame(s) withheld", out.frames.len())));
            out.frames.clear();
        }
        out
    }

    /// Bring the agent up. The transmitter is forced off and registration
    /// disarmed, unless the laser permission is held: then both are enabled
    /// and the MAC registers at the next discovery window.
    pub fn start(&mut self, now: u64, p: &mut impl Platform) -> Output {
        let mut out = Output::default();
        self.started = true;
        self.next_status_at = now;
        out.events.push(Event::Started {
            transmit: self.permissions.may_transmit(),
            laser: self.permissions.may_fire_laser(),
        });
        if self.permissions.may_fire_laser() {
            if Self::check(&mut out, "set_laser", p.set_laser(Laser::On)) {
                Self::check(&mut out, "set_mpcp_registration", p.set_mpcp_registration(true));
            }
        } else {
            Self::check(&mut out, "set_mpcp_registration", p.set_mpcp_registration(false));
            Self::check(&mut out, "set_laser", p.set_laser(Laser::Off));
        }
        self.run(now, p, &mut out);
        self.seal(out)
    }

    /// Take the ONU off the fibre: registration disarmed, transmitter off,
    /// data path closed.
    pub fn stop(&mut self, p: &mut impl Platform) -> Output {
        let mut out = Output::default();
        if !self.started {
            return out;
        }
        Self::check(&mut out, "set_mpcp_registration", p.set_mpcp_registration(false));
        Self::check(&mut out, "set_laser", p.set_laser(Laser::Off));
        self.drop_provisioning(p, &mut out);
        self.discovery.link_down();
        self.mpcp = MpcpStatus::Unregistered;
        self.started = false;
        out.events.push(Event::Stopped);
        self.seal(out)
    }

    /// Run the timers. To be called at least at every [`Self::deadline`].
    pub fn poll(&mut self, now: u64, p: &mut impl Platform) -> Output {
        let mut out = Output::default();
        if self.started {
            self.run(now, p, &mut out);
        }
        self.seal(out)
    }

    /// When [`Self::poll`] next has something to do.
    pub fn deadline(&self) -> Option<u64> {
        if !self.started {
            return None;
        }
        let mut at = self.next_status_at;
        if self.permissions.may_transmit() {
            for t in [self.discovery.deadline(), self.encryption.due_at].into_iter().flatten() {
                at = at.min(t);
            }
        }
        Some(at)
    }

    fn run(&mut self, now: u64, p: &mut impl Platform, out: &mut Output) {
        if now >= self.next_status_at {
            self.next_status_at = now + STATUS_POLL_MS;
            self.refresh_status(now, p, out);
        }
        if !self.permissions.may_transmit() {
            return;
        }
        let poll = self.discovery.poll(now);
        if poll.lost {
            out.events.push(Event::LinkLost);
            self.drop_provisioning(p, out);
            out.events.push(Event::Discovery(self.discovery.state()));
        }
        if let Some((flags, data)) = poll.information
            && let Ok(frame) = pdu::build(&Header::new(self.cfg.mac, flags, Code::Information), &data)
        {
            out.frames.push(frame);
        }
        if self.registered() && self.encryption.due_at.is_some_and(|t| now >= t) {
            self.exchange_key(now, p, out);
        }
        self.refresh_dying_gasp(p, out);
    }

    /// The frame the hardware sends when the supply of the unit fails: the
    /// DPoE dying gasp event, an Event Notification OAMPDU of 60 bytes.
    ///
    /// ```text
    ///   00..12  slow-protocols address, unit address
    ///   12..15  88 09 03
    ///   15..17  flags: those of the discovery, Critical Event, Dying Gasp
    ///   17      code 01, Event Notification
    ///   18..20  sequence number 00 00
    ///   20      FE, organization-specific event; 21: its length, 0E
    ///   22..25  00 10 00, the DPoE OUI
    ///   25      41, dying gasp; 26: 01, raised; 27..34: zero
    ///   34..60  zero: end of the TLVs, padding
    /// ```
    ///
    /// `None` when it cannot be built.
    fn dying_gasp_frame(&self) -> Option<Vec<u8>> {
        const SEQUENCE: [u8; 2] = [0x00, 0x00];
        const ORGANIZATION_EVENT: u8 = 0xFE;
        const EVENT_LEN: u8 = 14;
        const DYING_GASP_EVENT: u8 = 0x41;
        const RAISED: u8 = 0x01;
        let flags = Flags(self.discovery.flags().0 | Flags::CRITICAL_EVENT | Flags::DYING_GASP);
        let header = Header::new(self.cfg.mac, flags, Code::EventNotification);
        let mut data = Vec::with_capacity(2 + usize::from(EVENT_LEN));
        data.extend_from_slice(&SEQUENCE);
        data.extend_from_slice(&[ORGANIZATION_EVENT, EVENT_LEN]);
        data.extend_from_slice(&dpoe::OUI.0);
        data.extend_from_slice(&[DYING_GASP_EVENT, RAISED]);
        data.resize(2 + usize::from(EVENT_LEN), 0);
        pdu::build(&header, &data).ok()
    }

    /// Hand the hardware the dying gasp frame of the link in service, once
    /// the MAC is registered, the agent may transmit and the discovery is
    /// complete; again whenever its bytes change.
    fn refresh_dying_gasp(&mut self, p: &mut impl Platform, out: &mut Output) {
        let ready = self.registered() && self.permissions.may_transmit() && self.discovery.is_complete();
        if !ready || self.dying_gasp.unsupported {
            return;
        }
        let frame = match self.dying_gasp_frame() {
            Some(frame) if frame.len() <= DYING_GASP_MAX_LEN => frame,
            other => {
                if !self.dying_gasp.too_long {
                    self.dying_gasp.too_long = true;
                    let len =
                        other.map_or_else(|| String::from("more than an OAMPDU"), |f| format!("{} bytes", f.len()));
                    out.events.push(Event::Note(format!(
                        "dying gasp frame of {len}, longer than the {DYING_GASP_MAX_LEN} the hardware holds: not handed over"
                    )));
                }
                return;
            }
        };
        if self.dying_gasp.offered.as_ref() == Some(&frame) {
            return;
        }
        let result = p.set_dying_gasp(0, Some(&frame));
        self.dying_gasp.offered = Some(frame);
        match result {
            Ok(()) => self.dying_gasp.held = true,
            Err(PlatformError::Unsupported) => {
                self.dying_gasp.unsupported = true;
                out.events.push(Event::Note(
                    "the platform cannot hold a dying gasp frame: none is sent at a power failure".into(),
                ));
            }
            Err(error) => out.events.push(Event::Platform { operation: "set_dying_gasp", error }),
        }
    }

    fn refresh_status(&mut self, now: u64, p: &mut impl Platform, out: &mut Output) {
        let status = match p.mpcp_status() {
            Ok(status) => status,
            Err(error) => {
                if !self.status_failed {
                    out.events.push(Event::Platform { operation: "mpcp_status", error });
                }
                self.status_failed = true;
                return;
            }
        };
        self.status_failed = false;
        if status == self.mpcp {
            return;
        }
        if self.registered() {
            self.discovery.link_down();
            self.drop_provisioning(p, out);
        }
        self.mpcp = status;
        out.events.push(Event::Mpcp(status));
        if self.registered() && self.permissions.may_transmit() {
            self.discovery.link_up(now);
            out.events.push(Event::Discovery(self.discovery.state()));
        }
    }

    /// Undo what the OLT provisioned: the registration it belonged to is
    /// over.
    fn drop_provisioning(&mut self, p: &mut impl Platform, out: &mut Output) {
        if !self.permissions.may_transmit() {
            return;
        }
        let state = core::mem::take(&mut self.provisioning);
        for (&link, _) in state.traffic.iter().filter(|(_, on)| **on) {
            Self::check(out, "set_user_traffic", p.set_user_traffic(link, false));
        }
        for (&port, _) in state.user_ports.iter().filter(|(_, on)| **on) {
            Self::check(out, "set_user_port", p.set_user_port(port, false));
        }
        let mut ports: Vec<Object> = Vec::new();
        for (port, _) in &state.rules {
            if !ports.contains(port) {
                ports.push(*port);
                Self::check(out, "clear_rules", p.clear_rules(*port));
            }
        }
        if self.encryption.on {
            Self::check(out, "set_encryption", p.set_encryption(self.encryption.link, EncryptionMode::None));
        }
        self.encryption = Encryption::default();
        if self.dying_gasp.held {
            Self::check(out, "set_dying_gasp", p.set_dying_gasp(0, None));
        }
        self.dying_gasp.held = false;
        self.dying_gasp.offered = None;
    }

    /// Draw a key, install it in the slot the OLT is not using, send it.
    fn exchange_key(&mut self, now: u64, p: &mut impl Platform, out: &mut Output) {
        let link = self.encryption.link;
        self.encryption.due_at = Some(now + KEY_RETRY_MS);
        let key = match p.random_key() {
            Ok(key) => key,
            Err(error) => {
                out.events.push(Event::Platform { operation: "random_key", error });
                return;
            }
        };
        let key_number = match (p.rx_key_number(link), self.encryption.last_number) {
            (Some(in_use), _) => !in_use & 1,
            (None, Some(last)) => !last & 1,
            (None, None) => 0,
        };
        let installed = Self::check(out, "install_key", p.install_key(link, key_number, &key));
        if !installed && !self.cfg.policy.acknowledge_unapplied {
            return;
        }
        let message = KeyExchange { key_number, key: key.to_vec() };
        let Ok(frame) = message.frame(self.cfg.mac, self.discovery.flags()) else {
            return;
        };
        out.frames.push(frame);
        out.events.push(Event::KeyExchange { link, key_number });
        let enc = &mut self.encryption;
        enc.last_number = Some(key_number);
        enc.last_at = Some(now);
        enc.exchanges += 1;
        enc.due_at = (enc.expiry_s >= KEY_EXPIRY_MIN_S).then(|| now + u64::from(enc.expiry_s) * 1_000);
    }

    /// A frame was received (from its destination address, without FCS).
    pub fn on_frame(&mut self, now: u64, frame: &[u8], p: &mut impl Platform) -> Output {
        let mut out = Output::default();
        if !self.started {
            return out;
        }
        let incoming = match classify(frame, self.cfg.operator_oui) {
            Ok(incoming) => incoming,
            Err(_) => {
                out.events.push(Event::Ignored("not an OAMPDU"));
                return out;
            }
        };
        let header = *incoming.header();
        if header.source == self.cfg.mac {
            out.events.push(Event::Ignored("sent by this ONU"));
            return out;
        }
        if header.destination != MacAddr::SLOW_PROTOCOLS && header.destination != self.cfg.mac {
            out.events.push(Event::Ignored("not addressed to this ONU"));
            return out;
        }
        if !self.permissions.may_transmit() || !self.registered() {
            out.events.push(Event::Heard { from: header.source, what: self.describe(&incoming) });
            return self.seal(out);
        }
        if let Ok(pdu) = Pdu::parse(frame)
            && self.discovery.on_pdu(now, &pdu)
        {
            out.events.push(Event::Discovery(self.discovery.state()));
        }
        match incoming {
            Incoming::Information { .. } => {}
            Incoming::Dpoe { opcode, body, .. } => match opcode {
                Opcode::GetRequest => self.get(body, p, &mut out),
                Opcode::SetRequest => self.set(now, body, p, &mut out),
                Opcode::FileTransfer => self.file_transfer(now, body, &mut out),
                Opcode::KeyExchange => {
                    out.events.push(Event::Note("key exchange from the OLT ignored: the ONU supplies the keys".into()));
                }
                other => out.events.push(Event::Note(format!("DPoE opcode {:#04x} not handled", other.byte()))),
            },
            Incoming::Operator { message, .. } => self.operator(&header, message, &mut out),
            Incoming::Organization { oui: module::OUI, data, .. } => self.module_read(data, p, &mut out),
            Incoming::Organization { oui, data, .. } => {
                out.events.push(Event::Note(format!("OAM of organization {oui} not handled, {} bytes", data.len())));
            }
            Incoming::Other { .. } => {
                out.events.push(Event::Note(format!("OAMPDU code {:#04x} not handled", header.code.byte())));
            }
        }
        self.run(now, p, &mut out);
        self.seal(out)
    }

    /// A one-line description of a frame, for a listen-only log.
    fn describe(&self, incoming: &Incoming<'_>) -> String {
        let dialect = self.cfg.dialect;
        match incoming {
            Incoming::Information { header, data } => match info::local_info(data) {
                Some(i) => format!(
                    "information, flags {:#06x}, {} peer, OUI {}, largest OAMPDU {}",
                    header.flags.0,
                    if i.is_active() { "active" } else { "passive" },
                    i.oui,
                    i.pdu_config
                ),
                None => format!("information, flags {:#06x}, no local TLV", header.flags.0),
            },
            Incoming::Dpoe { opcode: Opcode::GetRequest, body, .. } => {
                let mut text = String::from("DPoE get:");
                for item in Requests::new(body, dialect).map_while(Result::ok) {
                    match item {
                        Requested::Object(t) => text.push_str(&format!(" [{}]", Object::from_tlv(&t))),
                        Requested::Variable(v) => text.push_str(&format!(" {v}")),
                    }
                }
                text
            }
            Incoming::Dpoe { opcode: Opcode::SetRequest, body, .. } => {
                let mut text = String::from("DPoE set:");
                for t in Tlvs::new(body, dialect).map_while(Result::ok) {
                    if t.variable.is_object() {
                        text.push_str(&format!(" [{}]", Object::from_tlv(&t)));
                    } else {
                        text.push_str(&format!(" {}", t.variable));
                    }
                }
                text
            }
            Incoming::Dpoe { opcode, body, .. } => format!("DPoE opcode {:#04x}, {} bytes", opcode.byte(), body.len()),
            Incoming::Operator { message: Ok(m), .. } => match m.kind {
                operator::kind::OLT_NAME => {
                    format!("operator OAM type 1, OLT name \"{}\"", printable(operator::olt_name(m.body)))
                }
                operator::kind::MAC_LIST => {
                    format!("operator OAM type 5, {} entries", operator::mac_list(m.body).count())
                }
                kind => format!("operator OAM type {kind:#x}, {} body bytes", m.body.len()),
            },
            Incoming::Operator { message: Err(_), .. } => String::from("operator OAM, malformed"),
            Incoming::Organization { oui, data, .. } => format!("OAM of organization {oui}, {} bytes", data.len()),
            Incoming::Other { header } => format!("OAMPDU code {:#04x}", header.code.byte()),
        }
    }

    /// The value of `variable` on `object`, when the agent has one.
    fn read(&self, object: Object, variable: Variable, p: &mut impl Platform) -> Option<Vec<u8>> {
        if let Some(value) = self.cfg.attribute(variable) {
            return Some(value.to_vec());
        }
        let link = link_of(object);
        match (variable.branch, variable.leaf) {
            (branch::ATTRIBUTE, 0x0002) => Some(self.cfg.mac.octets().to_vec()),
            (branch::ATTRIBUTE, 0x000B) => self.provisioning.thresholds.get(&link)?.encode(),
            (branch::ATTRIBUTE, 0x000C) => {
                Some(vec![u8::from(self.provisioning.traffic.get(&link).copied().unwrap_or(false))])
            }
            (branch::ATTRIBUTE, 0x010D) => self.provisioning.queues.as_ref()?.encode(),
            (branch::ATTRIBUTE, 0x0401) => Some(self.encryption.expiry_s.to_be_bytes().to_vec()),
            (branch::ATTRIBUTE, 0x0605) => {
                self.provisioning.fec.get(&link).map(|(down, up)| vec![u8::from(*down), u8::from(*up)])
            }
            (branch::ATTRIBUTE, 0x0402) => Some(vec![if self.encryption.on { 2 } else { 0 }]),
            // What `09/0005` set, in its encoding: 1 disabled, 2 enabled. A
            // user port the OLT never set is in its default state, enabled.
            (branch::STD_ATTRIBUTE, PHY_ADMIN_STATE) => (object.kind == ObjectKind::UserPort).then(|| {
                let enabled = self.provisioning.user_ports.get(&object.instance).copied().unwrap_or(true);
                u32::from(if enabled { 2u8 } else { 1 }).to_be_bytes().to_vec()
            }),
            (branch::ATTRIBUTE, leaf @ 0x021D..=0x0221) => match p.optical_monitor() {
                Some(m) => {
                    let words = [m.temperature, m.supply_voltage, m.tx_bias, m.tx_power, m.rx_power];
                    Some(u64::from(words[usize::from(leaf - 0x021D)]).to_be_bytes().to_vec())
                }
                None if self.cfg.policy.zero_missing_counters => Some(vec![0; 8]),
                None => None,
            },
            _ if dict::is_counter(variable) => match p.counter(object, variable) {
                Some(n) => Some(n.to_be_bytes().to_vec()),
                None if self.cfg.policy.zero_missing_counters => Some(vec![0; 8]),
                None => None,
            },
            _ => None,
        }
    }

    /// Answer a Get Request: object contexts echoed, each variable answered
    /// with its value or with a code.
    fn get(&mut self, body: &[u8], p: &mut impl Platform, out: &mut Output) {
        let mut w = ListWriter::for_frame(self.cfg.dialect);
        let mut object = Object::ONU;
        let mut answered = 0;
        for item in Requests::new(body, self.cfg.dialect) {
            let variable = match item {
                Err(_) => {
                    out.events.push(Event::Malformed("get request"));
                    break;
                }
                Ok(Requested::Object(t)) => {
                    if w.raw(t.raw).is_err() {
                        break;
                    }
                    object = Object::from_tlv(&t);
                    continue;
                }
                Ok(Requested::Variable(v)) => v,
            };
            let (written, code) = if variable == rule::ATTRIBUTE && is_port(object) {
                // The rules of the port: as many containers as they have parts.
                match self.rule_list(object, ListWriter::FRAME_LIMIT.saturating_sub(w.len())) {
                    Some(list) => (w.raw(&list).is_ok(), status::OK),
                    None => (w.code(variable, status::TOO_LONG).is_ok(), status::TOO_LONG),
                }
            } else {
                match self.read(object, variable, p).filter(|v| (1..=128).contains(&v.len())) {
                    Some(value) => match w.value(variable, &value) {
                        Ok(()) => (true, status::OK),
                        // No room left for the value, or no encoding for it.
                        Err(_) => (w.code(variable, status::TOO_LONG).is_ok(), status::TOO_LONG),
                    },
                    None => (w.code(variable, status::UNSUPPORTED).is_ok(), status::UNSUPPORTED),
                }
            };
            if !written {
                out.events.push(Event::Note(format!("get response full: {variable} and what follows not answered")));
                break;
            }
            answered += 1;
            out.events.push(Event::Get { object, variable, status: code });
        }
        if answered == 0 {
            return;
        }
        if let Ok(frame) = dpoe::frame(self.cfg.mac, self.discovery.flags(), Opcode::GetResponse, &w.finish()) {
            out.frames.push(frame);
        }
    }

    /// Answer a Set Request: object contexts echoed, each container
    /// answered with a status.
    fn set(&mut self, now: u64, body: &[u8], p: &mut impl Platform, out: &mut Output) {
        let mut w = ListWriter::for_frame(self.cfg.dialect);
        let mut object = Object::ONU;
        let mut answered = 0;
        for tlv in Tlvs::new(body, self.cfg.dialect) {
            let Ok(tlv) = tlv else {
                out.events.push(Event::Malformed("set request"));
                break;
            };
            if tlv.variable.is_object() {
                if w.raw(tlv.raw).is_err() {
                    break;
                }
                object = Object::from_tlv(&tlv);
                continue;
            }
            // Nothing is applied that cannot be answered.
            if w.len() + 4 > ListWriter::FRAME_LIMIT {
                out.events
                    .push(Event::Note(format!("set response full: {} and what follows not applied", tlv.variable)));
                break;
            }
            let mut code = self.apply(now, object, &tlv, p, out);
            if w.code(tlv.variable, code).is_err() {
                // A configured status that is not a code.
                code = status::UNDETERMINED;
                if w.code(tlv.variable, code).is_err() {
                    break;
                }
            }
            answered += 1;
            out.events.push(Event::Set { object, variable: tlv.variable, status: code });
        }
        if answered == 0 {
            return;
        }
        if let Ok(frame) = dpoe::frame(self.cfg.mac, self.discovery.flags(), Opcode::SetResponse, &w.finish()) {
            out.frames.push(frame);
        }
    }

    /// Carry out one container of a Set. Returns the status to answer.
    fn apply(&mut self, now: u64, object: Object, tlv: &Tlv<'_>, p: &mut impl Platform, out: &mut Output) -> u8 {
        let value = tlv.payload.value();
        // A settable variable that nothing acts upon.
        let unhandled =
            if self.cfg.policy.unhandled_set == UnhandledSet::Acknowledge { status::OK } else { status::UNSUPPORTED };
        let Some(handler) = SET_HANDLERS.iter().find(|(v, _)| *v == tlv.variable).map(|(_, h)| *h) else {
            let settable = matches!(dict::lookup(tlv.variable), Some(e) if e.access != Access::Read);
            return if settable { unhandled } else { status::UNSUPPORTED };
        };
        let link = link_of(object);
        match handler {
            Handler::EncryptionMode => match value {
                [0] => {
                    let st = self.applied(out, "set_encryption", p.set_encryption(link, EncryptionMode::None));
                    if st == status::OK {
                        self.encryption = Encryption::default();
                    }
                    st
                }
                [2] => {
                    let st = self.applied(out, "set_encryption", p.set_encryption(link, EncryptionMode::Downstream10G));
                    if st == status::OK {
                        let enc = &mut self.encryption;
                        enc.on = true;
                        enc.link = link;
                        if enc.exchanges == 0 {
                            enc.due_at = Some(now);
                        }
                    }
                    st
                }
                _ => status::BAD_PARAMETERS,
            },
            Handler::KeyExpiry => match value {
                [hi, lo] => {
                    let seconds = u16::from_be_bytes([*hi, *lo]);
                    if (1..KEY_EXPIRY_MIN_S).contains(&seconds) {
                        return status::BAD_PARAMETERS;
                    }
                    let enc = &mut self.encryption;
                    enc.expiry_s = seconds;
                    if let Some(last) = enc.last_at {
                        enc.due_at = (seconds >= KEY_EXPIRY_MIN_S).then(|| last + u64::from(seconds) * 1_000);
                    }
                    status::OK
                }
                _ => status::BAD_PARAMETERS,
            },
            // One byte for the downstream, one for the upstream: 0 off, 1 on.
            Handler::FecMode => match value {
                [down @ (0 | 1), up @ (0 | 1), ..] => match p.set_fec(link, *down == 1, *up == 1) {
                    // The hardware has no say in its FEC.
                    Err(PlatformError::Unsupported) => unhandled,
                    result => {
                        let st = self.applied(out, "set_fec", result);
                        if st == status::OK {
                            self.provisioning.fec.insert(link, (*down == 1, *up == 1));
                        }
                        st
                    }
                },
                _ => status::BAD_PARAMETERS,
            },
            Handler::QueueConfig => match QueueConfig::parse(value) {
                Ok(config) => {
                    let st = self.applied(out, "set_queue_config", p.set_queue_config(&config));
                    if st == status::OK {
                        self.provisioning.queues = Some(config);
                    }
                    st
                }
                Err(_) => status::BAD_PARAMETERS,
            },
            Handler::ReportThresholds => match ReportThresholds::parse(value) {
                Ok(thresholds) => {
                    let st = self.applied(out, "set_report_thresholds", p.set_report_thresholds(link, &thresholds));
                    if st == status::OK {
                        self.provisioning.thresholds.insert(link, thresholds);
                    }
                    st
                }
                Err(_) => status::BAD_PARAMETERS,
            },
            Handler::RulePart => match Part::parse(value).and_then(|part| self.provisioning.assembler.push(part)) {
                Ok(()) => status::OK,
                Err(_) => {
                    self.provisioning.assembler.reset();
                    status::BAD_PARAMETERS
                }
            },
            Handler::RuleAdd | Handler::RuleDelete => {
                let rule = self.provisioning.assembler.take();
                let (Ok(rule), true) = (rule, is_port(object)) else {
                    return status::BAD_PARAMETERS;
                };
                if handler == Handler::RuleAdd {
                    // Checked against itself and the queues before the
                    // hardware sees it.
                    let description = match PortRule::translate(object, &rule, self.provisioning.queues.as_ref()) {
                        Ok(translated) => Ok(translated.to_string()),
                        Err(refusal @ Refusal::Invalid(_)) => {
                            out.events.push(Event::Note(format!("{object}: {refusal}")));
                            return status::BAD_PARAMETERS;
                        }
                        Err(refusal) => Err(format!("{object} ingress, precedence {}: {refusal}", rule.precedence)),
                    };
                    let translated = description.is_ok();
                    let result = p.add_rule(object, &rule);
                    let (st, enforced) = self.rule_applied(out, "add_rule", result, translated);
                    if st == status::OK {
                        let description = description.unwrap_or_else(|text| text);
                        out.events.push(Event::Rule { description, enforced });
                        self.provisioning.rules.push((object, rule));
                    }
                    st
                } else {
                    let (st, _) = self.rule_applied(out, "delete_rule", p.delete_rule(object, &rule), true);
                    if st == status::OK {
                        self.provisioning.rules.retain(|(port, r)| !(*port == object && *r == rule));
                    }
                    st
                }
            }
            Handler::RuleClear => {
                self.provisioning.assembler.reset();
                if !is_port(object) {
                    return status::BAD_PARAMETERS;
                }
                let (st, _) = self.rule_applied(out, "clear_rules", p.clear_rules(object), true);
                if st == status::OK {
                    self.provisioning.rules.retain(|(port, _)| *port != object);
                }
                st
            }
            Handler::PortAdmin => {
                if object.kind != ObjectKind::UserPort {
                    return status::UNSUPPORTED;
                }
                let enabled = match value.last() {
                    Some(2) => true,
                    Some(1) => false,
                    _ => return status::BAD_PARAMETERS,
                };
                let st = self.applied(out, "set_user_port", p.set_user_port(object.instance, enabled));
                if st == status::OK {
                    self.provisioning.user_ports.insert(object.instance, enabled);
                }
                st
            }
            Handler::TrafficOn | Handler::TrafficOff => {
                let enabled = handler == Handler::TrafficOn;
                let st = self.applied(out, "set_user_traffic", p.set_user_traffic(link, enabled));
                if st == status::OK {
                    self.provisioning.traffic.insert(link, enabled);
                }
                st
            }
            Handler::LaserOff => {
                let raw = match value {
                    [] => 0,
                    [b] => u16::from(*b),
                    [.., hi, lo] => u16::from_be_bytes([*hi, *lo]),
                };
                let laser = match raw {
                    0 => Laser::On,
                    0xFFFF => Laser::Off,
                    n => Laser::OffFor(n),
                };
                // Off is always obeyed; on needs the laser permission.
                if laser == Laser::On && !self.permissions.may_fire_laser() {
                    out.events.push(Event::LaserRequest { laser, applied: false });
                    return status::OK;
                }
                let st = self.applied(out, "set_laser", p.set_laser(laser));
                out.events.push(Event::LaserRequest { laser, applied: st == status::OK });
                st
            }
            Handler::Reset => match self.cfg.policy.reset {
                ResetPolicy::Refuse(code) => {
                    out.events.push(Event::ResetRequest { honored: false });
                    code
                }
                ResetPolicy::AcknowledgeOnly => {
                    out.events.push(Event::ResetRequest { honored: false });
                    status::OK
                }
                ResetPolicy::Honor => {
                    let honored = Self::check(out, "reset", p.reset());
                    out.events.push(Event::ResetRequest { honored });
                    if honored { status::OK } else { status::HARDWARE_FAILURE }
                }
            },
        }
    }

    /// True when one more refusal may be sent in the current second.
    fn file_budget(&mut self, now: u64) -> bool {
        let second = now / 1_000;
        if self.file_window.0 != second {
            self.file_window = (second, 0);
        }
        self.file_window.1 += 1;
        self.file_window.1 <= FILE_REFUSALS_PER_SECOND
    }

    /// A file transfer message: refused, whatever it carries. Nothing
    /// received this way is kept.
    fn file_transfer(&mut self, now: u64, body: &[u8], out: &mut Output) {
        let (what, block) = match FileTransfer::parse(body) {
            Err(_) => {
                out.events.push(Event::Malformed("file transfer message"));
                return;
            }
            Ok(FileTransfer::WriteRequest { name }) => (format!("write request for \"{}\"", printable(name)), 0),
            Ok(FileTransfer::Data { block, data }) => (format!("data block {block}, {} bytes", data.len()), block),
            Ok(FileTransfer::Ack { .. }) | Ok(FileTransfer::Other { .. }) => {
                out.events.push(Event::Note("file transfer message ignored".into()));
                return;
            }
        };
        let policy = self.cfg.policy.file_transfer;
        let code = match policy {
            FileTransferPolicy::Refuse(code) if self.file_budget(now) => {
                // A refusal never carries the success code.
                Some(if code == response::OK { response::NO_ACCESS } else { code })
            }
            _ => None,
        };
        if let Some(code) = code {
            let nack = FileTransfer::Ack { block, code };
            if let Ok(frame) = nack.frame(self.cfg.mac, self.discovery.flags()) {
                out.frames.push(frame);
            }
        }
        out.events.push(Event::FileTransferRefused { what, code });
    }

    /// A message of the chip vendor's extended OAM: a read of the optical
    /// module is answered with its bytes, or with a failure when the
    /// platform cannot read them; any other message is only logged.
    fn module_read(&mut self, data: &[u8], p: &mut impl Platform, out: &mut Output) {
        let Some(request) = ReadRequest::parse(data) else {
            let opcode = data.first().copied().unwrap_or(0);
            out.events.push(Event::Note(format!("chip vendor OAM opcode {opcode:#04x} not handled")));
            return;
        };
        let mut bytes = Vec::new();
        let read = match request.first_page_range() {
            Some((offset, len)) => {
                bytes.resize(len, 0);
                match p.read_module(offset, &mut bytes) {
                    Ok(()) => true,
                    // A platform without access to the module: not a fault.
                    Err(PlatformError::Unsupported) => false,
                    Err(error) => {
                        out.events.push(Event::Platform { operation: "read_module", error });
                        false
                    }
                }
            }
            None => false,
        };
        if let Ok(frame) = request.response_frame(self.cfg.mac, self.discovery.flags(), read.then_some(&bytes[..])) {
            out.frames.push(frame);
        }
        out.events.push(Event::Note(format!(
            "optical module read, selector {}, {} bytes at {:#x}: {}",
            request.selector,
            request.length,
            request.address,
            if read { "answered" } else { "answered as failed" }
        )));
    }

    /// A message of the operator's private OAM. Only a request addressed to
    /// this link is answered, and only as the answer table says.
    fn operator(&mut self, header: &Header, message: Result<Message<'_>, operator::Malformed>, out: &mut Output) {
        let (Ok(m), Some(oui)) = (message, self.cfg.operator_oui) else {
            out.events.push(Event::Malformed("operator message"));
            return;
        };
        let addressed = header.flags != Flags::NONE;
        let reply = if addressed { self.cfg.operator_answers.reply(&m) } else { None };
        let mut answered = false;
        if let Some(data) = reply
            && let Ok(frame) = pdu::build_organization(self.cfg.mac, self.discovery.flags(), oui, &data)
        {
            out.frames.push(frame);
            answered = true;
        }
        out.events.push(Event::Operator { kind: m.kind, response: m.response, addressed, answered });
    }
}
