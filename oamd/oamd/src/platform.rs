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

    fn random_key(&mut self) -> Result<Key, PlatformError> {
        kernel_random()
    }

    fn install_key(&mut self, link: u8, key_number: u8, _key: &Key) -> Result<(), PlatformError> {
        self.note(format!("key installed: link {link}, slot {key_number}"))
    }

    fn set_encryption(&mut self, link: u8, mode: EncryptionMode) -> Result<(), PlatformError> {
        self.note(format!("encryption of link {link}: {mode:?}"))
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
        Ok(Self { client, session, laser_wanted: false, trace })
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

    // Queues, report thresholds, classification rules and the user port
    // belong to parts of the kernel driver that do not exist yet.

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

    fn set_user_traffic(&mut self, link: u8, enabled: bool) -> Result<(), PlatformError> {
        self.changing()?;
        let result = self.client.set_traffic(link, enabled);
        self.done(&format!("user traffic of link {link} {}", if enabled { "enabled" } else { "disabled" }), result)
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

    fn random_key(&mut self) -> Result<Key, PlatformError> {
        forward!(self, p => p.random_key())
    }

    fn install_key(&mut self, link: u8, key_number: u8, key: &Key) -> Result<(), PlatformError> {
        forward!(self, p => p.install_key(link, key_number, key))
    }

    fn set_encryption(&mut self, link: u8, mode: EncryptionMode) -> Result<(), PlatformError> {
        forward!(self, p => p.set_encryption(link, mode))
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
}
