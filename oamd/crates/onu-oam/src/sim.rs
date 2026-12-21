//! A simulated hardware: it records what the state machine asks of it and
//! behaves like a MAC that registers as soon as it is allowed to.

use crate::platform::{EncryptionMode, Key, Laser, MpcpStatus, OpticalMonitor, Platform, PlatformError};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use dpoe_oam::dpoe::Variable;
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::queue::{QueueConfig, ReportThresholds};
use dpoe_oam::dpoe::rule::Rule;

/// One call that changes the hardware. A dying gasp frame is told by its
/// length, `None` when it is dropped.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Call {
    MpcpRegistration(bool),
    Laser(Laser),
    DyingGasp { link: u8, len: Option<usize> },
    InstallKey { link: u8, key_number: u8 },
    Encryption { link: u8, mode: EncryptionMode },
    Fec { link: u8, downstream: bool, upstream: bool },
    QueueConfig,
    ReportThresholds { link: u8, first: Option<u16> },
    AddRule { port: Object, vlans: Vec<u16> },
    DeleteRule { port: Object },
    ClearRules { port: Object },
    UserPort { port: u8, enabled: bool },
    UserTraffic { link: u8, enabled: bool },
    Reset,
}

/// The simulated hardware.
#[derive(Clone, Debug)]
pub struct SimPlatform {
    /// The LLID an OLT on the fibre would assign; `None`: a dark fibre.
    pub olt_llid: Option<u16>,
    /// Report this LLID as registered whatever the transmitter does: a
    /// bench without optics, where the link is a plain Ethernet segment.
    pub forced_llid: Option<u16>,
    /// Every changing call, in order.
    pub calls: Vec<Call>,
    /// The names of the operations that fail.
    pub failing: Vec<&'static str>,
    /// The hardware has a classifier. Without one, the rule operations are
    /// unsupported, as on a forwarding engine whose driver has no such
    /// interface.
    pub classifier: bool,
    /// The slot the OLT currently encrypts with, as the hardware sees it.
    pub rx_key: Option<u8>,
    pub optical: Option<OpticalMonitor>,
    /// The first page of the optical module's memory, when it can be read.
    pub module_memory: Option<[u8; 256]>,
    pub registration_armed: bool,
    pub laser: Laser,
    /// The hardware can hold a dying gasp frame. Without it, the operation
    /// is unsupported, as on a driver that predates it.
    pub dying_gasp_support: bool,
    /// Per link, the dying gasp frame the hardware holds.
    pub dying_gasp: BTreeMap<u8, Vec<u8>>,
    pub keys: BTreeMap<(u8, u8), Key>,
    pub encryption: BTreeMap<u8, EncryptionMode>,
    /// Per link, the downstream decoder and the upstream encoder of FEC.
    pub fec: BTreeMap<u8, (bool, bool)>,
    pub queue_config: Option<QueueConfig>,
    pub thresholds: BTreeMap<u8, ReportThresholds>,
    pub rules: Vec<(Object, Rule)>,
    pub user_ports: BTreeMap<u8, bool>,
    pub user_traffic: BTreeMap<u8, bool>,
    random: u64,
}

impl SimPlatform {
    /// A unit on a fibre whose OLT assigns `olt_llid`. The transmitter
    /// starts off and registration disarmed.
    pub fn new(olt_llid: Option<u16>) -> Self {
        Self {
            olt_llid,
            forced_llid: None,
            calls: Vec::new(),
            failing: Vec::new(),
            classifier: true,
            rx_key: None,
            optical: None,
            module_memory: None,
            registration_armed: false,
            laser: Laser::Off,
            dying_gasp_support: true,
            dying_gasp: BTreeMap::new(),
            keys: BTreeMap::new(),
            encryption: BTreeMap::new(),
            fec: BTreeMap::new(),
            queue_config: None,
            thresholds: BTreeMap::new(),
            rules: Vec::new(),
            user_ports: BTreeMap::new(),
            user_traffic: BTreeMap::new(),
            random: 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// True when the transmitter could fire: registration is armed and the
    /// laser is not held off.
    pub fn may_emit_light(&self) -> bool {
        self.registration_armed && self.laser == Laser::On
    }

    /// True when the data path of `link` is open.
    pub fn traffic_open(&self, link: u8) -> bool {
        self.user_traffic.get(&link).copied().unwrap_or(false)
    }

    fn step(&mut self, operation: &'static str, call: Call) -> Result<(), PlatformError> {
        if self.failing.contains(&operation) {
            return Err(PlatformError::Failed);
        }
        self.calls.push(call);
        Ok(())
    }
}

impl Platform for SimPlatform {
    fn mpcp_status(&mut self) -> Result<MpcpStatus, PlatformError> {
        if self.failing.contains(&"mpcp_status") {
            return Err(PlatformError::Failed);
        }
        Ok(match (self.forced_llid, self.olt_llid) {
            (Some(llid), _) => MpcpStatus::Registered { llid },
            (None, Some(llid)) if self.may_emit_light() => MpcpStatus::Registered { llid },
            _ => MpcpStatus::Unregistered,
        })
    }

    fn rx_key_number(&mut self, _link: u8) -> Option<u8> {
        self.rx_key
    }

    fn optical_monitor(&mut self) -> Option<OpticalMonitor> {
        self.optical
    }

    fn counter(&mut self, _object: Object, _variable: Variable) -> Option<u64> {
        None
    }

    fn read_module(&mut self, offset: u8, out: &mut [u8]) -> Result<(), PlatformError> {
        let page = self.module_memory.as_ref().ok_or(PlatformError::Unsupported)?;
        let bytes = page.get(usize::from(offset)..usize::from(offset) + out.len()).ok_or(PlatformError::Failed)?;
        out.copy_from_slice(bytes);
        Ok(())
    }

    fn set_mpcp_registration(&mut self, enabled: bool) -> Result<(), PlatformError> {
        self.step("set_mpcp_registration", Call::MpcpRegistration(enabled))?;
        self.registration_armed = enabled;
        Ok(())
    }

    fn set_laser(&mut self, laser: Laser) -> Result<(), PlatformError> {
        self.step("set_laser", Call::Laser(laser))?;
        self.laser = laser;
        Ok(())
    }

    fn set_dying_gasp(&mut self, link: u8, frame: Option<&[u8]>) -> Result<(), PlatformError> {
        self.dying_gasp_support.then_some(()).ok_or(PlatformError::Unsupported)?;
        self.step("set_dying_gasp", Call::DyingGasp { link, len: frame.map(<[u8]>::len) })?;
        match frame {
            Some(frame) => self.dying_gasp.insert(link, frame.to_vec()),
            None => self.dying_gasp.remove(&link),
        };
        Ok(())
    }

    /// A deterministic sequence: good enough to tell keys apart in a test,
    /// and nothing else.
    fn random_key(&mut self) -> Result<Key, PlatformError> {
        if self.failing.contains(&"random_key") {
            return Err(PlatformError::Failed);
        }
        let mut key = [0u8; 16];
        for chunk in key.chunks_mut(8) {
            self.random ^= self.random << 13;
            self.random ^= self.random >> 7;
            self.random ^= self.random << 17;
            chunk.copy_from_slice(&self.random.to_be_bytes());
        }
        Ok(key)
    }

    fn install_key(&mut self, link: u8, key_number: u8, key: &Key) -> Result<(), PlatformError> {
        self.step("install_key", Call::InstallKey { link, key_number })?;
        self.keys.insert((link, key_number), *key);
        Ok(())
    }

    fn set_encryption(&mut self, link: u8, mode: EncryptionMode) -> Result<(), PlatformError> {
        self.step("set_encryption", Call::Encryption { link, mode })?;
        if mode == EncryptionMode::None {
            self.keys.retain(|(l, _), _| *l != link);
        }
        self.encryption.insert(link, mode);
        Ok(())
    }

    fn set_fec(&mut self, link: u8, downstream: bool, upstream: bool) -> Result<(), PlatformError> {
        self.step("set_fec", Call::Fec { link, downstream, upstream })?;
        self.fec.insert(link, (downstream, upstream));
        Ok(())
    }

    fn set_queue_config(&mut self, config: &QueueConfig) -> Result<(), PlatformError> {
        self.step("set_queue_config", Call::QueueConfig)?;
        self.queue_config = Some(config.clone());
        Ok(())
    }

    fn set_report_thresholds(&mut self, link: u8, thresholds: &ReportThresholds) -> Result<(), PlatformError> {
        self.step("set_report_thresholds", Call::ReportThresholds { link, first: thresholds.first() })?;
        self.thresholds.insert(link, thresholds.clone());
        Ok(())
    }

    fn add_rule(&mut self, port: Object, rule: &Rule) -> Result<(), PlatformError> {
        self.classifier.then_some(()).ok_or(PlatformError::Unsupported)?;
        self.step("add_rule", Call::AddRule { port, vlans: rule.vlan_ids().collect() })?;
        self.rules.push((port, rule.clone()));
        Ok(())
    }

    fn delete_rule(&mut self, port: Object, rule: &Rule) -> Result<(), PlatformError> {
        self.classifier.then_some(()).ok_or(PlatformError::Unsupported)?;
        self.step("delete_rule", Call::DeleteRule { port })?;
        self.rules.retain(|(p, r)| !(*p == port && r == rule));
        Ok(())
    }

    fn clear_rules(&mut self, port: Object) -> Result<(), PlatformError> {
        self.classifier.then_some(()).ok_or(PlatformError::Unsupported)?;
        self.step("clear_rules", Call::ClearRules { port })?;
        self.rules.retain(|(p, _)| *p != port);
        Ok(())
    }

    fn set_user_port(&mut self, port: u8, enabled: bool) -> Result<(), PlatformError> {
        self.step("set_user_port", Call::UserPort { port, enabled })?;
        self.user_ports.insert(port, enabled);
        Ok(())
    }

    fn set_user_traffic(&mut self, link: u8, enabled: bool) -> Result<(), PlatformError> {
        self.step("set_user_traffic", Call::UserTraffic { link, enabled })?;
        self.user_traffic.insert(link, enabled);
        Ok(())
    }

    fn reset(&mut self) -> Result<(), PlatformError> {
        self.step("reset", Call::Reset)
    }
}
