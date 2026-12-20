//! Port Ingress Rules, checked and translated into what a classifier does.
//!
//! A rule as it travels ([`Rule`]) is a list of clauses and results in the
//! terms of the protocol: field codes, bits to skip, operator codes, result
//! codes in any order. [`PortRule`] is the same rule in the terms of a
//! forwarding engine: the direction of the frames it sees, the conditions on
//! a frame's fields, the verdict, the queue, and the edits of VLAN tags. A
//! platform programs a classifier from it; the agent also uses it to refuse
//! a rule that cannot mean anything before it reaches the hardware.
//!
//! Two kinds of refusal:
//!
//! - [`Refusal::Invalid`]: the rule contradicts itself or the provisioning
//!   (a field cut beyond its width, two verdicts, a queue that the queue
//!   configuration does not have, a queue of the wrong side). The OLT is
//!   told "bad parameters", the hardware is not asked.
//! - [`Refusal::Unsupported`]: the rule is coherent but uses a field or a
//!   result this translation does not cover (IP fields, custom fields,
//!   unknown result codes). Whether it is applied is up to the platform.
//!
//! Results that build a tag (Set, Copy) are gathered per field before the
//! Insert or Replace that uses them, whatever their order in the rule: an
//! OLT may send Replace before Copy.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use dpoe_oam::dpoe::object::{Object, ObjectKind};
use dpoe_oam::dpoe::queue::QueueConfig;
use dpoe_oam::dpoe::rule::{Clause, Field, FieldRef, Operator, QueueRef, Rule, RuleResult};

/// Which way the frames a rule sees travel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    /// Ingress of a user port: towards the PON.
    Upstream,
    /// Ingress of the PON port: towards the user ports.
    Downstream,
}

/// The two kinds of VLAN tag a rule can look at or change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TagKind {
    Customer,
    Service,
}

/// The field a condition looks at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    /// A VLAN tag, TPID and TCI as one 32-bit word, by occurrence.
    Tag {
        kind: TagKind,
        instance: u8,
    },
    EtherType,
    DestinationMac,
    SourceMac,
    /// The index of the logical link a downstream frame arrived on.
    LinkIndex,
}

/// The bits of a field that a condition compares: `bits` bits, `shift` bits
/// above the least significant bit of the field.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Bits {
    pub shift: u8,
    pub bits: u8,
}

impl Bits {
    /// The mask of these bits in the field's own position.
    pub const fn mask(self) -> u64 {
        let ones = if self.bits >= 64 { u64::MAX } else { (1u64 << self.bits) - 1 };
        ones << self.shift
    }
}

/// How a condition compares.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Test {
    /// No frame matches.
    Never,
    Equal(u64),
    NotEqual(u64),
    AtMost(u64),
    AtLeast(u64),
    /// The field is in the frame (a tag is present).
    Present,
    Absent,
}

/// One condition: a frame matches when every condition of the rule holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Condition {
    pub key: Key,
    /// The bits compared. Values of [`Test`] are right-aligned: the value
    /// of the bits, not of the field.
    pub bits: Bits,
    pub test: Test,
}

impl Condition {
    /// The identifier of the first customer VLAN tag this condition asks
    /// for, when it is that kind of condition.
    pub fn customer_vid(&self) -> Option<u16> {
        match (self.key, self.bits, self.test) {
            (Key::Tag { kind: TagKind::Customer, instance: 0 }, Bits { shift: 0, bits: 12 }, Test::Equal(v)) => {
                Some(v as u16)
            }
            _ => None,
        }
    }
}

/// What becomes of a frame that matches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// The rule says neither: the frame goes on as it would without it.
    Unchanged,
    Discard,
    Forward,
}

/// The value of a tag a rule writes: a 32-bit word (TPID, then PCP, DEI and
/// VID) of which the bits of `from_frame` are taken from the tag the frame
/// carries.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TagValue {
    pub word: u32,
    pub from_frame: u32,
    /// The occurrence of the frame's tag the copied bits come from.
    pub source_instance: u8,
}

impl TagValue {
    const VID: u32 = 0x0FFF;
    const PCP: u32 = 0xE000;
    const DEI: u32 = 0x1000;
    const TPID: u32 = 0xFFFF_0000;

    fn part(&self, mask: u32, shift: u32) -> Option<u16> {
        (self.from_frame & mask == 0).then_some(((self.word & mask) >> shift) as u16)
    }

    /// The TPID written, unless it is taken from the frame.
    pub fn tpid(&self) -> Option<u16> {
        self.part(Self::TPID, 16)
    }

    pub fn pcp(&self) -> Option<u8> {
        self.part(Self::PCP, 13).map(|v| v as u8)
    }

    pub fn dei(&self) -> Option<bool> {
        self.part(Self::DEI, 12).map(|v| v != 0)
    }

    pub fn vid(&self) -> Option<u16> {
        self.part(Self::VID, 0)
    }
}

/// A change to the VLAN tags of a matching frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TagEdit {
    Replace { kind: TagKind, instance: u8, value: TagValue },
    Insert { kind: TagKind, instance: u8, value: TagValue },
    Delete { kind: TagKind, instance: u8 },
}

/// A rule, as a classifier applies it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PortRule {
    /// The port whose ingress the rule classifies.
    pub port: Object,
    pub direction: Direction,
    /// 0 to 15: the lower, the earlier the rule is tried.
    pub precedence: u8,
    /// All must hold; none: every frame matches.
    pub conditions: Vec<Condition>,
    pub verdict: Verdict,
    /// The queue a matching frame is sent to: of a link upstream, of a user
    /// port downstream.
    pub queue: Option<QueueRef>,
    /// In the order they apply.
    pub tags: Vec<TagEdit>,
}

/// Why a rule is not translated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The rule cannot mean anything here: answered "bad parameters".
    Invalid(&'static str),
    /// The rule may be right, but this translation does not cover it.
    Unsupported(&'static str),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(why) => write!(f, "invalid rule: {why}"),
            Self::Unsupported(why) => write!(f, "rule not translated: {why}"),
        }
    }
}

/// The width of a field, in bits.
const fn width(field: Field) -> Option<u8> {
    Some(match field {
        Field::LinkIndex | Field::EtherType | Field::L4SourcePort | Field::L4DestinationPort => 16,
        Field::DestinationMac | Field::SourceMac | Field::BackboneDestinationMac | Field::BackboneSourceMac => 48,
        Field::ITag | Field::SVlan | Field::CVlan | Field::Mpls | Field::Ipv4Source | Field::Ipv4Destination => 32,
        Field::IpTrafficClass | Field::IpTtl | Field::IpProtocol | Field::Ipv6NextHeader => 8,
        Field::Ipv6FlowLabel => 20,
        Field::Ipv6Source | Field::Ipv6Destination => 128,
        Field::Other(_) => return None,
    })
}

fn tag_kind(field: Field) -> Option<TagKind> {
    match field {
        Field::CVlan => Some(TagKind::Customer),
        Field::SVlan => Some(TagKind::Service),
        _ => None,
    }
}

/// The bits a field reference names, checked against the field's width.
fn bits_of(on: FieldRef) -> Result<Bits, Refusal> {
    let Some(width) = width(on.field) else {
        return Err(Refusal::Unsupported("a field this translation does not know"));
    };
    let skipped = u16::from(on.msb_skip) + u16::from(on.lsb_skip);
    if skipped >= u16::from(width) {
        return Err(Refusal::Invalid("bits skipped beyond the width of the field"));
    }
    Ok(Bits { shift: on.lsb_skip, bits: width - skipped as u8 })
}

/// A big-endian value that must fit `bits` bits.
fn value_of(bytes: &[u8], bits: Bits) -> Result<u64, Refusal> {
    if bytes.len() > 16 {
        return Err(Refusal::Invalid("a value longer than any field"));
    }
    let mut v: u128 = 0;
    for &b in bytes {
        v = v << 8 | u128::from(b);
    }
    let limit = if bits.bits >= 128 { u128::MAX } else { (1u128 << bits.bits) - 1 };
    if v > limit {
        return Err(Refusal::Invalid("a value wider than the bits it is compared with"));
    }
    u64::try_from(v).map_err(|_| Refusal::Unsupported("a value wider than 64 bits"))
}

fn condition(c: &Clause) -> Result<Option<Condition>, Refusal> {
    match c.operator {
        Operator::Always => return Ok(None),
        Operator::Other(_) => return Err(Refusal::Invalid("an unknown operator")),
        _ => {}
    }
    let bits = bits_of(c.on)?;
    let key = match (tag_kind(c.on.field), c.on.field) {
        (Some(kind), _) => Key::Tag { kind, instance: c.on.instance },
        (None, Field::EtherType) => Key::EtherType,
        (None, Field::DestinationMac) => Key::DestinationMac,
        (None, Field::SourceMac) => Key::SourceMac,
        (None, Field::LinkIndex) => Key::LinkIndex,
        _ => return Err(Refusal::Unsupported("a condition on a field other than a tag, the EtherType or an address")),
    };
    let test = match c.operator {
        Operator::Never => Test::Never,
        Operator::Exists => Test::Present,
        Operator::NotExists => Test::Absent,
        Operator::Equal => Test::Equal(value_of(&c.value, bits)?),
        Operator::NotEqual => Test::NotEqual(value_of(&c.value, bits)?),
        Operator::LessOrEqual => Test::AtMost(value_of(&c.value, bits)?),
        Operator::GreaterOrEqual => Test::AtLeast(value_of(&c.value, bits)?),
        Operator::Always | Operator::Other(_) => unreachable!("handled above"),
    };
    Ok(Some(Condition { key, bits, test }))
}

/// The tag value being built for one kind of tag.
#[derive(Clone, Copy, Default)]
struct Building {
    word: u32,
    set: u32,
    from_frame: u32,
    source_instance: u8,
}

impl Building {
    fn any(&self) -> bool {
        self.set | self.from_frame != 0
    }
}

/// Check `queue` against the side of the rule and the queues provisioned.
fn check_queue(direction: Direction, queue: QueueRef, queues: Option<&QueueConfig>) -> Result<(), Refusal> {
    let (owner, table) = match direction {
        Direction::Upstream => (ObjectKind::Link, queues.map(|q| &q.links)),
        Direction::Downstream => (ObjectKind::UserPort, queues.map(|q| &q.ports)),
    };
    if queue.owner != owner.leaf() {
        return Err(Refusal::Invalid(match direction {
            Direction::Upstream => "an upstream frame sent to a queue that is not a link's",
            Direction::Downstream => "a downstream frame sent to a queue that is not a user port's",
        }));
    }
    if let Some(table) = table {
        let fits = table.get(usize::from(queue.instance)).is_some_and(|q| usize::from(queue.queue) < q.len());
        if !fits {
            return Err(Refusal::Invalid("a queue the queue configuration does not have"));
        }
    }
    Ok(())
}

impl PortRule {
    /// Translate `rule`, committed to `port`. `queues` is the queue
    /// configuration the OLT set, when it set one: queues are then checked
    /// against it.
    pub fn translate(port: Object, rule: &Rule, queues: Option<&QueueConfig>) -> Result<Self, Refusal> {
        let direction = match port.kind {
            ObjectKind::UserPort => Direction::Upstream,
            ObjectKind::NetworkPort => Direction::Downstream,
            _ => return Err(Refusal::Invalid("a rule on an object that is not a port")),
        };
        let mut conditions = Vec::new();
        for clause in &rule.clauses {
            conditions.extend(condition(clause)?);
        }
        let (mut discard, mut forward, mut queue) = (false, false, None);
        // Per kind of tag: the value that Set and Copy build.
        let mut building = [Building::default(); 2];
        let slot = |kind: TagKind| if kind == TagKind::Customer { 0 } else { 1 };
        let mut edits: Vec<(u8, TagKind, u8)> = Vec::new();
        for result in &rule.results {
            match result {
                RuleResult::Nop => {}
                RuleResult::Discard => discard = true,
                RuleResult::Forward => forward = true,
                RuleResult::Queue(q) => {
                    if queue.is_some_and(|known| known != *q) {
                        return Err(Refusal::Invalid("two different queues"));
                    }
                    check_queue(direction, *q, queues)?;
                    queue = Some(*q);
                }
                RuleResult::Set { on, value } => {
                    let kind =
                        tag_kind(on.field).ok_or(Refusal::Unsupported("a value set on a field other than a tag"))?;
                    let bits = bits_of(*on)?;
                    let v = value_of(value, bits)? as u32;
                    let b = &mut building[slot(kind)];
                    let mask = bits.mask() as u32;
                    b.word = b.word & !mask | v << bits.shift;
                    b.set |= mask;
                    b.from_frame &= !mask;
                }
                RuleResult::Copy(on) => {
                    let kind = tag_kind(on.field).ok_or(Refusal::Unsupported("a copy of a field other than a tag"))?;
                    let mask = bits_of(*on)?.mask() as u32;
                    let b = &mut building[slot(kind)];
                    b.from_frame |= mask;
                    b.set &= !mask;
                    b.source_instance = on.instance;
                }
                RuleResult::Delete { field, instance }
                | RuleResult::Insert { field, instance }
                | RuleResult::Replace { field, instance } => {
                    let kind = tag_kind(*field).ok_or(Refusal::Unsupported("an edit of a field other than a tag"))?;
                    let code = match result {
                        RuleResult::Delete { .. } => 0,
                        RuleResult::Insert { .. } => 1,
                        _ => 2,
                    };
                    edits.push((code, kind, *instance));
                }
                RuleResult::Other { .. } => {
                    return Err(Refusal::Unsupported("a result code this translation does not know"));
                }
            }
        }
        if discard && (forward || queue.is_some()) {
            return Err(Refusal::Invalid("a frame both discarded and forwarded"));
        }
        let mut tags = Vec::with_capacity(edits.len());
        for (code, kind, instance) in edits {
            let b = building[slot(kind)];
            let value =
                TagValue { word: b.word & !b.from_frame, from_frame: b.from_frame, source_instance: b.source_instance };
            tags.push(match code {
                0 => TagEdit::Delete { kind, instance },
                _ if !b.any() => return Err(Refusal::Invalid("a tag inserted or replaced without a value")),
                1 => TagEdit::Insert { kind, instance, value },
                _ => TagEdit::Replace { kind, instance, value },
            });
        }
        let verdict = match (discard, forward || queue.is_some()) {
            (true, _) => Verdict::Discard,
            (false, true) => Verdict::Forward,
            (false, false) => Verdict::Unchanged,
        };
        Ok(Self { port, direction, precedence: rule.precedence, conditions, verdict, queue, tags })
    }

    /// The customer VLAN identifier the rule matches on, when it matches on
    /// one and only that.
    pub fn customer_vid(&self) -> Option<u16> {
        match self.conditions.as_slice() {
            [c] => c.customer_vid(),
            _ => None,
        }
    }
}

impl fmt::Display for TagKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Customer => "C-tag",
            Self::Service => "S-tag",
        })
    }
}

fn describe_key(key: Key) -> String {
    match key {
        Key::Tag { kind, instance: 0 } => format!("{kind}"),
        Key::Tag { kind, instance } => format!("{kind} {instance}"),
        Key::EtherType => "EtherType".into(),
        Key::DestinationMac => "destination".into(),
        Key::SourceMac => "source".into(),
        Key::LinkIndex => "link index".into(),
    }
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(vid) = self.customer_vid() {
            return write!(f, "C-VLAN {vid}");
        }
        let key = describe_key(self.key);
        let part = match self.key {
            Key::Tag { .. } if self.bits == (Bits { shift: 0, bits: 12 }) => format!("{key} VID"),
            Key::Tag { .. } if self.bits == (Bits { shift: 13, bits: 3 }) => format!("{key} PCP"),
            _ if self.bits.shift == 0 && width_of_key(self.key) == Some(self.bits.bits) => key,
            _ => format!("{key} bits {}..{}", self.bits.shift, self.bits.shift + self.bits.bits),
        };
        match self.test {
            Test::Never => write!(f, "never"),
            Test::Equal(v) => write!(f, "{part} = {v:#x}"),
            Test::NotEqual(v) => write!(f, "{part} != {v:#x}"),
            Test::AtMost(v) => write!(f, "{part} <= {v:#x}"),
            Test::AtLeast(v) => write!(f, "{part} >= {v:#x}"),
            Test::Present => write!(f, "{part} present"),
            Test::Absent => write!(f, "{part} absent"),
        }
    }
}

fn width_of_key(key: Key) -> Option<u8> {
    match key {
        Key::Tag { .. } => Some(32),
        Key::EtherType | Key::LinkIndex => Some(16),
        Key::DestinationMac | Key::SourceMac => Some(48),
    }
}

impl fmt::Display for TagValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let show = |f: &mut fmt::Formatter<'_>, name: &str, v: Option<u16>| match v {
            Some(v) => write!(f, " {name} {v}"),
            None => write!(f, " {name} from the frame"),
        };
        match self.tpid() {
            Some(t) => write!(f, "TPID {t:#06x}")?,
            None => write!(f, "TPID from the frame")?,
        }
        show(f, "PCP", self.pcp().map(u16::from))?;
        show(f, "DEI", self.dei().map(u16::from))?;
        show(f, "VID", self.vid())
    }
}

impl fmt::Display for TagEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Replace { kind, instance, value } => write!(f, "replace {kind} {instance} with {value}"),
            Self::Insert { kind, instance, value } => write!(f, "insert {kind} {instance}: {value}"),
            Self::Delete { kind, instance } => write!(f, "delete {kind} {instance}"),
        }
    }
}

impl fmt::Display for PortRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ingress, precedence {}: ", self.port, self.precedence)?;
        if self.conditions.is_empty() {
            f.write_str("every frame")?;
        }
        for (i, c) in self.conditions.iter().enumerate() {
            write!(f, "{}{c}", if i > 0 { " and " } else { "" })?;
        }
        for edit in &self.tags {
            write!(f, ", {edit}")?;
        }
        match self.verdict {
            Verdict::Discard => f.write_str(", discard")?,
            Verdict::Forward => f.write_str(", forward")?,
            Verdict::Unchanged => {}
        }
        if let Some(q) = self.queue {
            let owner = Object { kind: ObjectKind::from_leaf(q.owner), instance: q.instance };
            write!(f, " to queue {} of {owner}", q.queue)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn queues() -> QueueConfig {
        QueueConfig { links: vec![vec![0x14, 0x5A]], ports: vec![vec![0x0A, 0x0A]] }
    }

    fn upstream(vid: u16, queue: u8) -> Rule {
        Rule {
            precedence: 9,
            clauses: vec![Clause::c_vlan(vid)],
            results: vec![RuleResult::Forward, RuleResult::Queue(QueueRef { owner: 2, instance: 0, queue })],
        }
    }

    /// The downstream rule of a line: priority 7 on the management VLAN,
    /// its identifier kept, in the order the results arrive on the line.
    fn downstream_priority() -> Rule {
        Rule {
            precedence: 9,
            clauses: vec![Clause::c_vlan(835)],
            results: vec![
                RuleResult::Set { on: FieldRef::whole(Field::CVlan), value: vec![0x81, 0x00, 0xE0, 0x00] },
                RuleResult::Replace { field: Field::CVlan, instance: 0 },
                RuleResult::Copy(FieldRef::C_VLAN_ID),
                RuleResult::Queue(QueueRef { owner: 3, instance: 0, queue: 0 }),
                RuleResult::Forward,
            ],
        }
    }

    #[test]
    fn an_upstream_vlan_rule() {
        let r = PortRule::translate(Object::user_port(0), &upstream(836, 1), Some(&queues())).unwrap();
        assert_eq!(r.direction, Direction::Upstream);
        assert_eq!(r.customer_vid(), Some(836));
        assert_eq!(r.verdict, Verdict::Forward);
        assert_eq!(r.queue, Some(QueueRef { owner: 2, instance: 0, queue: 1 }));
        assert!(r.tags.is_empty());
        assert_eq!(r.to_string(), "user-port 0 ingress, precedence 9: C-VLAN 836, forward to queue 1 of link 0");
    }

    #[test]
    fn a_priority_rewrite_whatever_the_order_of_its_results() {
        let r = PortRule::translate(Object::network_port(0), &downstream_priority(), Some(&queues())).unwrap();
        assert_eq!(r.direction, Direction::Downstream);
        let [TagEdit::Replace { kind: TagKind::Customer, instance: 0, value }] = r.tags[..] else {
            panic!("{:?}", r.tags);
        };
        assert_eq!((value.tpid(), value.pcp(), value.dei(), value.vid()), (Some(0x8100), Some(7), Some(false), None));
        assert_eq!(value.from_frame, 0x0FFF);
        // Copy before Replace means the same.
        let mut other = downstream_priority();
        other.results.swap(1, 2);
        assert_eq!(PortRule::translate(Object::network_port(0), &other, None).unwrap().tags, r.tags);
        assert_eq!(
            r.to_string(),
            "pon-port 0 ingress, precedence 9: C-VLAN 835, replace C-tag 0 with TPID 0x8100 PCP 7 DEI 0 \
             VID from the frame, forward to queue 0 of user-port 0"
        );
    }

    #[test]
    fn queues_are_checked_against_the_side_and_the_provisioning() {
        let up = |queue| PortRule::translate(Object::user_port(0), &upstream(835, queue), Some(&queues()));
        assert!(up(1).is_ok());
        assert_eq!(up(2), Err(Refusal::Invalid("a queue the queue configuration does not have")));
        // Without a queue configuration, nothing to check against.
        assert!(PortRule::translate(Object::user_port(0), &upstream(835, 7), None).is_ok());
        // Upstream frames to a user port's queue, downstream to a link's.
        let wrong = PortRule::translate(Object::network_port(0), &upstream(835, 0), None);
        assert!(matches!(wrong, Err(Refusal::Invalid(_))));
        let mut to_port = upstream(835, 0);
        to_port.results[1] = RuleResult::Queue(QueueRef { owner: 3, instance: 0, queue: 0 });
        assert!(matches!(PortRule::translate(Object::user_port(0), &to_port, None), Err(Refusal::Invalid(_))));
        let mut two = upstream(835, 0);
        two.results.push(RuleResult::Queue(QueueRef { owner: 2, instance: 0, queue: 1 }));
        assert_eq!(
            PortRule::translate(Object::user_port(0), &two, None),
            Err(Refusal::Invalid("two different queues"))
        );
    }

    #[test]
    fn contradictions_are_invalid() {
        let port = Object::user_port(0);
        let with = |clauses: Vec<Clause>, results: Vec<RuleResult>| {
            PortRule::translate(port, &Rule { precedence: 1, clauses, results }, None)
        };
        let invalid = |r: Result<PortRule, Refusal>| matches!(r, Err(Refusal::Invalid(_)));
        assert!(invalid(with(vec![], vec![RuleResult::Discard, RuleResult::Forward])));
        // Bits skipped beyond the field, a value wider than its bits, an
        // unknown operator.
        let skip = FieldRef { field: Field::CVlan, instance: 0, msb_skip: 20, lsb_skip: 12 };
        assert!(invalid(with(vec![Clause { on: skip, operator: Operator::Equal, value: vec![1] }], vec![])));
        assert!(invalid(with(vec![Clause { value: vec![0x10, 0x00], ..Clause::c_vlan(0) }], vec![])));
        assert!(invalid(with(vec![Clause { operator: Operator::Other(9), ..Clause::c_vlan(1) }], vec![])));
        // A tag replaced with nothing to put in it.
        assert!(invalid(with(vec![], vec![RuleResult::Replace { field: Field::CVlan, instance: 0 }])));
        // On an object that is not a port.
        assert!(invalid(PortRule::translate(Object::link(0), &upstream(835, 0), None)));
    }

    #[test]
    fn what_is_coherent_but_not_covered() {
        let port = Object::user_port(0);
        let ip =
            Clause { on: FieldRef::whole(Field::Ipv4Destination), operator: Operator::Equal, value: vec![10, 0, 0, 1] };
        let rule = Rule { precedence: 1, clauses: vec![ip], results: vec![RuleResult::Forward] };
        assert!(matches!(PortRule::translate(port, &rule, None), Err(Refusal::Unsupported(_))));
        let other = Rule {
            precedence: 1,
            clauses: vec![],
            results: vec![RuleResult::Other { code: 0x55, parameters: vec![] }],
        };
        assert!(matches!(PortRule::translate(port, &other, None), Err(Refusal::Unsupported(_))));
        let custom = Clause { on: FieldRef::whole(Field::Other(0x18)), operator: Operator::Equal, value: vec![1] };
        let rule = Rule { precedence: 1, clauses: vec![custom], results: vec![] };
        assert!(matches!(PortRule::translate(port, &rule, None), Err(Refusal::Unsupported(_))));
    }

    #[test]
    fn other_conditions() {
        let port = Object::network_port(0);
        let clauses = vec![
            Clause { on: FieldRef::whole(Field::EtherType), operator: Operator::Equal, value: vec![0x88, 0x8E] },
            Clause { on: FieldRef::whole(Field::SVlan), operator: Operator::NotExists, value: vec![] },
            Clause {
                on: FieldRef { field: Field::CVlan, instance: 0, msb_skip: 16, lsb_skip: 13 },
                operator: Operator::GreaterOrEqual,
                value: vec![5],
            },
            Clause { on: FieldRef::whole(Field::LinkIndex), operator: Operator::Always, value: vec![] },
        ];
        let r = PortRule::translate(port, &Rule { precedence: 0, clauses, results: vec![RuleResult::Discard] }, None)
            .unwrap();
        assert_eq!(r.conditions.len(), 3);
        assert_eq!(r.conditions[2].bits, Bits { shift: 13, bits: 3 });
        assert_eq!(r.verdict, Verdict::Discard);
        assert_eq!(
            r.to_string(),
            "pon-port 0 ingress, precedence 0: EtherType = 0x888e and S-tag absent and C-tag PCP >= 0x5, discard"
        );
        // An empty rule matches every frame and changes nothing.
        let empty = PortRule::translate(port, &Rule::default(), None).unwrap();
        assert_eq!((empty.conditions.len(), empty.verdict), (0, Verdict::Unchanged));
    }

    #[test]
    fn inserting_and_removing_tags() {
        let port = Object::user_port(0);
        let results = vec![
            RuleResult::Set { on: FieldRef::whole(Field::SVlan), value: vec![0x88, 0xA8, 0x00, 0x64] },
            RuleResult::Insert { field: Field::SVlan, instance: 0 },
            RuleResult::Delete { field: Field::CVlan, instance: 0 },
        ];
        let r = PortRule::translate(port, &Rule { precedence: 2, clauses: vec![], results }, None).unwrap();
        let TagEdit::Insert { kind: TagKind::Service, value, .. } = r.tags[0] else { panic!() };
        assert_eq!((value.tpid(), value.pcp(), value.vid(), value.from_frame), (Some(0x88A8), Some(0), Some(100), 0));
        assert_eq!(r.tags[1], TagEdit::Delete { kind: TagKind::Customer, instance: 0 });
    }
}
