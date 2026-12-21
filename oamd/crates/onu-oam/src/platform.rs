//! What the state machine needs from the hardware.
//!
//! MPCP (discovery, registration, GATE and REPORT) and the downstream
//! decryption live in the EPON MAC and its driver. The OAM agent only reads
//! the registration state, chooses keys and passes on what the OLT
//! provisions. This trait is that boundary.
//!
//! The methods are grouped by what they can do to the fibre:
//!
//! - *observation* never changes anything;
//! - *transmitter* methods decide whether the laser may fire. The state
//!   machine calls them with `true` / [`Laser::On`] only when it holds the
//!   laser permission;
//! - the others configure the receive and forwarding paths.

use dpoe_oam::dpoe::Variable;
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::queue::{QueueConfig, ReportThresholds};
use dpoe_oam::dpoe::rule::Rule;

/// Why the hardware did not do what was asked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlatformError {
    /// The platform has no such function.
    Unsupported,
    /// The hardware or its driver reported a failure.
    Failed,
}

/// The MPCP registration state of the MAC.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MpcpStatus {
    Unregistered,
    Registered { llid: u16 },
}

/// A command to the transmitter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Laser {
    /// Bursts are allowed inside the grants of the MAC.
    On,
    /// The transmitter is held off.
    Off,
    /// The transmitter is held off for a duration, in the units of the OLT's
    /// request.
    OffFor(u16),
}

/// The downstream encryption of a link.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EncryptionMode {
    None,
    /// AES-128 on the 10 Gb/s downstream, keys drawn by the ONU.
    Downstream10G,
}

/// An AES-128 key, in the byte order of the Key Exchange message.
pub type Key = [u8; 16];

/// The diagnostic words of the optical module, as it reports them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct OpticalMonitor {
    pub temperature: u16,
    pub supply_voltage: u16,
    pub tx_bias: u16,
    pub tx_power: u16,
    pub rx_power: u16,
}

/// The hardware under the OAM agent.
pub trait Platform {
    // Observation.

    /// The registration state of the MAC.
    fn mpcp_status(&mut self) -> Result<MpcpStatus, PlatformError>;

    /// The key number the downstream frames of `link` are currently
    /// encrypted with, when the hardware can tell.
    fn rx_key_number(&mut self, _link: u8) -> Option<u8> {
        None
    }

    /// The diagnostics of the optical module.
    fn optical_monitor(&mut self) -> Option<OpticalMonitor> {
        None
    }

    /// The value of a statistics counter of `object`.
    fn counter(&mut self, _object: Object, _variable: Variable) -> Option<u64> {
        None
    }

    /// Fill `out` with the bytes of the first page (`A0h`) of the optical
    /// module's memory, from `offset`. The range lies inside the page.
    fn read_module(&mut self, _offset: u8, _out: &mut [u8]) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    // Transmitter.

    /// Allow or forbid the MAC to answer discovery GATEs. Enabling it makes
    /// the laser fire at the next discovery window.
    fn set_mpcp_registration(&mut self, enabled: bool) -> Result<(), PlatformError>;

    /// Gate the transmitter.
    fn set_laser(&mut self, laser: Laser) -> Result<(), PlatformError>;

    /// Hold `frame`, a whole OAMPDU without FCS, for the hardware to send
    /// on `link` when the supply of the unit fails; `None` drops it. The
    /// hardware sends it only while `link` may transmit: holding it fires
    /// nothing. A platform without such a function says so, and the unit
    /// then goes dark without a word when it loses power.
    fn set_dying_gasp(&mut self, _link: u8, _frame: Option<&[u8]>) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    // Downstream encryption.

    /// 16 bytes from a cryptographic random source.
    fn random_key(&mut self) -> Result<Key, PlatformError>;

    /// Load `key` in the slot `key_number` (0 or 1) of the downstream
    /// decryption of `link`.
    fn install_key(&mut self, link: u8, key_number: u8, key: &Key) -> Result<(), PlatformError>;

    /// Turn the downstream decryption of `link` on or off. Turning it off
    /// forgets its keys.
    fn set_encryption(&mut self, link: u8, mode: EncryptionMode) -> Result<(), PlatformError>;

    // Provisioning.

    /// Set the FEC of `link`: the decoder of the downstream and the encoder
    /// of the upstream. A platform without such a function says so, and the
    /// variable is then answered like any other that is not acted upon.
    fn set_fec(&mut self, _link: u8, _downstream: bool, _upstream: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn set_queue_config(&mut self, config: &QueueConfig) -> Result<(), PlatformError>;

    fn set_report_thresholds(&mut self, link: u8, thresholds: &ReportThresholds) -> Result<(), PlatformError>;

    /// Add a classification rule to a port (the PON port or a user port).
    fn add_rule(&mut self, port: Object, rule: &Rule) -> Result<(), PlatformError>;

    fn delete_rule(&mut self, port: Object, rule: &Rule) -> Result<(), PlatformError>;

    fn clear_rules(&mut self, port: Object) -> Result<(), PlatformError>;

    /// The administrative state of a user port.
    fn set_user_port(&mut self, port: u8, enabled: bool) -> Result<(), PlatformError>;

    /// Open or close the data path of `link`: nothing is forwarded between
    /// the PON and the user ports until it is open.
    fn set_user_traffic(&mut self, link: u8, enabled: bool) -> Result<(), PlatformError>;

    // System.

    /// Restart the ONU. Only called when the policy honors reset requests.
    fn reset(&mut self) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }
}
