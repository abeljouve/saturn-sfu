//! What happened inside the state machine, for logs and tests.

use crate::platform::{Laser, MpcpStatus, PlatformError};
use alloc::string::String;
use core::fmt;
use dpoe_oam::MacAddr;
use dpoe_oam::discovery::State;
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::{Variable, dict, rule, status};

/// How much an event matters to someone reading a log.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
    Debug,
    Info,
    Warning,
}

/// One thing that happened.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Event {
    Started {
        transmit: bool,
        laser: bool,
    },
    Stopped,
    Mpcp(MpcpStatus),
    Discovery(State),
    /// The OLT stayed silent for too long: the link's provisioning is void.
    LinkLost,
    /// A frame that is not an OAMPDU for this ONU.
    Ignored(&'static str),
    /// A frame only described, not acted upon: the agent is listen-only, or
    /// the MAC is not registered.
    Heard {
        from: MacAddr,
        what: String,
    },
    /// One variable of a Get, answered with a value (`status` is then
    /// [`status::OK`]) or with a code.
    Get {
        object: Object,
        variable: Variable,
        status: u8,
    },
    /// One container of a Set and the status answered.
    Set {
        object: Object,
        variable: Variable,
        status: u8,
    },
    /// A new downstream key was installed and sent to the OLT.
    KeyExchange {
        link: u8,
        key_number: u8,
    },
    /// A message of the operator's private OAM.
    Operator {
        kind: u32,
        response: bool,
        addressed: bool,
        answered: bool,
    },
    /// A file transfer message was refused; `code` is what was answered.
    FileTransferRefused {
        what: String,
        code: Option<u8>,
    },
    ResetRequest {
        honored: bool,
    },
    /// The OLT commanded the transmitter.
    LaserRequest {
        laser: Laser,
        applied: bool,
    },
    /// A classification rule was committed: what it does, and whether the
    /// hardware enforces it.
    Rule {
        description: String,
        enforced: bool,
    },
    /// The hardware did not do what was asked.
    Platform {
        operation: &'static str,
        error: PlatformError,
    },
    /// A message cut short or otherwise not decodable.
    Malformed(&'static str),
    Note(String),
}

impl Event {
    pub fn level(&self) -> Level {
        match self {
            Self::Get { status: s, .. } | Self::Set { status: s, .. } if *s != status::OK => Level::Warning,
            Self::LinkLost
            | Self::FileTransferRefused { .. }
            | Self::ResetRequest { .. }
            | Self::LaserRequest { .. }
            | Self::Platform { .. }
            | Self::Rule { enforced: false, .. }
            | Self::Malformed(_) => Level::Warning,
            // One line per part of a rule would drown the commit that matters.
            Self::Set { variable, .. } if *variable == rule::ATTRIBUTE => Level::Debug,
            // The OLT polls its counters for as long as the link lives, and a
            // read answered with a value changes nothing.
            Self::Get { .. } => Level::Debug,
            Self::Ignored(_) | Self::Heard { .. } => Level::Debug,
            _ => Level::Info,
        }
    }
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Started { transmit, laser } => {
                let mode = match (transmit, laser) {
                    (false, _) => "listen-only",
                    (true, false) => "transmit, laser not armed",
                    (true, true) => "transmit, laser armed",
                };
                write!(f, "started: {mode}")
            }
            Self::Stopped => write!(f, "stopped: registration disarmed, transmitter off"),
            Self::Mpcp(MpcpStatus::Unregistered) => write!(f, "MPCP: not registered"),
            Self::Mpcp(MpcpStatus::Registered { llid }) => write!(f, "MPCP: registered, LLID {llid:#06x}"),
            Self::Discovery(state) => write!(f, "OAM discovery: {state:?}"),
            Self::LinkLost => write!(f, "OAM link lost: provisioning dropped"),
            Self::Ignored(why) => write!(f, "frame ignored: {why}"),
            Self::Heard { from, what } => write!(f, "heard from {from}: {what}"),
            Self::Get { object, variable, status: s } => {
                write!(f, "get {variable} ({}) on {object}: {}", dict::name(*variable), status::name(*s))
            }
            Self::Set { object, variable, status: s } => {
                write!(f, "set {variable} ({}) on {object}: {}", dict::name(*variable), status::name(*s))
            }
            Self::KeyExchange { link, key_number } => {
                write!(f, "key exchange: link {link}, new key in slot {key_number}")
            }
            Self::Operator { kind, response, addressed, answered } => write!(
                f,
                "operator OAM type {kind:#x}{}{}: {}",
                if *response { " (response)" } else { "" },
                if *addressed { "" } else { ", broadcast" },
                if *answered { "answered" } else { "not answered" }
            ),
            Self::FileTransferRefused { what, code: Some(code) } => {
                write!(f, "file transfer refused ({what}), response code {code:#04x}")
            }
            Self::FileTransferRefused { what, code: None } => write!(f, "file transfer ignored ({what})"),
            Self::ResetRequest { honored: true } => write!(f, "reset requested by the OLT: restarting"),
            Self::ResetRequest { honored: false } => write!(f, "reset requested by the OLT: not done"),
            Self::LaserRequest { laser, applied } => {
                write!(
                    f,
                    "transmitter command from the OLT: {laser:?}, {}",
                    if *applied { "applied" } else { "not applied" }
                )
            }
            Self::Rule { description, enforced: true } => write!(f, "rule: {description}"),
            Self::Rule { description, enforced: false } => {
                write!(f, "rule kept, not enforced by the hardware: {description}")
            }
            Self::Platform { operation, error } => write!(f, "platform: {operation} failed: {error:?}"),
            Self::Malformed(what) => write!(f, "malformed {what}"),
            Self::Note(text) => f.write_str(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn levels() {
        let set = |variable, status| Event::Set { object: Object::ONU, variable, status };
        assert_eq!(set(Variable::action(0x0601), status::OK).level(), Level::Info);
        assert_eq!(set(Variable::action(0x0601), status::BAD_PARAMETERS).level(), Level::Warning);
        assert_eq!(set(rule::ATTRIBUTE, status::OK).level(), Level::Debug);
        assert_eq!(set(rule::ATTRIBUTE, status::BAD_PARAMETERS).level(), Level::Warning);
        let get = |status| Event::Get { object: Object::ONU, variable: Variable::attribute(0x0006), status };
        assert_eq!(get(status::OK).level(), Level::Debug);
        assert_eq!(get(status::UNSUPPORTED).level(), Level::Warning);
        assert_eq!(Event::KeyExchange { link: 0, key_number: 1 }.level(), Level::Info);
        assert_eq!(Event::Mpcp(MpcpStatus::Unregistered).level(), Level::Info);
        assert_eq!(Event::LinkLost.level(), Level::Warning);
        assert_eq!(Event::Ignored("x").level(), Level::Debug);
        assert!(Level::Debug < Level::Info && Level::Info < Level::Warning);
    }

    #[test]
    fn text() {
        let e = Event::Set { object: Object::link(0), variable: Variable::action(0x0601), status: status::OK };
        assert_eq!(e.to_string(), "set D9/0601 (enable user traffic) on link 0: ok");
        let e = Event::Operator { kind: 0x10, response: false, addressed: true, answered: true };
        assert_eq!(e.to_string(), "operator OAM type 0x10: answered");
        let e = Event::Mpcp(MpcpStatus::Registered { llid: 0x12 });
        assert_eq!(e.to_string(), "MPCP: registered, LLID 0x0012");
        assert_eq!(Event::Started { transmit: false, laser: false }.to_string(), "started: listen-only");
    }
}
