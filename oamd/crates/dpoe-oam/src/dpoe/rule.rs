//! Port Ingress Rules (attribute `D7/0501`).
//!
//! A rule travels as a run of `D7/0501` containers, each starting with a
//! sub-type byte, and is committed to a port by the action `D9/0502`:
//!
//! ```text
//!  header     : 01 | precedence
//!  clause     : 02 | field | instance | msb skip | lsb skip | operator | length | value
//!  result     : 03 | code | parameters
//!  terminator : 00
//! ```
//!
//! A field is addressed with the bits to leave out at each end of it: the
//! identifier of a VLAN tag is "skip 20 bits at the top of the 32".

use super::{Full, ListWriter, Variable};
use alloc::vec::Vec;

/// The Port Ingress Rule attribute.
pub const ATTRIBUTE: Variable = Variable::attribute(0x0501);
/// Clear Port Ingress Rules.
pub const CLEAR: Variable = Variable::action(0x0501);
/// Add Port Ingress Rule: commits the rule just described.
pub const ADD: Variable = Variable::action(0x0502);
/// Delete Port Ingress Rule: removes the rule just described.
pub const DELETE: Variable = Variable::action(0x0503);

/// Highest precedence value; the lower, the earlier the rule is tried.
pub const PRECEDENCE_MAX: u8 = 15;

mod subtype {
    pub const TERMINATOR: u8 = 0;
    pub const HEADER: u8 = 1;
    pub const CLAUSE: u8 = 2;
    pub const RESULT: u8 = 3;
}

/// A frame field a rule can look at or change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    LinkIndex,
    DestinationMac,
    SourceMac,
    EtherType,
    BackboneDestinationMac,
    BackboneSourceMac,
    ITag,
    SVlan,
    CVlan,
    Mpls,
    IpTrafficClass,
    IpTtl,
    IpProtocol,
    Ipv4Source,
    Ipv6Source,
    Ipv4Destination,
    Ipv6Destination,
    Ipv6NextHeader,
    Ipv6FlowLabel,
    L4SourcePort,
    L4DestinationPort,
    Other(u8),
}

impl Field {
    const KNOWN: [Self; 21] = [
        Self::LinkIndex,
        Self::DestinationMac,
        Self::SourceMac,
        Self::EtherType,
        Self::BackboneDestinationMac,
        Self::BackboneSourceMac,
        Self::ITag,
        Self::SVlan,
        Self::CVlan,
        Self::Mpls,
        Self::IpTrafficClass,
        Self::IpTtl,
        Self::IpProtocol,
        Self::Ipv4Source,
        Self::Ipv6Source,
        Self::Ipv4Destination,
        Self::Ipv6Destination,
        Self::Ipv6NextHeader,
        Self::Ipv6FlowLabel,
        Self::L4SourcePort,
        Self::L4DestinationPort,
    ];

    pub fn from_code(c: u8) -> Self {
        Self::KNOWN.get(usize::from(c)).copied().unwrap_or(Self::Other(c))
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Other(c) => c,
            known => Self::KNOWN.iter().position(|f| *f == known).unwrap_or(0) as u8,
        }
    }
}

/// How a clause compares its field with its value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operator {
    Never,
    Equal,
    NotEqual,
    LessOrEqual,
    GreaterOrEqual,
    Exists,
    NotExists,
    Always,
    Other(u8),
}

impl Operator {
    pub const fn from_code(c: u8) -> Self {
        match c {
            0 => Self::Never,
            1 => Self::Equal,
            2 => Self::NotEqual,
            3 => Self::LessOrEqual,
            4 => Self::GreaterOrEqual,
            5 => Self::Exists,
            6 => Self::NotExists,
            7 => Self::Always,
            c => Self::Other(c),
        }
    }

    pub const fn code(self) -> u8 {
        match self {
            Self::Never => 0,
            Self::Equal => 1,
            Self::NotEqual => 2,
            Self::LessOrEqual => 3,
            Self::GreaterOrEqual => 4,
            Self::Exists => 5,
            Self::NotExists => 6,
            Self::Always => 7,
            Self::Other(c) => c,
        }
    }
}

/// Part of a field: which field, which occurrence of it, and how many bits
/// to leave out at its top and at its bottom.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FieldRef {
    pub field: Field,
    /// Which occurrence, for a field a frame can carry several times.
    pub instance: u8,
    pub msb_skip: u8,
    pub lsb_skip: u8,
}

impl FieldRef {
    /// The 12-bit identifier of the first customer VLAN tag.
    pub const C_VLAN_ID: Self = Self { field: Field::CVlan, instance: 0, msb_skip: 20, lsb_skip: 0 };

    /// The whole first occurrence of `field`.
    pub const fn whole(field: Field) -> Self {
        Self { field, instance: 0, msb_skip: 0, lsb_skip: 0 }
    }

    fn bytes(self) -> [u8; 4] {
        [self.field.code(), self.instance, self.msb_skip, self.lsb_skip]
    }

    fn read(b: &[u8]) -> Option<Self> {
        let b = b.get(..4)?;
        Some(Self { field: Field::from_code(b[0]), instance: b[1], msb_skip: b[2], lsb_skip: b[3] })
    }
}

/// What a frame must match.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Clause {
    pub on: FieldRef,
    pub operator: Operator,
    pub value: Vec<u8>,
}

impl Clause {
    /// "The first customer VLAN identifier equals `vid`".
    pub fn c_vlan(vid: u16) -> Self {
        Self { on: FieldRef::C_VLAN_ID, operator: Operator::Equal, value: u32::from(vid).to_be_bytes().to_vec() }
    }

    /// The VLAN identifier this clause compares for equality, when it is a
    /// comparison of a VLAN tag.
    pub fn vlan_id(&self) -> Option<u16> {
        if !matches!(self.on.field, Field::CVlan | Field::SVlan) || self.operator != Operator::Equal {
            return None;
        }
        let n = self.value.len();
        let low = [*self.value.get(n.checked_sub(2)?)?, *self.value.get(n - 1)?];
        Some(u16::from_be_bytes(low) & 0x0FFF)
    }
}

/// A queue a matching frame is sent to: the kind of object that owns it
/// (as a `D6` leaf), that object's instance, the queue number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct QueueRef {
    pub owner: u16,
    pub instance: u8,
    pub queue: u8,
}

/// What happens to a frame that matches.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RuleResult {
    Nop,
    Discard,
    Forward,
    Queue(QueueRef),
    /// Load a value to be written to a field by a later insert or replace.
    Set {
        on: FieldRef,
        value: Vec<u8>,
    },
    /// Take part of the value from the frame's own field.
    Copy(FieldRef),
    Delete {
        field: Field,
        instance: u8,
    },
    Insert {
        field: Field,
        instance: u8,
    },
    Replace {
        field: Field,
        instance: u8,
    },
    Other {
        code: u8,
        parameters: Vec<u8>,
    },
}

mod code {
    pub const NOP: u8 = 0;
    pub const DISCARD: u8 = 1;
    pub const FORWARD: u8 = 2;
    pub const QUEUE: u8 = 3;
    pub const SET: u8 = 4;
    pub const COPY: u8 = 5;
    pub const DELETE: u8 = 6;
    pub const INSERT: u8 = 7;
    pub const REPLACE: u8 = 8;
}

/// One container of a rule.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Part {
    Header { precedence: u8 },
    Clause(Clause),
    Result(RuleResult),
    Terminator,
}

/// Why a container or a rule is refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RuleError {
    /// The container is empty or ends inside a field.
    Truncated,
    /// An unknown sub-type byte.
    Subtype(u8),
    /// A precedence above [`PRECEDENCE_MAX`].
    Precedence(u8),
    /// A clause, a result or a terminator outside a rule, or a commit
    /// without a complete rule.
    OutOfOrder,
    /// More clauses or results than [`Assembler`] keeps.
    TooLarge,
}

impl Part {
    /// Parse the value of one `D7/0501` container.
    pub fn parse(v: &[u8]) -> Result<Self, RuleError> {
        let (&sub, b) = v.split_first().ok_or(RuleError::Truncated)?;
        Ok(match sub {
            subtype::TERMINATOR => Self::Terminator,
            subtype::HEADER => Self::Header { precedence: *b.first().ok_or(RuleError::Truncated)? },
            subtype::CLAUSE => {
                let on = FieldRef::read(b).ok_or(RuleError::Truncated)?;
                let operator = Operator::from_code(*b.get(4).ok_or(RuleError::Truncated)?);
                let len = usize::from(*b.get(5).ok_or(RuleError::Truncated)?);
                let value = b.get(6..6 + len).ok_or(RuleError::Truncated)?.to_vec();
                Self::Clause(Clause { on, operator, value })
            }
            subtype::RESULT => {
                let (&c, p) = b.split_first().ok_or(RuleError::Truncated)?;
                let field_instance = || match p {
                    [f, i, ..] => Ok((Field::from_code(*f), *i)),
                    _ => Err(RuleError::Truncated),
                };
                Self::Result(match c {
                    code::NOP => RuleResult::Nop,
                    code::DISCARD => RuleResult::Discard,
                    code::FORWARD => RuleResult::Forward,
                    code::QUEUE => match p {
                        [o0, o1, instance, queue, ..] => RuleResult::Queue(QueueRef {
                            owner: u16::from_be_bytes([*o0, *o1]),
                            instance: *instance,
                            queue: *queue,
                        }),
                        _ => return Err(RuleError::Truncated),
                    },
                    code::SET => {
                        let on = FieldRef::read(p).ok_or(RuleError::Truncated)?;
                        RuleResult::Set { on, value: p[4..].to_vec() }
                    }
                    code::COPY => RuleResult::Copy(FieldRef::read(p).ok_or(RuleError::Truncated)?),
                    code::DELETE => field_instance().map(|(field, instance)| RuleResult::Delete { field, instance })?,
                    code::INSERT => field_instance().map(|(field, instance)| RuleResult::Insert { field, instance })?,
                    code::REPLACE => {
                        field_instance().map(|(field, instance)| RuleResult::Replace { field, instance })?
                    }
                    c => RuleResult::Other { code: c, parameters: p.to_vec() },
                })
            }
            other => return Err(RuleError::Subtype(other)),
        })
    }

    /// The value of the `D7/0501` container of this part.
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::new();
        match self {
            Self::Terminator => v.push(subtype::TERMINATOR),
            Self::Header { precedence } => v.extend_from_slice(&[subtype::HEADER, *precedence]),
            Self::Clause(c) => {
                v.push(subtype::CLAUSE);
                v.extend_from_slice(&c.on.bytes());
                v.push(c.operator.code());
                v.push(c.value.len() as u8);
                v.extend_from_slice(&c.value);
            }
            Self::Result(r) => {
                v.push(subtype::RESULT);
                match r {
                    RuleResult::Nop => v.push(code::NOP),
                    RuleResult::Discard => v.push(code::DISCARD),
                    RuleResult::Forward => v.push(code::FORWARD),
                    RuleResult::Queue(q) => {
                        let o = q.owner.to_be_bytes();
                        v.extend_from_slice(&[code::QUEUE, o[0], o[1], q.instance, q.queue]);
                    }
                    RuleResult::Set { on, value } => {
                        v.push(code::SET);
                        v.extend_from_slice(&on.bytes());
                        v.extend_from_slice(value);
                    }
                    RuleResult::Copy(on) => {
                        v.push(code::COPY);
                        v.extend_from_slice(&on.bytes());
                    }
                    RuleResult::Delete { field, instance } => {
                        v.extend_from_slice(&[code::DELETE, field.code(), *instance])
                    }
                    RuleResult::Insert { field, instance } => {
                        v.extend_from_slice(&[code::INSERT, field.code(), *instance])
                    }
                    RuleResult::Replace { field, instance } => {
                        v.extend_from_slice(&[code::REPLACE, field.code(), *instance])
                    }
                    RuleResult::Other { code, parameters } => {
                        v.push(*code);
                        v.extend_from_slice(parameters);
                    }
                }
            }
        }
        v
    }
}

/// A whole rule.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Rule {
    /// 0 to [`PRECEDENCE_MAX`].
    pub precedence: u8,
    pub clauses: Vec<Clause>,
    pub results: Vec<RuleResult>,
}

impl Rule {
    /// The rule's parts in wire order: header, clauses, results, terminator.
    pub fn parts(&self) -> Vec<Part> {
        let mut parts = Vec::with_capacity(2 + self.clauses.len() + self.results.len());
        parts.push(Part::Header { precedence: self.precedence });
        parts.extend(self.clauses.iter().cloned().map(Part::Clause));
        parts.extend(self.results.iter().cloned().map(Part::Result));
        parts.push(Part::Terminator);
        parts
    }

    /// Append the rule's `D7/0501` containers to `w`.
    pub fn write(&self, w: &mut ListWriter) -> Result<(), Full> {
        for part in self.parts() {
            w.value(ATTRIBUTE, &part.encode())?;
        }
        Ok(())
    }

    /// The VLAN identifiers the rule's clauses compare for equality.
    pub fn vlan_ids(&self) -> impl Iterator<Item = u16> + '_ {
        self.clauses.iter().filter_map(Clause::vlan_id)
    }
}

/// Collects the containers of a rule until it is committed.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Assembler {
    rule: Option<Rule>,
    terminated: bool,
}

impl Assembler {
    /// Most clauses, and most results, of one rule.
    pub const MAX_PARTS: usize = 32;

    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the rule being described.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Take one part. A header starts a new rule, whatever came before. An
    /// error drops the rule being described.
    pub fn push(&mut self, part: Part) -> Result<(), RuleError> {
        let outcome = self.accept(part);
        if outcome.is_err() {
            self.reset();
        }
        outcome
    }

    fn accept(&mut self, part: Part) -> Result<(), RuleError> {
        if let Part::Header { precedence } = part {
            self.reset();
            if precedence > PRECEDENCE_MAX {
                return Err(RuleError::Precedence(precedence));
            }
            self.rule = Some(Rule { precedence, ..Rule::default() });
            return Ok(());
        }
        let rule = match &mut self.rule {
            Some(rule) if !self.terminated => rule,
            _ => return Err(RuleError::OutOfOrder),
        };
        match part {
            Part::Clause(c) if rule.clauses.len() < Self::MAX_PARTS => rule.clauses.push(c),
            Part::Result(r) if rule.results.len() < Self::MAX_PARTS => rule.results.push(r),
            Part::Clause(_) | Part::Result(_) => return Err(RuleError::TooLarge),
            Part::Terminator => self.terminated = true,
            Part::Header { .. } => unreachable!("handled above"),
        }
        Ok(())
    }

    /// The rule described, when it is complete (header to terminator). The
    /// assembler is left empty either way.
    pub fn take(&mut self) -> Result<Rule, RuleError> {
        let complete = self.terminated;
        let rule = self.rule.take();
        self.reset();
        match rule {
            Some(rule) if complete => Ok(rule),
            _ => Err(RuleError::OutOfOrder),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::hex;
    use super::super::{Dialect, Tlvs};
    use super::*;
    use std::vec;

    /// "Frames of C-VLAN 835 go to queue 0 of link 0", precedence 9.
    fn upstream_rule(vid: u16, queue: u8) -> Rule {
        Rule {
            precedence: 9,
            clauses: vec![Clause::c_vlan(vid)],
            results: vec![RuleResult::Forward, RuleResult::Queue(QueueRef { owner: 2, instance: 0, queue })],
        }
    }

    #[test]
    fn wire_layout_of_a_vlan_rule() {
        let mut w = ListWriter::for_frame(Dialect::default());
        upstream_rule(835, 0).write(&mut w).unwrap();
        let want = hex("D7 0501 02 01 09 \
             D7 0501 0B 02 08 00 14 00 01 04 00000343 \
             D7 0501 02 03 02 \
             D7 0501 06 03 03 0002 00 00 \
             D7 0501 01 00 \
             00");
        assert_eq!(w.finish(), want);
    }

    #[test]
    fn rules_round_trip_through_the_assembler() {
        let rule = Rule {
            precedence: 3,
            clauses: vec![
                Clause::c_vlan(836),
                Clause { on: FieldRef::whole(Field::EtherType), operator: Operator::Exists, value: vec![] },
            ],
            results: vec![
                RuleResult::Set { on: FieldRef::whole(Field::CVlan), value: vec![0x81, 0x00, 0xE0, 0x00] },
                RuleResult::Copy(FieldRef::C_VLAN_ID),
                RuleResult::Replace { field: Field::CVlan, instance: 0 },
                RuleResult::Insert { field: Field::SVlan, instance: 1 },
                RuleResult::Delete { field: Field::SVlan, instance: 0 },
                RuleResult::Queue(QueueRef { owner: 3, instance: 0, queue: 1 }),
                RuleResult::Other { code: 0x55, parameters: vec![1, 2, 3] },
                RuleResult::Nop,
                RuleResult::Discard,
            ],
        };
        let mut w = ListWriter::for_frame(Dialect::default());
        rule.write(&mut w).unwrap();
        let list = w.finish();
        let mut a = Assembler::new();
        for tlv in Tlvs::new(&list, Dialect::default()) {
            a.push(Part::parse(tlv.unwrap().payload.value()).unwrap()).unwrap();
        }
        assert_eq!(a.take(), Ok(rule.clone()));
        assert_eq!(rule.vlan_ids().collect::<Vec<_>>(), [836]);
        // Nothing is left to commit twice.
        assert_eq!(a.take(), Err(RuleError::OutOfOrder));
    }

    #[test]
    fn field_and_operator_codes() {
        for c in 0..=255u8 {
            assert_eq!(Field::from_code(c).code(), c);
            assert_eq!(Operator::from_code(c).code(), c);
        }
        assert_eq!(Field::from_code(8), Field::CVlan);
        assert_eq!(Field::from_code(0x15), Field::Other(0x15));
    }

    #[test]
    fn vlan_identifier_of_a_clause() {
        assert_eq!(Clause::c_vlan(835).vlan_id(), Some(835));
        let wide = Clause {
            on: FieldRef::whole(Field::SVlan),
            operator: Operator::Equal,
            value: vec![0x88, 0xA8, 0xE3, 0x44],
        };
        assert_eq!(wide.vlan_id(), Some(836));
        let short = Clause { on: FieldRef::C_VLAN_ID, operator: Operator::Equal, value: vec![1] };
        assert_eq!(short.vlan_id(), None);
        let other =
            Clause { on: FieldRef::whole(Field::EtherType), operator: Operator::Equal, value: vec![0x08, 0x00] };
        assert_eq!(other.vlan_id(), None);
        let differs = Clause { operator: Operator::NotEqual, ..Clause::c_vlan(835) };
        assert_eq!(differs.vlan_id(), None);
    }

    #[test]
    fn malformed_parts() {
        assert_eq!(Part::parse(&[]), Err(RuleError::Truncated));
        assert_eq!(Part::parse(&[1]), Err(RuleError::Truncated));
        assert_eq!(Part::parse(&[4]), Err(RuleError::Subtype(4)));
        // Clause cut in its field reference, before its length, in its value.
        assert_eq!(Part::parse(&[2, 8, 0, 0x14]), Err(RuleError::Truncated));
        assert_eq!(Part::parse(&[2, 8, 0, 0x14, 0, 1]), Err(RuleError::Truncated));
        assert_eq!(Part::parse(&[2, 8, 0, 0x14, 0, 1, 4, 0, 0, 3]), Err(RuleError::Truncated));
        // Results cut in their parameters.
        assert_eq!(Part::parse(&[3]), Err(RuleError::Truncated));
        assert_eq!(Part::parse(&[3, 3, 0, 2, 0]), Err(RuleError::Truncated));
        assert_eq!(Part::parse(&[3, 4, 8, 0, 0]), Err(RuleError::Truncated));
        assert_eq!(Part::parse(&[3, 5, 8]), Err(RuleError::Truncated));
        assert_eq!(Part::parse(&[3, 6, 8]), Err(RuleError::Truncated));
        // Bytes after a complete part are ignored.
        assert_eq!(Part::parse(&[0, 0xFF]), Ok(Part::Terminator));
        assert_eq!(Part::parse(&[3, 2, 0xFF]), Ok(Part::Result(RuleResult::Forward)));
    }

    #[test]
    fn assembler_enforces_the_order() {
        let mut a = Assembler::new();
        assert_eq!(a.push(Part::Terminator), Err(RuleError::OutOfOrder));
        assert_eq!(a.push(Part::Clause(Clause::c_vlan(1))), Err(RuleError::OutOfOrder));
        assert_eq!(a.take(), Err(RuleError::OutOfOrder));
        assert_eq!(a.push(Part::Header { precedence: 16 }), Err(RuleError::Precedence(16)));
        assert_eq!(a.push(Part::Terminator), Err(RuleError::OutOfOrder));
        // A rule without terminator is not committed.
        a.push(Part::Header { precedence: 1 }).unwrap();
        a.push(Part::Result(RuleResult::Forward)).unwrap();
        assert_eq!(a.take(), Err(RuleError::OutOfOrder));
        // Nothing may follow the terminator but a new header.
        a.push(Part::Header { precedence: 1 }).unwrap();
        a.push(Part::Terminator).unwrap();
        assert_eq!(a.push(Part::Result(RuleResult::Forward)), Err(RuleError::OutOfOrder));
        assert_eq!(a.take(), Err(RuleError::OutOfOrder));
        // A header restarts the rule.
        a.push(Part::Header { precedence: 1 }).unwrap();
        a.push(Part::Clause(Clause::c_vlan(1))).unwrap();
        a.push(Part::Header { precedence: 2 }).unwrap();
        a.push(Part::Terminator).unwrap();
        assert_eq!(a.take(), Ok(Rule { precedence: 2, ..Rule::default() }));
    }

    #[test]
    fn assembler_bounds_a_rule() {
        let mut a = Assembler::new();
        a.push(Part::Header { precedence: 0 }).unwrap();
        for _ in 0..Assembler::MAX_PARTS {
            a.push(Part::Result(RuleResult::Nop)).unwrap();
        }
        assert_eq!(a.push(Part::Result(RuleResult::Nop)), Err(RuleError::TooLarge));
        assert_eq!(a.take(), Err(RuleError::OutOfOrder));
    }
}
