//! The platforms the daemon can run on.
//!
//! - [`Kernel`]: the EPON MAC of the unit, through the control interface of
//!   its kernel driver ([`crate::epon`]). The driver gates the transmitter
//!   on its own and only lets go for a session that proved which unit it
//!   drives; this platform opens that session with exactly the rights the
//!   daemon was started with, and keeps it alive from the main loop: a
//!   daemon that hangs or dies loses it, and the port goes dark.
//! - [`Detached`]: nothing is known and nothing can be done. Enough to
//!   listen.
//! - [`Bench`]: nothing is done either, but every request succeeds and the
//!   link counts as registered, so that the whole dialogue can be exercised
//!   against a peer on a plain Ethernet segment. Each request is kept as a
//!   line of text for the log.

use crate::epon::{self, Client, Refusal, Transport};
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::queue::{QueueConfig, ReportThresholds};
use dpoe_oam::dpoe::rule::Rule;
use onu_oam::{EncryptionMode, Key, Laser, MpcpStatus, Permissions, Platform, PlatformError};
use std::io::Read;

/// 16 bytes from the kernel's random source.
fn kernel_random() -> Result<Key, PlatformError> {
    let mut key = [0u8; 16];
    let mut source = std::fs::File::open("/dev/urandom").map_err(|_| PlatformError::Failed)?;
    source.read_exact(&mut key).map_err(|_| PlatformError::Failed)?;
    Ok(key)
}

/// No hardware binding.
#[derive(Clone, Copy, Debug, Default)]
pub struct Detached;

impl Platform for Detached {
    fn mpcp_status(&mut self) -> Result<MpcpStatus, PlatformError> {
        Ok(MpcpStatus::Unregistered)
    }

    fn set_mpcp_registration(&mut self, _enabled: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn set_laser(&mut self, _laser: Laser) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn random_key(&mut self) -> Result<Key, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn install_key(&mut self, _link: u8, _key_number: u8, _key: &Key) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn set_encryption(&mut self, _link: u8, _mode: EncryptionMode) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn set_queue_config(&mut self, _config: &QueueConfig) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn set_report_thresholds(&mut self, _link: u8, _thresholds: &ReportThresholds) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn add_rule(&mut self, _port: Object, _rule: &Rule) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn delete_rule(&mut self, _port: Object, _rule: &Rule) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn clear_rules(&mut self, _port: Object) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn set_user_port(&mut self, _port: u8, _enabled: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn set_user_traffic(&mut self, _link: u8, _enabled: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }
}

/// A line of the trace for a dying gasp frame handed over or dropped.
fn dying_gasp_text(link: u8, frame: Option<&[u8]>) -> String {
    match frame {
        Some(frame) => format!("dying gasp frame of link {link}: {} bytes", frame.len()),
        None => format!("dying gasp frame of link {link} dropped"),
    }
}

/// A bench without hardware.
#[derive(Clone, Debug, Default)]
pub struct Bench {
    /// What was asked since the trace was last taken.
    trace: Vec<String>,
}

impl Bench {
    /// The requests received since the last call, as text.
    pub fn take_trace(&mut self) -> Vec<String> {
        std::mem::take(&mut self.trace)
    }

    fn note(&mut self, text: String) -> Result<(), PlatformError> {
        self.trace.push(text);
        Ok(())
    }
}

impl Platform for Bench {
    fn mpcp_status(&mut self) -> Result<MpcpStatus, PlatformError> {
        Ok(MpcpStatus::Registered { llid: 0 })
    }

    fn set_mpcp_registration(&mut self, enabled: bool) -> Result<(), PlatformError> {
        self.note(format!("MPCP registration {}", if enabled { "armed" } else { "disarmed" }))
    }

    fn set_laser(&mut self, laser: Laser) -> Result<(), PlatformError> {
        self.note(format!("transmitter {laser:?}"))
    }

    fn set_dying_gasp(&mut self, link: u8, frame: Option<&[u8]>) -> Result<(), PlatformError> {
        self.note(dying_gasp_text(link, frame))
    }

    fn random_key(&mut self) -> Result<Key, PlatformError> {
        kernel_random()
    }

    fn install_key(&mut self, link: u8, key_number: u8, _key: &Key) -> Result<(), PlatformError> {
        self.note(format!("key installed: link {link}, slot {key_number}"))
    }

    fn set_encryption(&mut self, link: u8, mode: EncryptionMode) -> Result<(), PlatformError> {
        self.note(format!("encryption of link {link}: {mode:?}"))
    }

    fn set_fec(&mut self, link: u8, downstream: bool, upstream: bool) -> Result<(), PlatformError> {
        self.note(format!("FEC of link {link}: downstream {downstream}, upstream {upstream}"))
    }

    fn set_queue_config(&mut self, config: &QueueConfig) -> Result<(), PlatformError> {
        self.note(format!("queues: links {:?}, user ports {:?}", config.links, config.ports))
    }

    fn set_report_thresholds(&mut self, link: u8, thresholds: &ReportThresholds) -> Result<(), PlatformError> {
        self.note(format!("report thresholds of link {link}: {:?}", thresholds.sets))
    }

    fn add_rule(&mut self, port: Object, rule: &Rule) -> Result<(), PlatformError> {
        let vlans: Vec<u16> = rule.vlan_ids().collect();
        self.note(format!(
            "rule added on {port}: precedence {}, VLANs {vlans:?}, {} clause(s), {} result(s)",
            rule.precedence,
            rule.clauses.len(),
            rule.results.len()
        ))
    }

    fn delete_rule(&mut self, port: Object, rule: &Rule) -> Result<(), PlatformError> {
        self.note(format!("rule deleted on {port}: precedence {}", rule.precedence))
    }

    fn clear_rules(&mut self, port: Object) -> Result<(), PlatformError> {
        self.note(format!("rules cleared on {port}"))
    }

    fn set_user_port(&mut self, port: u8, enabled: bool) -> Result<(), PlatformError> {
        self.note(format!("user port {port} {}", if enabled { "enabled" } else { "disabled" }))
    }

    fn set_user_traffic(&mut self, link: u8, enabled: bool) -> Result<(), PlatformError> {
        self.note(format!("user traffic of link {link} {}", if enabled { "enabled" } else { "disabled" }))
    }
}

/// Downstream queues of the user port, in the forwarding engine.
const USER_PORT_QUEUES: usize = 8;

/// The session timeout asked of the driver, in milliseconds. The main loop
/// shows up every 100 ms or so.
pub const SESSION_TIMEOUT_MS: u32 = 3_000;

/// The EPON MAC of the unit, behind its kernel driver.
#[derive(Debug)]
pub struct Kernel<T> {
    client: Client<T>,
    /// A session is open: the daemon may change something.
    session: bool,
    /// The state machine wants the transmitter released. The driver
    /// releases it when registration is armed, not before.
    laser_wanted: bool,
    /// The administrative state of the user port. The driver has no gate of
    /// its own for it: a disabled user port holds the user traffic of every
    /// link closed.
    user_port: bool,
    /// The links whose user traffic the state machine opened, one bit each.
    traffic_wanted: u32,
    /// The MAC was registered at the last look.
    registered: bool,
    trace: Vec<String>,
}

impl<T: Transport> Kernel<T> {
    /// Binds to the driver with the rights of `permissions`: no session to
    /// listen, a session to configure, a session unlocked with the station
    /// address `mac` to arm the transmitter. A right the driver does not
    /// grant is an error.
    pub fn open(transport: T, permissions: Permissions, mac: [u8; 6]) -> Result<Self, String> {
        let mut client = Client::connect(transport).map_err(|e| format!("EPON driver: {e}"))?;
        let status = client.status().map_err(|e| format!("EPON driver: {e}"))?;
        if !status.up {
            return Err(format!(
                "EPON driver: the PON port is down (transmit gates open without cause: {:#x})",
                status.tripped
            ));
        }
        let mut trace = Vec::new();
        let session = permissions.may_transmit();
        if session {
            let unlock = permissions.may_fire_laser().then_some(mac);
            client
                .open(Some(SESSION_TIMEOUT_MS), unlock)
                .map_err(|e| format!("EPON driver: control session refused: {e}"))?;
            trace.push(format!(
                "control session open, transmission {}",
                if unlock.is_some() { "UNLOCKED" } else { "locked" }
            ));
        }
        Ok(Self { client, session, laser_wanted: false, user_port: true, traffic_wanted: 0, registered: false, trace })
    }

    pub fn take_trace(&mut self) -> Vec<String> {
        std::mem::take(&mut self.trace)
    }

    /// The state of the port, as the driver reports it.
    pub fn status(&mut self) -> Result<epon::Status, epon::Error> {
        self.client.status()
    }

    fn done(&mut self, what: &str, result: Result<(), epon::Error>) -> Result<(), PlatformError> {
        match result {
            Ok(()) => {
                self.trace.push(what.to_string());
                Ok(())
            }
            Err(e) => {
                if matches!(e, epon::Error::Refused(Refusal::NoSession)) {
                    // The dead man's switch fired: nothing more can be
                    // changed, and nothing is open any more.
                    self.session = false;
                }
                self.trace.push(format!("{what}: {e}"));
                Err(PlatformError::Failed)
            }
        }
    }

    /// A change needs a session; without one the daemon only listens.
    fn changing(&self) -> Result<(), PlatformError> {
        if self.session { Ok(()) } else { Err(PlatformError::Unsupported) }
    }
}

impl<T: Transport> Platform for Kernel<T> {
    fn mpcp_status(&mut self) -> Result<MpcpStatus, PlatformError> {
        // Called from every turn of the main loop: this is the sign of
        // life the driver wants from the owner of the session.
        if self.session {
            let alive = self.client.keepalive();
            if alive.is_err() {
                self.done("keep-alive", alive)?;
            }
        }
        let status = self.client.status().map_err(|_| PlatformError::Failed)?;
        if status.registered != self.registered {
            // The driver closes the user traffic of a link when its
            // registration ends, and a new one starts closed: what an
            // earlier registration opened is not wanted any more, and the
            // user port must not open it again before the OLT asks.
            self.traffic_wanted = 0;
        }
        if status.registered && !self.registered && !self.user_port {
            // A new registration starts with the user port in its default
            // state: the OLT disables it again if it wants to.
            self.user_port = true;
            self.trace.push("new registration: user port 0 back to enabled".to_string());
        }
        self.registered = status.registered;
        Ok(if status.registered { MpcpStatus::Registered { llid: status.llid } } else { MpcpStatus::Unregistered })
    }

    fn set_mpcp_registration(&mut self, enabled: bool) -> Result<(), PlatformError> {
        self.changing()?;
        let result = self.client.set_registration(0, enabled);
        self.done(if enabled { "MPCP registration armed" } else { "MPCP registration disarmed" }, result)?;
        if enabled && !self.laser_wanted {
            // Arming releases the transmitter; the state machine did not
            // ask for that.
            let result = self.client.set_laser(false);
            self.done("transmitter held off", result)?;
        }
        Ok(())
    }

    fn set_laser(&mut self, laser: Laser) -> Result<(), PlatformError> {
        self.changing()?;
        self.laser_wanted = laser == Laser::On;
        if self.laser_wanted {
            let armed = self.client.status().map_err(|_| PlatformError::Failed)?.armed;
            if !armed {
                self.trace.push("transmitter to be released when registration is armed".to_string());
                return Ok(());
            }
        }
        let result = self.client.set_laser(self.laser_wanted);
        self.done(if self.laser_wanted { "transmitter released" } else { "transmitter held off" }, result)
    }

    /// The driver holds the frame for as long as the session lasts. One
    /// that predates the command answers it as unknown: unsupported.
    fn set_dying_gasp(&mut self, link: u8, frame: Option<&[u8]>) -> Result<(), PlatformError> {
        self.changing()?;
        let result = self.client.set_dying_gasp(link, frame);
        let what = dying_gasp_text(link, frame);
        if matches!(result, Err(epon::Error::Refused(Refusal::NotBuilt))) {
            self.trace.push(format!("{what}: the driver has no dying gasp command"));
            return Err(PlatformError::Unsupported);
        }
        self.done(&what, result)
    }

    fn random_key(&mut self) -> Result<Key, PlatformError> {
        kernel_random()
    }

    fn install_key(&mut self, link: u8, key_number: u8, key: &Key) -> Result<(), PlatformError> {
        self.changing()?;
        let result = self.client.set_key(link, key_number, key);
        self.done(&format!("key installed: link {link}, slot {key_number}"), result)
    }

    fn set_encryption(&mut self, link: u8, mode: EncryptionMode) -> Result<(), PlatformError> {
        self.changing()?;
        let result = self.client.set_encryption(link, mode == EncryptionMode::Downstream10G);
        self.done(&format!("encryption of link {link}: {mode:?}"), result)
    }

    fn set_fec(&mut self, link: u8, downstream: bool, upstream: bool) -> Result<(), PlatformError> {
        self.changing()?;
        let result = self.client.set_fec(Some(upstream), Some(downstream));
        self.done(&format!("FEC of link {link}: downstream {downstream}, upstream {upstream}"), result)
    }

    /// The driver gives each link a fixed set of upstream queues, and the
    /// forwarding engine each user port a fixed set of downstream queues:
    /// a configuration that fits them is accepted, and its sizes are not
    /// applied.
    fn set_queue_config(&mut self, config: &QueueConfig) -> Result<(), PlatformError> {
        self.changing()?;
        let queues = usize::from(self.client.status().map_err(|_| PlatformError::Failed)?.up_queues);
        if queues == 0 {
            // A driver that does not set the upstream path up.
            return Err(PlatformError::Unsupported);
        }
        let fits = config.links.len() <= 1
            && config.links.iter().all(|l| l.len() <= queues)
            && config.ports.len() <= 1
            && config.ports.iter().all(|p| p.len() <= USER_PORT_QUEUES);
        if !fits {
            self.trace.push(format!(
                "queues: links {:?}, user ports {:?}: more than the {queues} queues of the one link",
                config.links, config.ports
            ));
            return Err(PlatformError::Failed);
        }
        self.trace.push(format!(
            "queues: links {:?}, user ports {:?}: within the fixed queues, sizes not applied",
            config.links, config.ports
        ));
        Ok(())
    }

    /// The hardware has one threshold per queue set, and four sets: the
    /// values are taken in the order of the container.
    fn set_report_thresholds(&mut self, link: u8, thresholds: &ReportThresholds) -> Result<(), PlatformError> {
        self.changing()?;
        let values: Vec<u16> = thresholds.sets.iter().flatten().copied().take(epon::QUEUE_SETS).collect();
        let result = self.client.set_report_thresholds(link, &values);
        self.done(&format!("report thresholds of link {link}: {values:04x?}"), result)
    }

    // Classification rules belong to the forwarding engine, whose driver
    // has no classifier interface. A rule reaches a platform checked and
    // translatable by `onu_oam::classifier::PortRule`: that is the form a
    // classifier would be programmed from.

    fn add_rule(&mut self, _port: Object, _rule: &Rule) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn delete_rule(&mut self, _port: Object, _rule: &Rule) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn clear_rules(&mut self, _port: Object) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    /// The unit has one user port. Disabling it closes the user traffic of
    /// every link that has it open; enabling it opens it again. Whatever
    /// the OLT asks in between is kept and applied when the port comes back.
    fn set_user_port(&mut self, port: u8, enabled: bool) -> Result<(), PlatformError> {
        self.changing()?;
        let state = if enabled { "enabled" } else { "disabled" };
        if port != 0 {
            self.trace.push(format!("user port {port} {state}: the unit has one user port, 0"));
            return Err(PlatformError::Failed);
        }
        if enabled == self.user_port {
            self.trace.push(format!("user port 0 {state}, as it was"));
            return Ok(());
        }
        let wanted = self.traffic_wanted;
        for link in (0..32u8).filter(|l| wanted & 1 << l != 0) {
            let result = self.client.set_traffic(link, enabled);
            let gate = if enabled { "opened again" } else { "held closed" };
            self.done(&format!("user port 0 {state}: user traffic of link {link} {gate}"), result)?;
        }
        if self.traffic_wanted == 0 {
            self.trace.push(format!("user port 0 {state}: no user traffic open"));
        }
        self.user_port = enabled;
        Ok(())
    }

    fn set_user_traffic(&mut self, link: u8, enabled: bool) -> Result<(), PlatformError> {
        self.changing()?;
        if link >= 32 {
            return Err(PlatformError::Failed);
        }
        if enabled && !self.user_port {
            self.traffic_wanted |= 1 << link;
            self.trace.push(format!("user traffic of link {link} enabled, held closed: user port 0 disabled"));
            return Ok(());
        }
        let result = self.client.set_traffic(link, enabled);
        self.done(&format!("user traffic of link {link} {}", if enabled { "enabled" } else { "disabled" }), result)?;
        if enabled {
            self.traffic_wanted |= 1 << link;
        } else {
            self.traffic_wanted &= !(1 << link);
        }
        Ok(())
    }
}

/// The platform the daemon runs on.
#[derive(Debug)]
pub enum Hardware {
    Detached(Detached),
    Bench(Bench),
    /// The session ends with the socket: when this value is dropped, or
    /// when the process dies, the driver closes whatever it had open.
    Kernel(Kernel<Box<dyn Transport>>),
}

impl Hardware {
    pub fn take_trace(&mut self) -> Vec<String> {
        match self {
            Self::Detached(_) => Vec::new(),
            Self::Bench(b) => b.take_trace(),
            Self::Kernel(k) => k.take_trace(),
        }
    }
}

macro_rules! forward {
    ($self:ident, $p:ident => $call:expr) => {
        match $self {
            Hardware::Detached($p) => $call,
            Hardware::Bench($p) => $call,
            Hardware::Kernel($p) => $call,
        }
    };
}

impl Platform for Hardware {
    fn mpcp_status(&mut self) -> Result<MpcpStatus, PlatformError> {
        forward!(self, p => p.mpcp_status())
    }

    fn set_mpcp_registration(&mut self, enabled: bool) -> Result<(), PlatformError> {
        forward!(self, p => p.set_mpcp_registration(enabled))
    }

    fn set_laser(&mut self, laser: Laser) -> Result<(), PlatformError> {
        forward!(self, p => p.set_laser(laser))
    }

    fn set_dying_gasp(&mut self, link: u8, frame: Option<&[u8]>) -> Result<(), PlatformError> {
        forward!(self, p => p.set_dying_gasp(link, frame))
    }

    fn random_key(&mut self) -> Result<Key, PlatformError> {
        forward!(self, p => p.random_key())
    }

    fn install_key(&mut self, link: u8, key_number: u8, key: &Key) -> Result<(), PlatformError> {
        forward!(self, p => p.install_key(link, key_number, key))
    }

    fn set_encryption(&mut self, link: u8, mode: EncryptionMode) -> Result<(), PlatformError> {
        forward!(self, p => p.set_encryption(link, mode))
    }

    fn set_fec(&mut self, link: u8, downstream: bool, upstream: bool) -> Result<(), PlatformError> {
        forward!(self, p => p.set_fec(link, downstream, upstream))
    }

    fn set_queue_config(&mut self, config: &QueueConfig) -> Result<(), PlatformError> {
        forward!(self, p => p.set_queue_config(config))
    }

    fn set_report_thresholds(&mut self, link: u8, thresholds: &ReportThresholds) -> Result<(), PlatformError> {
        forward!(self, p => p.set_report_thresholds(link, thresholds))
    }

    fn add_rule(&mut self, port: Object, rule: &Rule) -> Result<(), PlatformError> {
        forward!(self, p => p.add_rule(port, rule))
    }

    fn delete_rule(&mut self, port: Object, rule: &Rule) -> Result<(), PlatformError> {
        forward!(self, p => p.delete_rule(port, rule))
    }

    fn clear_rules(&mut self, port: Object) -> Result<(), PlatformError> {
        forward!(self, p => p.clear_rules(port))
    }

    fn set_user_port(&mut self, port: u8, enabled: bool) -> Result<(), PlatformError> {
        forward!(self, p => p.set_user_port(port, enabled))
    }

    fn set_user_traffic(&mut self, link: u8, enabled: bool) -> Result<(), PlatformError> {
        forward!(self, p => p.set_user_traffic(link, enabled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_detached_platform_does_nothing_and_says_so() {
        let mut p = Hardware::Detached(Detached);
        assert_eq!(p.mpcp_status(), Ok(MpcpStatus::Unregistered));
        assert_eq!(p.set_laser(Laser::Off), Err(PlatformError::Unsupported));
        assert_eq!(p.set_mpcp_registration(true), Err(PlatformError::Unsupported));
        assert_eq!(p.set_user_traffic(0, true), Err(PlatformError::Unsupported));
        assert_eq!(p.set_dying_gasp(0, None), Err(PlatformError::Unsupported));
        assert!(p.take_trace().is_empty());
    }

    #[test]
    fn the_bench_platform_traces_requests_without_the_key() {
        let mut p = Hardware::Bench(Bench::default());
        assert_eq!(p.mpcp_status(), Ok(MpcpStatus::Registered { llid: 0 }));
        let key = p.random_key().unwrap();
        p.install_key(0, 1, &key).unwrap();
        p.set_user_traffic(0, true).unwrap();
        let trace = p.take_trace();
        assert_eq!(trace, ["key installed: link 0, slot 1", "user traffic of link 0 enabled"]);
        assert!(p.take_trace().is_empty());
        // Two draws differ.
        assert_ne!(key, p.random_key().unwrap());
    }

    const MAC: [u8; 6] = [0x00, 0x00, 0x5e, 0x00, 0x53, 0x01];

    fn kernel(state: epon::sim::State) -> (Hardware, std::rc::Rc<std::cell::RefCell<epon::sim::State>>) {
        let transport = epon::sim::Kernel::new(state);
        let shared = transport.state.clone();
        let boxed: Box<dyn Transport> = Box::new(transport);
        let mut k = Kernel::open(boxed, Permissions::transmit_and_laser(), MAC).unwrap();
        k.set_laser(Laser::On).unwrap();
        k.set_mpcp_registration(true).unwrap();
        shared.borrow_mut().advance(100);
        assert!(matches!(k.mpcp_status(), Ok(MpcpStatus::Registered { .. })));
        k.take_trace();
        (Hardware::Kernel(k), shared)
    }

    fn tx_state() -> epon::sim::State {
        epon::sim::State { tx_built: true, tx_allowed: true, ..epon::sim::State::default() }
    }

    #[test]
    fn the_kernel_platform_passes_fec_and_report_thresholds_on() {
        let (mut p, shared) = kernel(tx_state());
        p.set_fec(0, false, true).unwrap();
        assert!(shared.borrow().fec_up && !shared.borrow().fec_down);
        // One threshold per queue set, at most four, in the order given.
        let one = ReportThresholds { values_per_set: 1, sets: vec![vec![0x1000], vec![0x2000]] };
        p.set_report_thresholds(0, &one).unwrap();
        assert_eq!(shared.borrow().thresholds, [0x1000, 0x2000, 0x8000, 0x8000]);
        let many = ReportThresholds { values_per_set: 3, sets: vec![vec![1, 2, 3], vec![4, 5, 6]] };
        p.set_report_thresholds(0, &many).unwrap();
        assert_eq!(shared.borrow().thresholds, [1, 2, 3, 4]);
        assert_eq!(
            p.take_trace(),
            [
                "FEC of link 0: downstream false, upstream true",
                "report thresholds of link 0: [1000, 2000]",
                "report thresholds of link 0: [0001, 0002, 0003, 0004]",
            ]
        );
        // What the driver refuses is a failure, with its reason.
        assert_eq!(p.set_report_thresholds(1, &one), Err(PlatformError::Failed));
        assert!(p.take_trace()[0].contains("not in a state"));
    }

    #[test]
    fn the_kernel_platform_accepts_the_queues_it_has() {
        let (mut p, _shared) = kernel(tx_state());
        let fits = QueueConfig { links: vec![vec![100; 8]], ports: vec![vec![100; 8]] };
        assert_eq!(p.set_queue_config(&fits), Ok(()));
        assert!(p.take_trace()[0].ends_with("sizes not applied"));
        for config in [
            QueueConfig { links: vec![vec![100; 9]], ports: Vec::new() },
            QueueConfig { links: vec![vec![100], vec![100]], ports: Vec::new() },
            QueueConfig { links: vec![vec![100]], ports: vec![vec![1; 9]] },
        ] {
            assert_eq!(p.set_queue_config(&config), Err(PlatformError::Failed));
        }
        // Rules are not the business of this driver.
        assert_eq!(p.clear_rules(Object::user_port(0)), Err(PlatformError::Unsupported));
    }

    #[test]
    fn the_user_port_gates_the_user_traffic() {
        let (mut p, shared) = kernel(tx_state());
        let commands = |shared: &std::rc::Rc<std::cell::RefCell<epon::sim::State>>| {
            shared.borrow().journal.iter().filter(|(c, _)| *c == epon::cmd::SET_TRAFFIC).count()
        };
        // The order of a line: the port disabled, the rules, the port
        // enabled, then the traffic. Nothing to close or open before it.
        p.set_user_port(0, false).unwrap();
        p.set_user_port(0, true).unwrap();
        assert_eq!(commands(&shared), 0);
        p.set_user_traffic(0, true).unwrap();
        assert_eq!((shared.borrow().traffic, commands(&shared)), (1, 1));
        // A port disabled in service closes the traffic, and opens it again.
        p.set_user_port(0, false).unwrap();
        assert_eq!(shared.borrow().traffic, 0);
        p.set_user_port(0, false).unwrap();
        p.set_user_port(0, true).unwrap();
        assert_eq!((shared.borrow().traffic, commands(&shared)), (1, 3));
        // Traffic enabled while the port is disabled waits for the port.
        p.set_user_traffic(0, false).unwrap();
        p.set_user_port(0, false).unwrap();
        p.set_user_traffic(0, true).unwrap();
        assert_eq!(shared.borrow().traffic, 0);
        p.set_user_port(0, true).unwrap();
        assert_eq!(shared.borrow().traffic, 1);
        // One user port only.
        assert_eq!(p.set_user_port(1, false), Err(PlatformError::Failed));
        assert_eq!(shared.borrow().traffic, 1);
        let trace = p.take_trace();
        assert!(trace.contains(&"user port 0 disabled: user traffic of link 0 held closed".to_string()), "{trace:?}");
        assert!(trace.contains(&"user traffic of link 0 enabled, held closed: user port 0 disabled".to_string()));
    }

    #[test]
    fn a_new_registration_starts_with_the_user_port_enabled() {
        let (mut p, shared) = kernel(tx_state());
        // The end of a registration: traffic closed, port disabled.
        p.set_user_port(0, false).unwrap();
        // The OLT goes away, then comes back.
        shared.borrow_mut().olt = false;
        shared.borrow_mut().registered = false;
        assert_eq!(p.mpcp_status(), Ok(MpcpStatus::Unregistered));
        shared.borrow_mut().olt = true;
        assert!(matches!(p.mpcp_status(), Ok(MpcpStatus::Registered { .. })));
        // An OLT that never touches the port opens the traffic.
        p.set_user_traffic(0, true).unwrap();
        assert_eq!(shared.borrow().traffic, 1);
    }

    #[test]
    fn the_user_port_opens_nothing_an_earlier_registration_had_open() {
        let (mut p, shared) = kernel(tx_state());
        let opens = |shared: &std::rc::Rc<std::cell::RefCell<epon::sim::State>>| {
            shared.borrow().journal.iter().filter(|(c, _)| *c == epon::cmd::SET_TRAFFIC).count()
        };
        assert!(matches!(p.mpcp_status(), Ok(MpcpStatus::Registered { .. })));
        p.set_user_traffic(0, true).unwrap();
        let before = opens(&shared);
        // The registration ends with the traffic open, and another starts.
        shared.borrow_mut().olt = false;
        shared.borrow_mut().registered = false;
        assert_eq!(p.mpcp_status(), Ok(MpcpStatus::Unregistered));
        shared.borrow_mut().olt = true;
        assert!(matches!(p.mpcp_status(), Ok(MpcpStatus::Registered { .. })));
        // The OLT disables then enables the port before it opens anything:
        // no traffic command reaches the driver.
        p.set_user_port(0, false).unwrap();
        p.set_user_port(0, true).unwrap();
        assert_eq!(opens(&shared), before);
    }

    /// An Event Notification OAMPDU from the unit with the Dying Gasp flag.
    fn gasp() -> Vec<u8> {
        let mut f = vec![0u8; 60];
        f[..6].copy_from_slice(&[0x01, 0x80, 0xc2, 0x00, 0x00, 0x02]);
        f[6..12].copy_from_slice(&MAC);
        f[12..18].copy_from_slice(&[0x88, 0x09, 0x03, 0x00, 0x56, 0x01]);
        f
    }

    #[test]
    fn the_kernel_platform_hands_the_dying_gasp_over() {
        let (mut p, shared) = kernel(tx_state());
        p.set_dying_gasp(0, Some(&gasp())).unwrap();
        assert_eq!(shared.borrow().dying_gasp, Some(gasp()));
        p.set_dying_gasp(0, None).unwrap();
        assert_eq!(shared.borrow().dying_gasp, None);
        assert_eq!(p.take_trace(), ["dying gasp frame of link 0: 60 bytes", "dying gasp frame of link 0 dropped"]);
        // What the driver refuses is a failure.
        assert_eq!(p.set_dying_gasp(0, Some(&gasp()[..17])), Err(PlatformError::Failed));
        assert!(p.take_trace()[0].ends_with("invalid argument"));
    }

    #[test]
    fn an_older_driver_leaves_the_dying_gasp_unsupported() {
        let (mut p, shared) = kernel(epon::sim::State { dying_gasp_command: false, ..tx_state() });
        assert_eq!(p.set_dying_gasp(0, Some(&gasp())), Err(PlatformError::Unsupported));
        assert!(p.take_trace()[0].ends_with("the driver has no dying gasp command"));
        // The session is intact: the port stays registered.
        assert!(matches!(p.mpcp_status(), Ok(MpcpStatus::Registered { .. })));
        assert!(shared.borrow().session.is_some());
    }

    #[test]
    fn without_a_session_the_kernel_platform_changes_nothing() {
        let transport: Box<dyn Transport> = Box::new(epon::sim::Kernel::new(tx_state()));
        let mut p = Kernel::open(transport, Permissions::LISTEN_ONLY, MAC).unwrap();
        let config = QueueConfig { links: vec![vec![100]], ports: Vec::new() };
        let thresholds = ReportThresholds { values_per_set: 1, sets: vec![vec![1]] };
        assert_eq!(p.set_fec(0, true, true), Err(PlatformError::Unsupported));
        assert_eq!(p.set_queue_config(&config), Err(PlatformError::Unsupported));
        assert_eq!(p.set_report_thresholds(0, &thresholds), Err(PlatformError::Unsupported));
        assert_eq!(p.set_dying_gasp(0, None), Err(PlatformError::Unsupported));
        assert!(p.take_trace().is_empty());
    }
}
