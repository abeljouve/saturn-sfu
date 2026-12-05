//! An operator's private OAM: organization-specific OAMPDUs under an OUI of
//! the operator, which the caller supplies.
//!
//! After the OUI:
//!
//! ```text
//!   7E 91 FA 1F | message word (4) | body length (2) | 00 00 | body
//! ```
//!
//! Bit 31 of the message word marks a response; the other bits are the type
//! of the message.
//!
//! What an OLT of the operator sends, and the answers it goes on from:
//!
//! | Type | Addressing | Body | Accepted answer |
//! | ---: | --- | --- | --- |
//! | 1 | broadcast | the name of the OLT | none expected |
//! | 4 | broadcast | empty | none expected |
//! | 5 | broadcast | 8-byte entries, a MAC address then two bytes | none expected |
//! | 2 | one link, after the capability reads | empty | the same message sent back |
//! | `0x10` | one link, after the user port is enabled | `00 00 00 01` | the same message with the response bit set |
//!
//! The purpose of types 2 and `0x10` is not established. The answers are
//! therefore data, not code: an [`AnswerTable`] maps each type to an
//! [`Answer`], and [`AnswerTable::observed`] is the table above.

use crate::pdu::{self, Flags, TooLong};
use crate::types::{MacAddr, Oui};
use alloc::vec::Vec;

/// The constant after the OUI.
pub const MAGIC: [u8; 4] = [0x7E, 0x91, 0xFA, 0x1F];
/// The response bit of the message word.
pub const RESPONSE: u32 = 1 << 31;

/// Message types seen from an OLT.
pub mod kind {
    /// Broadcast: the name of the OLT.
    pub const OLT_NAME: u32 = 1;
    /// To one link, after the capability reads; no body.
    pub const PROBE: u32 = 2;
    /// Broadcast, no body.
    pub const IDLE: u32 = 4;
    /// Broadcast: a list of MAC addresses.
    pub const MAC_LIST: u32 = 5;
    /// To one link, once its user port is enabled. Its answer gates the
    /// start of user traffic.
    pub const GATE: u32 = 0x10;
}

/// One message, borrowed from the frame it came in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Message<'a> {
    /// The type: the message word without its response bit.
    pub kind: u32,
    pub response: bool,
    pub body: &'a [u8],
}

/// Why the data of the operator's OUI is not a message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Malformed {
    Truncated,
    /// The constant is missing.
    Magic,
}

impl<'a> Message<'a> {
    /// Parse the bytes after the OUI. Padding after the body is ignored.
    pub fn parse(data: &'a [u8]) -> Result<Self, Malformed> {
        let head = data.get(..12).ok_or(Malformed::Truncated)?;
        if head[..4] != MAGIC {
            return Err(Malformed::Magic);
        }
        let word = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
        let len = usize::from(u16::from_be_bytes([head[8], head[9]]));
        let body = data.get(12..12 + len).ok_or(Malformed::Truncated)?;
        Ok(Self { kind: word & !RESPONSE, response: word & RESPONSE != 0, body })
    }

    /// The bytes after the OUI, or `None` for a body longer than 65535 bytes.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(12 + self.body.len());
        out.extend_from_slice(&MAGIC);
        let word = (self.kind & !RESPONSE) | if self.response { RESPONSE } else { 0 };
        out.extend_from_slice(&word.to_be_bytes());
        out.extend_from_slice(&u16::try_from(self.body.len()).ok()?.to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(self.body);
        Some(out)
    }

    /// The whole frame, under the operator's `oui`.
    pub fn frame(&self, source: MacAddr, flags: Flags, oui: Oui) -> Result<Vec<u8>, TooLong> {
        pdu::build_organization(source, flags, oui, &self.encode().ok_or(TooLong)?)
    }
}

/// The name in the body of a [`kind::OLT_NAME`] message: its bytes up to
/// the first NUL.
pub fn olt_name(body: &[u8]) -> &[u8] {
    let n = body.iter().position(|&b| b == 0).unwrap_or(body.len());
    &body[..n]
}

/// The entries of a [`kind::MAC_LIST`] body: a MAC address and the two bytes
/// after it.
pub fn mac_list(body: &[u8]) -> impl Iterator<Item = (MacAddr, u16)> + '_ {
    body.as_chunks::<8>()
        .0
        .iter()
        .map(|e| (MacAddr([e[0], e[1], e[2], e[3], e[4], e[5]]), u16::from_be_bytes([e[6], e[7]])))
}

/// How a message is answered.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Answer {
    /// Not answered.
    None,
    /// The same message sent back: same word, same body.
    Echo,
    /// The same type with the response bit set, and the request's body.
    Response,
    /// The same type with the response bit set, and this body.
    ResponseWith(Vec<u8>),
}

/// The answer to each message type.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AnswerTable {
    pub entries: Vec<(u32, Answer)>,
    /// The answer to a type that has no entry.
    pub default: Answer,
}

impl AnswerTable {
    /// Nothing is answered.
    pub fn silent() -> Self {
        Self { entries: Vec::new(), default: Answer::None }
    }

    /// The answers an OLT is known to go on from: the probe echoed, the gate
    /// answered with the response bit and its own body, nothing else.
    pub fn observed() -> Self {
        Self {
            entries: [(kind::PROBE, Answer::Echo), (kind::GATE, Answer::Response)].into_iter().collect(),
            default: Answer::None,
        }
    }

    /// Set the answer to one type, replacing any earlier entry.
    pub fn set(&mut self, kind: u32, answer: Answer) {
        self.entries.retain(|(k, _)| *k != kind);
        self.entries.push((kind, answer));
    }

    /// The answer to a message of type `kind`.
    pub fn answer(&self, kind: u32) -> &Answer {
        self.entries.iter().find(|(k, _)| *k == kind).map_or(&self.default, |(_, a)| a)
    }

    /// The bytes after the OUI of the answer to `request`, if it gets one.
    /// A response is never answered.
    pub fn reply(&self, request: &Message<'_>) -> Option<Vec<u8>> {
        if request.response {
            return None;
        }
        let (response, body) = match self.answer(request.kind) {
            Answer::None => return None,
            Answer::Echo => (false, request.body),
            Answer::Response => (true, request.body),
            Answer::ResponseWith(body) => (true, body.as_slice()),
        };
        Message { kind: request.kind, response, body }.encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dpoe::testutil::hex;
    use crate::pdu::Pdu;
    use std::vec;

    /// An OUI for the tests: one of the documentation values.
    const OUI: Oui = Oui([0x00, 0x00, 0x5E]);
    const OLT: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0xFE]);
    const ONU: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);

    const PROBE: Message<'static> = Message { kind: kind::PROBE, response: false, body: &[] };
    const GATE: Message<'static> = Message { kind: kind::GATE, response: false, body: &[0, 0, 0, 1] };

    #[test]
    fn frame_layout_of_the_gate_request() {
        let f = GATE.frame(OLT, Flags::STABLE, OUI).unwrap();
        let mut want = hex("0180C2000002 00005E0053FE 8809 03 0050 FE 00005E 7E91FA1F 00000010 0004 0000 00000001");
        want.resize(60, 0);
        assert_eq!(f, want);
        let pdu = Pdu::parse(&f).unwrap();
        let (oui, data) = pdu.organization().unwrap();
        assert_eq!(oui, OUI);
        assert_eq!(Message::parse(data), Ok(GATE));
    }

    /// The answer the OLT accepts to the gate: the request with the first
    /// byte of its message word set to `80`.
    #[test]
    fn the_gate_is_answered_with_the_response_bit() {
        let request = GATE.frame(OLT, Flags::STABLE, OUI).unwrap();
        let reply = AnswerTable::observed().reply(&GATE).unwrap();
        let f = pdu::build_organization(ONU, Flags::STABLE, OUI, &reply).unwrap();
        let mut want = request.clone();
        want[6..12].copy_from_slice(ONU.octets());
        want[25] = 0x80;
        assert_eq!(f, want);
    }

    /// The answer the OLT accepts to the probe: the request, unchanged but
    /// for its source address.
    #[test]
    fn the_probe_is_echoed() {
        let request = PROBE.frame(OLT, Flags::STABLE, OUI).unwrap();
        let reply = AnswerTable::observed().reply(&PROBE).unwrap();
        let f = pdu::build_organization(ONU, Flags::STABLE, OUI, &reply).unwrap();
        let mut want = request.clone();
        want[6..12].copy_from_slice(ONU.octets());
        assert_eq!(f, want);
    }

    #[test]
    fn broadcasts_unknown_types_and_responses_are_not_answered() {
        let t = AnswerTable::observed();
        for k in [kind::OLT_NAME, kind::IDLE, kind::MAC_LIST, 3, 0x1_0001] {
            assert_eq!(t.reply(&Message { kind: k, response: false, body: &[] }), None, "{k:#x}");
        }
        assert_eq!(t.reply(&Message { response: true, ..GATE }), None);
        assert_eq!(AnswerTable::silent().reply(&GATE), None);
    }

    #[test]
    fn the_table_is_data() {
        let mut t = AnswerTable::silent();
        t.set(kind::PROBE, Answer::ResponseWith(vec![0, 0, 0, 2]));
        t.set(kind::GATE, Answer::Echo);
        t.set(kind::GATE, Answer::ResponseWith(vec![0, 0, 0, 2]));
        t.default = Answer::Response;
        assert_eq!(t.entries.len(), 2);
        let reply = t.reply(&PROBE).unwrap();
        assert_eq!(reply, hex("7E91FA1F 80000002 0004 0000 00000002"));
        let reply = t.reply(&Message { kind: 0x77, response: false, body: &[9] }).unwrap();
        assert_eq!(Message::parse(&reply), Ok(Message { kind: 0x77, response: true, body: &[9] }));
    }

    #[test]
    fn malformed_messages() {
        let good = GATE.encode().unwrap();
        assert_eq!(Message::parse(&good[..11]), Err(Malformed::Truncated));
        assert_eq!(Message::parse(&good[..15]), Err(Malformed::Truncated));
        let mut bad = good.clone();
        bad[0] = 0;
        assert_eq!(Message::parse(&bad), Err(Malformed::Magic));
        let mut long = good.clone();
        long[8] = 0xFF;
        assert_eq!(Message::parse(&long), Err(Malformed::Truncated));
        assert_eq!(Message::parse(&[]), Err(Malformed::Truncated));
    }

    #[test]
    fn broadcast_bodies() {
        assert_eq!(olt_name(b"olt-1\0\x01\x02"), b"olt-1");
        assert_eq!(olt_name(b"olt"), b"olt");
        let body = hex("00005E005301 0100 00005E005302 0100 FF");
        let list: Vec<_> = mac_list(&body).collect();
        assert_eq!(list, [(ONU, 0x0100), (MacAddr([0, 0, 0x5E, 0, 0x53, 2]), 0x0100)]);
    }
}
