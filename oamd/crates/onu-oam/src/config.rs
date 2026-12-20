//! Identity, policy and permissions of an ONU.
//!
//! Nothing that identifies a unit is compiled in: the MAC address, the
//! contents of the Local Information TLV and every attribute value an OLT
//! reads come from a [`Config`].

use alloc::vec::Vec;
use dpoe_oam::discovery;
use dpoe_oam::dpoe::file::response;
use dpoe_oam::dpoe::{Dialect, Variable, status};
use dpoe_oam::operator::AnswerTable;
use dpoe_oam::{MacAddr, Oui};

/// What the ONU is allowed to do to the fibre.
///
/// The fields are private: the only values that exist are listen-only,
/// transmit, and transmit with the laser. The laser without the right to
/// answer the OLT is not a state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Permissions {
    transmit: bool,
    laser: bool,
}

impl Permissions {
    /// Nothing is sent and the hardware is left alone, apart from forcing
    /// the transmitter off.
    pub const LISTEN_ONLY: Self = Self { transmit: false, laser: false };

    /// OAMPDUs may be sent and the hardware configured, but the transmitter
    /// is never enabled by this agent.
    pub const fn transmit() -> Self {
        Self { transmit: true, laser: false }
    }

    /// OAMPDUs may be sent, and MPCP registration armed.
    pub const fn transmit_and_laser() -> Self {
        Self { transmit: true, laser: true }
    }

    pub const fn may_transmit(&self) -> bool {
        self.transmit
    }

    pub const fn may_fire_laser(&self) -> bool {
        self.laser
    }
}

impl Default for Permissions {
    fn default() -> Self {
        Self::LISTEN_ONLY
    }
}

/// What to do with a reset request (`D9/0001`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResetPolicy {
    /// Answer with this status and do nothing.
    Refuse(u8),
    /// Answer success and do nothing.
    AcknowledgeOnly,
    /// Answer success and restart.
    Honor,
}

/// What to do with a file transfer (opcode `09`). There is no policy that
/// accepts one: nothing received this way is ever stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileTransferPolicy {
    /// Acknowledge with this response code, which ends the transfer.
    Refuse(u8),
    /// Do not answer.
    Silent,
}

/// What to answer a Set of a variable that is known to be settable but that
/// this agent does not act on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnhandledSet {
    /// Success, without effect.
    Acknowledge,
    /// Unsupported.
    Unsupported,
}

/// The choices that are not dictated by the protocol.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Policy {
    pub reset: ResetPolicy,
    pub file_transfer: FileTransferPolicy,
    pub unhandled_set: UnhandledSet,
    /// Answer success to a Set the hardware failed to apply. For bring-up on
    /// an incomplete platform only: the OLT then believes a state the ONU is
    /// not in.
    pub acknowledge_unapplied: bool,
    /// Answer success to a classification rule that is valid and translated
    /// ([`crate::classifier`]) but that the platform cannot enforce, having
    /// no classifier. The rule is kept and read back like any other; the
    /// frames are not classified by it. Narrower than
    /// `acknowledge_unapplied`: every other Set is still answered from what
    /// the hardware did.
    pub accept_unenforced_rules: bool,
    /// Answer zero for a counter or an optical measurement the platform does
    /// not provide. An OLT reads both from a link in service, and drops a
    /// link that answers them "unsupported" within seconds.
    pub zero_missing_counters: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            reset: ResetPolicy::Refuse(status::UNSUPPORTED),
            file_transfer: FileTransferPolicy::Refuse(response::NO_ACCESS),
            unhandled_set: UnhandledSet::Acknowledge,
            acknowledge_unapplied: false,
            accept_unenforced_rules: false,
            zero_missing_counters: true,
        }
    }
}

/// Everything an [`crate::Onu`] is told about itself.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Config {
    /// The MAC address the ONU registers and answers with.
    pub mac: MacAddr,
    /// OAM discovery: mode, Local Information TLV, timers.
    pub discovery: discovery::Config,
    /// The OUI of the operator's private OAM, when it is to be handled.
    pub operator_oui: Option<Oui>,
    /// The answers to the operator's private OAM.
    pub operator_answers: AnswerTable,
    /// The values answered to a Get, by variable, whatever the object. They
    /// take precedence over what the agent knows by itself.
    pub attributes: Vec<(Variable, Vec<u8>)>,
    pub policy: Policy,
    pub dialect: Dialect,
}

impl Config {
    /// A passive ONU with the default policy, no attribute and no operator
    /// OAM.
    pub fn new(mac: MacAddr, info_oui: Oui, vendor_info: [u8; 4]) -> Self {
        Self {
            mac,
            discovery: discovery::Config::new(discovery::Mode::Passive, info_oui, vendor_info),
            operator_oui: None,
            operator_answers: AnswerTable::silent(),
            attributes: Vec::new(),
            policy: Policy::default(),
            dialect: Dialect::default(),
        }
    }

    /// The configured value of `variable`, if any.
    pub fn attribute(&self, variable: Variable) -> Option<&[u8]> {
        self.attributes.iter().find(|(v, _)| *v == variable).map(|(_, value)| value.as_slice())
    }
}
