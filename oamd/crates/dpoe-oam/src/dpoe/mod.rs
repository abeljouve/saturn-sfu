//! The DPoE extended OAM: organization-specific OAMPDUs under the DPoE OUI.
//!
//! After the OUI comes an opcode byte. Get and Set messages then carry a
//! list of variable containers:
//!
//! ```text
//!   branch (1) | leaf (2) | width (1) | value
//! ```
//!
//! - width `0x01..=0x7F`: that many value bytes; `0x00`: 128 value bytes
//!   (see [`ZeroWidth`]); `0x80..=0xFF`: a code and no value (a status in a
//!   response, "no argument" in a request);
//! - a Get Request lists bare `branch | leaf` descriptors, except object
//!   contexts (branch `D6`), which always carry their width and value;
//! - a Set Response answers each container with `branch | leaf | status`;
//! - branch `0x00` ends the list.

pub mod dict;
pub mod file;
pub mod key;
pub mod object;
pub mod queue;
pub mod rule;

use crate::pdu::{self, Flags, TooLong};
use crate::types::{MacAddr, Oui};
use alloc::vec::Vec;
use core::fmt;

/// The OUI of the DPoE extended OAM.
pub const OUI: Oui = Oui([0x00, 0x10, 0x00]);

/// The opcode byte after the OUI.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Opcode {
    GetRequest,
    GetResponse,
    SetRequest,
    SetResponse,
    /// Dynamic IP multicast control.
    MulticastControl,
    MulticastRegister,
    MulticastRegisterResponse,
    KeyExchange,
    FileTransfer,
    MulticastControlResponse,
    Other(u8),
}

impl Opcode {
    pub const fn from_byte(b: u8) -> Self {
        match b {
            0x01 => Self::GetRequest,
            0x02 => Self::GetResponse,
            0x03 => Self::SetRequest,
            0x04 => Self::SetResponse,
            0x05 => Self::MulticastControl,
            0x06 => Self::MulticastRegister,
            0x07 => Self::MulticastRegisterResponse,
            0x08 => Self::KeyExchange,
            0x09 => Self::FileTransfer,
            0x0A => Self::MulticastControlResponse,
            b => Self::Other(b),
        }
    }

    pub const fn byte(self) -> u8 {
        match self {
            Self::GetRequest => 0x01,
            Self::GetResponse => 0x02,
            Self::SetRequest => 0x03,
            Self::SetResponse => 0x04,
            Self::MulticastControl => 0x05,
            Self::MulticastRegister => 0x06,
            Self::MulticastRegisterResponse => 0x07,
            Self::KeyExchange => 0x08,
            Self::FileTransfer => 0x09,
            Self::MulticastControlResponse => 0x0A,
            Self::Other(b) => b,
        }
    }
}

/// Branch bytes.
pub mod branch {
    /// Ends a list.
    pub const END: u8 = 0x00;
    /// IEEE 802.3 clause 30 attribute.
    pub const STD_ATTRIBUTE: u8 = 0x07;
    /// IEEE 802.3 clause 30 action.
    pub const STD_ACTION: u8 = 0x09;
    /// Object context: the object the following variables apply to.
    pub const OBJECT: u8 = 0xD6;
    /// DPoE attribute.
    pub const ATTRIBUTE: u8 = 0xD7;
    /// DPoE action.
    pub const ACTION: u8 = 0xD9;
}

/// Codes carried in the width byte of a response.
pub mod status {
    pub const OK: u8 = 0x80;
    pub const TOO_LONG: u8 = 0x81;
    pub const BAD_PARAMETERS: u8 = 0x86;
    pub const NO_RESOURCES: u8 = 0x87;
    pub const SYSTEM_BUSY: u8 = 0x88;
    pub const UNDETERMINED: u8 = 0xA0;
    pub const UNSUPPORTED: u8 = 0xA1;
    pub const MAY_BE_CORRUPTED: u8 = 0xA2;
    pub const HARDWARE_FAILURE: u8 = 0xA3;
    pub const OVERFLOW: u8 = 0xA4;

    /// A short name for a status code.
    pub const fn name(code: u8) -> &'static str {
        match code {
            OK => "ok",
            TOO_LONG => "too long",
            BAD_PARAMETERS => "bad parameters",
            NO_RESOURCES => "no resources",
            SYSTEM_BUSY => "system busy",
            UNDETERMINED => "undetermined error",
            UNSUPPORTED => "unsupported",
            MAY_BE_CORRUPTED => "may be corrupted",
            HARDWARE_FAILURE => "hardware failure",
            OVERFLOW => "overflow",
            _ => "unknown status",
        }
    }
}

/// A variable: branch and leaf, written `D7/010D`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Variable {
    pub branch: u8,
    pub leaf: u16,
}

impl Variable {
    pub const fn new(branch: u8, leaf: u16) -> Self {
        Self { branch, leaf }
    }

    /// A DPoE attribute, branch `D7`.
    pub const fn attribute(leaf: u16) -> Self {
        Self::new(branch::ATTRIBUTE, leaf)
    }

    /// A DPoE action, branch `D9`.
    pub const fn action(leaf: u16) -> Self {
        Self::new(branch::ACTION, leaf)
    }

    pub const fn is_object(&self) -> bool {
        self.branch == branch::OBJECT
    }

    /// Parse the `BB/LLLL` form, hexadecimal.
    pub fn parse(text: &str) -> Option<Self> {
        let (b, l) = text.split_once('/')?;
        if b.len() != 2 || l.len() != 4 || !text.bytes().all(|c| c == b'/' || c.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self::new(u8::from_str_radix(b, 16).ok()?, u16::from_str_radix(l, 16).ok()?))
    }
}

impl fmt::Display for Variable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02X}/{:04X}", self.branch, self.leaf)
    }
}

/// The meaning of a width byte of zero.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ZeroWidth {
    /// 128 value bytes, as the DPoE specification says.
    #[default]
    Bytes128,
    /// An empty value: what some ONU firmwares implement instead.
    Empty,
}

/// What differs between implementations of the container format.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Dialect {
    pub zero_width: ZeroWidth,
}

/// What follows a variable's width byte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Payload<'a> {
    Value(&'a [u8]),
    /// A width of `0x80..=0xFF`: the code, no value.
    Code(u8),
}

impl<'a> Payload<'a> {
    /// The value bytes; empty for a code.
    pub const fn value(&self) -> &'a [u8] {
        match self {
            Self::Value(v) => v,
            Self::Code(_) => &[],
        }
    }
}

/// One container.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tlv<'a> {
    pub variable: Variable,
    pub payload: Payload<'a>,
    /// The container as received, from its branch byte to its last byte.
    pub raw: &'a [u8],
}

/// An entry of a Get Request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Requested<'a> {
    /// The object the following descriptors apply to.
    Object(Tlv<'a>),
    Variable(Variable),
}

/// A list stopped before its end marker: a container runs past the frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Truncated;

fn variable_at(list: &[u8]) -> Option<Variable> {
    let b = list.get(..3)?;
    Some(Variable::new(b[0], u16::from_be_bytes([b[1], b[2]])))
}

fn tlv_at(list: &[u8], dialect: Dialect) -> Result<Tlv<'_>, Truncated> {
    let variable = variable_at(list).ok_or(Truncated)?;
    let width = *list.get(3).ok_or(Truncated)?;
    if width >= 0x80 {
        return Ok(Tlv { variable, payload: Payload::Code(width), raw: &list[..4] });
    }
    let n = match (width, dialect.zero_width) {
        (0, ZeroWidth::Bytes128) => 128,
        (w, _) => usize::from(w),
    };
    let raw = list.get(..4 + n).ok_or(Truncated)?;
    Ok(Tlv { variable, payload: Payload::Value(&raw[4..]), raw })
}

/// The containers of a Set Request or of a Get Response.
#[derive(Clone, Debug)]
pub struct Tlvs<'a> {
    rest: &'a [u8],
    dialect: Dialect,
}

impl<'a> Tlvs<'a> {
    /// `list`: the bytes after the opcode.
    pub fn new(list: &'a [u8], dialect: Dialect) -> Self {
        Self { rest: list, dialect }
    }
}

impl<'a> Iterator for Tlvs<'a> {
    type Item = Result<Tlv<'a>, Truncated>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.first().is_none_or(|&b| b == branch::END) {
            return None;
        }
        match tlv_at(self.rest, self.dialect) {
            Ok(tlv) => {
                self.rest = &self.rest[tlv.raw.len()..];
                Some(Ok(tlv))
            }
            Err(e) => {
                self.rest = &[];
                Some(Err(e))
            }
        }
    }
}

/// The entries of a Get Request.
#[derive(Clone, Debug)]
pub struct Requests<'a> {
    rest: &'a [u8],
    dialect: Dialect,
}

impl<'a> Requests<'a> {
    /// `list`: the bytes after the opcode.
    pub fn new(list: &'a [u8], dialect: Dialect) -> Self {
        Self { rest: list, dialect }
    }
}

impl<'a> Iterator for Requests<'a> {
    type Item = Result<Requested<'a>, Truncated>;

    fn next(&mut self) -> Option<Self::Item> {
        let first = *self.rest.first()?;
        if first == branch::END {
            return None;
        }
        let entry = if first == branch::OBJECT {
            tlv_at(self.rest, self.dialect).map(|t| (Requested::Object(t), t.raw.len()))
        } else {
            variable_at(self.rest).map(|v| (Requested::Variable(v), 3)).ok_or(Truncated)
        };
        match entry {
            Ok((item, n)) => {
                self.rest = &self.rest[n..];
                Some(Ok(item))
            }
            Err(e) => {
                self.rest = &[];
                Some(Err(e))
            }
        }
    }
}

/// The entries of a Set Response: `branch | leaf | status`, object contexts
/// echoed whole.
#[derive(Clone, Debug)]
pub struct Statuses<'a> {
    rest: &'a [u8],
    dialect: Dialect,
}

impl<'a> Statuses<'a> {
    /// `list`: the bytes after the opcode.
    pub fn new(list: &'a [u8], dialect: Dialect) -> Self {
        Self { rest: list, dialect }
    }
}

impl Iterator for Statuses<'_> {
    /// The variable and its status; object contexts are skipped.
    type Item = Result<(Variable, u8), Truncated>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let first = *self.rest.first()?;
            if first == branch::END {
                return None;
            }
            match tlv_at(self.rest, self.dialect) {
                Ok(tlv) => {
                    self.rest = &self.rest[tlv.raw.len()..];
                    if first == branch::OBJECT {
                        continue;
                    }
                    // A status is a code; a value here is a malformed entry.
                    return Some(match tlv.payload {
                        Payload::Code(c) => Ok((tlv.variable, c)),
                        Payload::Value(_) => Err(Truncated),
                    });
                }
                Err(e) => {
                    self.rest = &[];
                    return Some(Err(e));
                }
            }
        }
    }
}

/// A container did not fit: the list is full, or the value has no encoding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Full;

/// Builds a list of containers, bounded so that it fits one OAMPDU.
#[derive(Clone, Debug)]
pub struct ListWriter {
    out: Vec<u8>,
    limit: usize,
    dialect: Dialect,
}

impl ListWriter {
    /// Longest list of one OAMPDU: what is left after the header, the OUI,
    /// the opcode and the end marker.
    pub const FRAME_LIMIT: usize = pdu::MAX_FRAME - pdu::ORG_DATA - 2;

    /// A list of at most `limit` bytes, end marker excluded.
    pub fn new(limit: usize, dialect: Dialect) -> Self {
        Self { out: Vec::new(), limit, dialect }
    }

    /// A list that fills at most one OAMPDU.
    pub fn for_frame(dialect: Dialect) -> Self {
        Self::new(Self::FRAME_LIMIT, dialect)
    }

    /// Bytes written so far, end marker excluded.
    pub fn len(&self) -> usize {
        self.out.len()
    }

    pub fn is_empty(&self) -> bool {
        self.out.is_empty()
    }

    fn room(&self, n: usize) -> Result<(), Full> {
        if self.out.len() + n > self.limit { Err(Full) } else { Ok(()) }
    }

    fn head(&mut self, v: Variable) {
        self.out.push(v.branch);
        self.out.extend_from_slice(&v.leaf.to_be_bytes());
    }

    /// A bare descriptor of a Get Request.
    pub fn request(&mut self, v: Variable) -> Result<(), Full> {
        self.room(3)?;
        self.head(v);
        Ok(())
    }

    /// A container with a value of 1 to 128 bytes (127 when a zero width
    /// means an empty value).
    pub fn value(&mut self, v: Variable, value: &[u8]) -> Result<(), Full> {
        let width = match (value.len(), self.dialect.zero_width) {
            (n @ 1..=127, _) => n as u8,
            (128, ZeroWidth::Bytes128) => 0,
            _ => return Err(Full),
        };
        self.room(4 + value.len())?;
        self.head(v);
        self.out.push(width);
        self.out.extend_from_slice(value);
        Ok(())
    }

    /// A container holding only a code (`0x80..=0xFF`): a status, or an
    /// action without argument.
    pub fn code(&mut self, v: Variable, code: u8) -> Result<(), Full> {
        if code < 0x80 {
            return Err(Full);
        }
        self.room(4)?;
        self.head(v);
        self.out.push(code);
        Ok(())
    }

    /// Bytes copied as they are: a container received, echoed.
    pub fn raw(&mut self, bytes: &[u8]) -> Result<(), Full> {
        self.room(bytes.len())?;
        self.out.extend_from_slice(bytes);
        Ok(())
    }

    /// The list, closed by its end marker.
    pub fn finish(mut self) -> Vec<u8> {
        self.out.push(branch::END);
        self.out
    }
}

/// Build a DPoE frame: OAMPDU header, DPoE OUI, `opcode`, `body`, padding.
pub fn frame(source: MacAddr, flags: Flags, opcode: Opcode, body: &[u8]) -> Result<Vec<u8>, TooLong> {
    let mut data = Vec::with_capacity(1 + body.len());
    data.push(opcode.byte());
    data.extend_from_slice(body);
    pdu::build_organization(source, flags, OUI, &data)
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::vec::Vec;

    /// Bytes from hexadecimal text; spaces are ignored.
    pub fn hex(s: &str) -> Vec<u8> {
        let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        assert!(digits.len().is_multiple_of(2), "odd number of hex digits");
        digits.chunks(2).map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::hex;
    use super::*;
    use std::string::ToString;
    use std::vec;
    use std::vec::Vec;

    const D: Dialect = Dialect { zero_width: ZeroWidth::Bytes128 };
    const D7: u8 = branch::ATTRIBUTE;

    #[test]
    fn variable_text_round_trip() {
        let v = Variable::parse("D7/010D").unwrap();
        assert_eq!(v, Variable::attribute(0x010D));
        assert_eq!(v.to_string(), "D7/010D");
        assert_eq!(Variable::parse("09/0005"), Some(Variable::new(0x09, 5)));
        for bad in ["", "D7", "D7/10D", "D7/010D0", "D/010D", "D7-010D", "G7/010D", "+7/010D"] {
            assert_eq!(Variable::parse(bad), None, "{bad}");
        }
    }

    /// A Get of the manufacturer information on the ONU object.
    #[test]
    fn get_request_with_an_object_context() {
        let l = hex("D6 0000 01 00  D7 0006  00 00 00");
        let v: Vec<_> = Requests::new(&l, D).map(Result::unwrap).collect();
        assert_eq!(v.len(), 2);
        assert!(
            matches!(v[0], Requested::Object(t) if t.variable == Variable::new(0xD6, 0) && t.payload == Payload::Value(&[0]))
        );
        assert_eq!(v[1], Requested::Variable(Variable::new(D7, 6)));
    }

    /// A Set of the user port's administrative state, with padding after the
    /// end of the list.
    #[test]
    fn set_request_stops_at_the_end_marker() {
        let l = hex("D6 0003 01 00  09 0005 04 00000002  00 00 00 80 00 00 00");
        let v: Vec<_> = Tlvs::new(&l, D).map(Result::unwrap).collect();
        assert_eq!(v.len(), 2);
        assert!(v[0].variable.is_object());
        assert_eq!(v[1].variable, Variable::new(branch::STD_ACTION, 5));
        assert_eq!(v[1].payload, Payload::Value(&[0, 0, 0, 2]));
        assert_eq!(v[1].raw, &l[5..13]);
    }

    /// An action without argument carries a code in place of a width.
    #[test]
    fn action_without_argument() {
        let l = hex("D6 0002 01 00  D9 0601 80  00");
        let v: Vec<_> = Tlvs::new(&l, D).map(Result::unwrap).collect();
        assert_eq!(v[1].variable, Variable::action(0x0601));
        assert_eq!(v[1].payload, Payload::Code(0x80));
        assert_eq!(v[1].payload.value(), &[] as &[u8]);
    }

    #[test]
    fn zero_width_follows_the_dialect() {
        let mut l = hex("D7 0006 00");
        l.extend([0x41; 128]);
        l.extend(hex("D7 000B 01 07 00"));
        let v: Vec<_> = Tlvs::new(&l, D).map(Result::unwrap).collect();
        assert_eq!((v.len(), v[0].payload.value().len(), v[1].payload), (2, 128, Payload::Value(&[7])));
        let empty = Dialect { zero_width: ZeroWidth::Empty };
        let l = hex("D7 0501 00  D7 000B 01 07  00");
        let v: Vec<_> = Tlvs::new(&l, empty).map(Result::unwrap).collect();
        assert_eq!((v.len(), v[0].payload, v[1].payload), (2, Payload::Value(&[]), Payload::Value(&[7])));
        // The same bytes under the specification's reading run past the end.
        assert_eq!(Tlvs::new(&l, D).collect::<Vec<_>>(), vec![Err(Truncated)]);
    }

    #[test]
    fn truncated_lists_stop_with_an_error() {
        for l in ["D7", "D7 01", "D7 010D", "D7 010D 08 0102", "D6 0000 01"] {
            let l = hex(l);
            assert_eq!(Tlvs::new(&l, D).collect::<Vec<_>>(), vec![Err(Truncated)], "{l:02X?}");
        }
        assert_eq!(Requests::new(&hex("D7 00"), D).collect::<Vec<_>>(), vec![Err(Truncated)]);
        assert_eq!(Requests::new(&hex("D7 0006 D6 0000 04 00"), D).last(), Some(Err(Truncated)));
        assert_eq!(Tlvs::new(&[], D).count(), 0);
        assert_eq!(Requests::new(&[], D).count(), 0);
        assert_eq!(Statuses::new(&[], D).count(), 0);
    }

    #[test]
    fn set_response_statuses() {
        let l = hex("D6 0003 01 00  D7 0501 80  D9 0502 86  00");
        let v: Vec<_> = Statuses::new(&l, D).map(Result::unwrap).collect();
        assert_eq!(v, [(Variable::attribute(0x0501), 0x80), (Variable::action(0x0502), 0x86)]);
        // A value where a status is expected is refused.
        let l = hex("D7 0501 01 00 00");
        assert_eq!(Statuses::new(&l, D).collect::<Vec<_>>(), vec![Err(Truncated)]);
    }

    #[test]
    fn writer_round_trip() {
        let mut w = ListWriter::new(200, D);
        w.raw(&hex("D6 0000 01 00")).unwrap();
        w.value(Variable::attribute(6), b"XXXXXXXXXXXXXXXX").unwrap();
        w.code(Variable::attribute(0x12), status::UNSUPPORTED).unwrap();
        w.value(Variable::attribute(0x15), &[7u8; 128]).unwrap();
        assert_eq!(w.len(), 5 + 20 + 4 + 132);
        assert_eq!(w.value(Variable::attribute(1), &[0; 40]), Err(Full));
        let list = w.finish();
        assert_eq!(list.last(), Some(&branch::END));
        let v: Vec<_> = Tlvs::new(&list, D).map(Result::unwrap).collect();
        assert_eq!(v.len(), 4);
        assert_eq!(v[2].payload, Payload::Code(0xA1));
        assert_eq!(v[3].payload.value(), &[7; 128]);
    }

    #[test]
    fn writer_rejects_what_has_no_encoding() {
        let mut w = ListWriter::for_frame(D);
        assert_eq!(w.value(Variable::attribute(1), &[]), Err(Full));
        assert_eq!(w.value(Variable::attribute(1), &[0; 129]), Err(Full));
        assert_eq!(w.code(Variable::attribute(1), 0x7F), Err(Full));
        let mut w2 = ListWriter::for_frame(Dialect { zero_width: ZeroWidth::Empty });
        assert_eq!(w2.value(Variable::attribute(1), &[0; 128]), Err(Full));
        assert!(w.is_empty() && w2.is_empty());
        w.request(Variable::attribute(6)).unwrap();
        assert_eq!(w.finish(), hex("D7 0006 00"));
    }

    #[test]
    fn frame_layout() {
        let onu = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);
        let f = frame(onu, Flags::STABLE, Opcode::SetResponse, &hex("D7 0402 80 00")).unwrap();
        let mut want = hex("0180C2000002 00005E005301 8809 03 0050 FE 001000 04 D7040280 00");
        want.resize(60, 0);
        assert_eq!(f, want);
        assert_eq!(
            frame(onu, Flags::STABLE, Opcode::GetResponse, &vec![0; ListWriter::FRAME_LIMIT + 1]).unwrap().len(),
            1514
        );
        assert!(frame(onu, Flags::STABLE, Opcode::GetResponse, &vec![0; ListWriter::FRAME_LIMIT + 2]).is_err());
    }

    #[test]
    fn opcodes_and_status_names() {
        for b in 0..=255u8 {
            assert_eq!(Opcode::from_byte(b).byte(), b);
        }
        assert_eq!(Opcode::from_byte(9), Opcode::FileTransfer);
        assert_eq!(status::name(status::OK), "ok");
        assert_eq!(status::name(0xFF), "unknown status");
    }
}
