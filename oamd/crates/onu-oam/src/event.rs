//! What happened inside the state machine, for logs and tests.

use crate::platform::{Laser, MpcpStatus, PlatformError};
use alloc::string::String;
use alloc::vec::Vec;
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
    /// [`status::OK`]) or with a code. The value stays out of the log: some
    /// identify the unit.
    Get {
        object: Object,
        variable: Variable,
        status: u8,
        /// The value is a zero that stands for a measurement the platform
        /// does not provide.
        placeholder: bool,
        /// Not read before in this registration.
        first: bool,
    },
    /// One container of a Set, carried out and answered with success.
    Set {
        object: Object,
        variable: Variable,
    },
    /// One container of a Set that changed nothing: nothing acts upon the
    /// variable, or the request is refused. The status answered can be a
    /// success all the same.
    SetNotDone {
        object: Object,
        variable: Variable,
        status: u8,
        value: Vec<u8>,
    },
    /// A message nothing acts upon, with what it carries.
    Unhandled {
        what: String,
        data: Vec<u8>,
        /// Not received before in this registration.
        first: bool,
    },
    /// A new downstream key was installed and sent to the OLT.
    KeyExchange {
        link: u8,
        key_number: u8,
    },
    /// A message the OLT broadcasts to every ONU; `data` is what it carries
    /// when its meaning is not known.
    Broadcast {
        what: String,
        data: Option<Vec<u8>>,
        /// Not heard before.
        first: bool,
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
    Malformed {
        what: &'static str,
        data: Vec<u8>,
        first: bool,
    },
    Note(String),
}

impl Event {
    pub fn level(&self) -> Level {
        match self {
            // The OLT polls its counters for as long as the link lives, and
            // may repeat what nobody answers: the first time tells it all.
            Self::Get { first: false, .. }
            | Self::Unhandled { first: false, .. }
            | Self::Malformed { first: false, .. }
            | Self::Broadcast { first: false, .. } => Level::Debug,
            Self::Broadcast { data: Some(_), .. } => Level::Warning,
            Self::Get { status: s, .. } if *s != status::OK => Level::Warning,
            Self::LinkLost
            | Self::SetNotDone { .. }
            | Self::Unhandled { .. }
            | Self::FileTransferRefused { .. }
            | Self::ResetRequest { .. }
            | Self::LaserRequest { .. }
            | Self::Platform { .. }
            | Self::Rule { enforced: false, .. }
            | Self::Malformed { .. } => Level::Warning,
            // One line per part of a rule would drown the commit that matters.
            Self::Set { variable, .. } if *variable == rule::ATTRIBUTE => Level::Debug,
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
            Self::Get { object, variable, status: s, placeholder, .. } => write!(
                f,
                "get {variable} ({}) on {object}: {}{}",
                dict::name(*variable),
                status::name(*s),
                if *placeholder { ", zero for want of a measurement" } else { "" }
            ),
            Self::Set { object, variable } => {
                write!(f, "set {variable} ({}) on {object}: {}", dict::name(*variable), status::name(status::OK))
            }
            Self::SetNotDone { object, variable, status: s, value } => write!(
                f,
                "set {variable} ({}) on {object}: not done, answered \"{}\", value {}",
                dict::name(*variable),
                status::name(*s),
                Bytes(value)
            ),
            Self::Unhandled { what, data, .. } => {
                write!(f, "{what} not handled, {} bytes: {}", data.len(), Bytes(data))
            }
            Self::KeyExchange { link, key_number } => {
                write!(f, "key exchange: link {link}, new key in slot {key_number}")
            }
            Self::Broadcast { what, data: None, .. } => write!(f, "broadcast by the OLT: {what}"),
            Self::Broadcast { what, data: Some(data), .. } => {
                write!(f, "broadcast by the OLT, not known: {what}: {}", Bytes(data))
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
            Self::Malformed { what, data, .. } => write!(f, "malformed {what}, {} bytes: {}", data.len(), Bytes(data)),
            Self::Note(text) => f.write_str(text),
        }
    }
}

/// Bytes received, as hexadecimal text cut at [`Bytes::SHOWN`].
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    const SHOWN: usize = 64;
}

impl fmt::Display for Bytes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        for b in self.0.iter().take(Self::SHOWN) {
            write!(f, "{b:02x}")?;
        }
        match self.0.len().checked_sub(Self::SHOWN) {
            Some(more @ 1..) => write!(f, " <{more} more>"),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn levels() {
        let set = |variable| Event::Set { object: Object::ONU, variable };
        assert_eq!(set(Variable::action(0x0601)).level(), Level::Info);
        assert_eq!(set(rule::ATTRIBUTE).level(), Level::Debug);
        // Not done is a warning, whatever the OLT was told.
        for status in [status::OK, status::BAD_PARAMETERS] {
            let variable = rule::ATTRIBUTE;
            let e = Event::SetNotDone { object: Object::ONU, variable, status, value: Vec::new() };
            assert_eq!(e.level(), Level::Warning);
        }
        let get = |status, first| Event::Get {
            object: Object::ONU,
            variable: Variable::attribute(0x0006),
            status,
            placeholder: false,
            first,
        };
        assert_eq!(get(status::OK, true).level(), Level::Info);
        assert_eq!(get(status::OK, false).level(), Level::Debug);
        assert_eq!(get(status::UNSUPPORTED, true).level(), Level::Warning);
        assert_eq!(get(status::UNSUPPORTED, false).level(), Level::Debug);
        let unhandled = |first| Event::Unhandled { what: String::from("x"), data: Vec::new(), first };
        assert_eq!(unhandled(true).level(), Level::Warning);
        assert_eq!(unhandled(false).level(), Level::Debug);
        assert_eq!(Event::KeyExchange { link: 0, key_number: 1 }.level(), Level::Info);
        assert_eq!(Event::Mpcp(MpcpStatus::Unregistered).level(), Level::Info);
        assert_eq!(Event::LinkLost.level(), Level::Warning);
        assert_eq!(Event::Ignored("x").level(), Level::Debug);
        assert!(Level::Debug < Level::Info && Level::Info < Level::Warning);
    }

    #[test]
    fn text() {
        let e = Event::Set { object: Object::link(0), variable: Variable::action(0x0601) };
        assert_eq!(e.to_string(), "set D9/0601 (enable user traffic) on link 0: ok");
        let e = Event::SetNotDone {
            object: Object::ONU,
            variable: Variable::attribute(0xFFFE),
            status: status::OK,
            value: vec![0x01, 0xAB],
        };
        assert_eq!(e.to_string(), "set D7/FFFE (unknown) on onu: not done, answered \"ok\", value 01ab");
        let e = Event::Unhandled { what: "OAMPDU code 0x04".to_string(), data: vec![0x5A; 66], first: true };
        let text = e.to_string();
        assert!(text.starts_with("OAMPDU code 0x04 not handled, 66 bytes: 5a5a"), "{text}");
        assert!(text.ends_with("5a <2 more>"), "{text}");
        assert_eq!(Bytes(&[0x5A; 64]).to_string(), "5a".repeat(64));
        let e = Event::Operator { kind: 0x10, response: false, addressed: true, answered: true };
        assert_eq!(e.to_string(), "operator OAM type 0x10: answered");
        let e = Event::Mpcp(MpcpStatus::Registered { llid: 0x12 });
        assert_eq!(e.to_string(), "MPCP: registered, LLID 0x0012");
        assert_eq!(Event::Started { transmit: false, laser: false }.to_string(), "started: listen-only");
    }
}
