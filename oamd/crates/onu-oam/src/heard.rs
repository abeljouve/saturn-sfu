//! What the OLT says, for a log: each thing once, and what it broadcasts.

use crate::event::Event;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dpoe_oam::classify::{Incoming, classify};
use dpoe_oam::dpoe::object::Object;
use dpoe_oam::dpoe::{Dialect, Opcode, Requested, Requests, Tlvs, Variable};
use dpoe_oam::pdu::Pdu;
use dpoe_oam::{Oui, info, operator};

/// Most reads remembered.
const READS_MAX: usize = 512;
/// Most kinds of messages remembered, and most contents of each: a message
/// that carries a counter must not fill a log.
const KINDS_MAX: usize = 64;
const CONTENTS_MAX: usize = 16;

/// What was already logged.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    reads: BTreeSet<(Object, Variable)>,
    messages: BTreeMap<String, BTreeSet<Vec<u8>>>,
}

impl Seen {
    /// True for a read not made before. Past the limit, false.
    pub(crate) fn read(&mut self, object: Object, variable: Variable) -> bool {
        self.reads.len() < READS_MAX && self.reads.insert((object, variable))
    }

    /// True for a message not received before with this content. Past the
    /// limits, false.
    pub(crate) fn message(&mut self, what: &str, data: &[u8]) -> bool {
        if !self.messages.contains_key(what) {
            if self.messages.len() >= KINDS_MAX {
                return false;
            }
            self.messages.insert(what.into(), BTreeSet::new());
        }
        self.messages.get_mut(what).is_some_and(|seen| seen.len() < CONTENTS_MAX && seen.insert(data.to_vec()))
    }
}

/// The OAM an OLT broadcasts to every ONU, heard on the interface of the
/// broadcast channel. It only describes: nothing here can answer.
#[derive(Debug)]
pub struct Broadcasts {
    operator: Option<Oui>,
    dialect: Dialect,
    seen: Seen,
}

impl Broadcasts {
    pub fn new(operator: Option<Oui>, dialect: Dialect) -> Self {
        Self { operator, dialect, seen: Seen::default() }
    }

    /// A frame of the broadcast channel, from its destination address.
    pub fn on_frame(&mut self, frame: &[u8]) -> Event {
        let (Ok(incoming), Ok(pdu)) = (classify(frame, self.operator), Pdu::parse(frame)) else {
            return Event::Ignored("not an OAMPDU");
        };
        let what = describe(&incoming, self.dialect);
        let data = match &incoming {
            Incoming::Information { .. } => None,
            Incoming::Operator { message: Ok(m), .. }
                if [operator::kind::OLT_NAME, operator::kind::IDLE, operator::kind::MAC_LIST].contains(&m.kind) =>
            {
                None
            }
            // A key is not for a log.
            Incoming::Dpoe { opcode: Opcode::KeyExchange, .. } => Some(Vec::new()),
            _ => Some(pdu.data.to_vec()),
        };
        let first = self.seen.message(&what, data.as_deref().unwrap_or_default());
        Event::Broadcast { what, data, first }
    }
}

/// A one-line description of a frame.
pub(crate) fn describe(incoming: &Incoming<'_>, dialect: Dialect) -> String {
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

/// Bytes as text for a log: printable ASCII kept, the rest replaced, cut at
/// 64 characters.
pub(crate) fn printable(bytes: &[u8]) -> String {
    bytes.iter().take(64).map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' }).collect()
}
