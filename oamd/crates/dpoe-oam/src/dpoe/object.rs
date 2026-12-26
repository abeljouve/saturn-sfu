//! Object contexts: the object a variable applies to is named by the last
//! `D6` container before it.
//!
//! ```text
//!   D6 | object type (2) | width | instance
//! ```
//!
//! The instance of the ONU, a port or a link is one byte. A queue is named by
//! four: the type of the object that owns it (2), that object's instance and
//! the queue number.

use super::{Full, ListWriter, Payload, Tlv, Variable, branch};
use core::fmt;

/// The kinds of object, by `D6` leaf.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum ObjectKind {
    Onu,
    /// The network (PON) port.
    NetworkPort,
    /// A logical link.
    Link,
    /// A user (UNI) port.
    UserPort,
    Queue,
    Other(u16),
}

impl ObjectKind {
    pub const fn from_leaf(leaf: u16) -> Self {
        match leaf {
            0x0000 => Self::Onu,
            0x0001 => Self::NetworkPort,
            0x0002 => Self::Link,
            0x0003 => Self::UserPort,
            0x0004 => Self::Queue,
            l => Self::Other(l),
        }
    }

    pub const fn leaf(self) -> u16 {
        match self {
            Self::Onu => 0x0000,
            Self::NetworkPort => 0x0001,
            Self::Link => 0x0002,
            Self::UserPort => 0x0003,
            Self::Queue => 0x0004,
            Self::Other(l) => l,
        }
    }
}

/// An object and its instance.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Object {
    pub kind: ObjectKind,
    /// The last value byte of the `D6` container (0 when it has none): the
    /// index of a port or a link, the number of a queue.
    pub instance: u8,
}

impl Object {
    /// The context before any `D6`: the ONU itself.
    pub const ONU: Self = Self { kind: ObjectKind::Onu, instance: 0 };

    pub const fn new(kind: ObjectKind, instance: u8) -> Self {
        Self { kind, instance }
    }

    pub const fn network_port(instance: u8) -> Self {
        Self::new(ObjectKind::NetworkPort, instance)
    }

    pub const fn link(instance: u8) -> Self {
        Self::new(ObjectKind::Link, instance)
    }

    pub const fn user_port(instance: u8) -> Self {
        Self::new(ObjectKind::UserPort, instance)
    }

    /// The object a `D6` container names.
    pub fn from_tlv(t: &Tlv<'_>) -> Self {
        let instance = match t.payload {
            Payload::Value(v) => v.last().copied().unwrap_or(0),
            Payload::Code(_) => 0,
        };
        Self { kind: ObjectKind::from_leaf(t.variable.leaf), instance }
    }

    /// Append the `D6` container of this object, with a one-byte instance.
    pub fn write(&self, w: &mut ListWriter) -> Result<(), Full> {
        w.value(Variable::new(branch::OBJECT, self.kind.leaf()), &[self.instance])
    }
}

impl fmt::Display for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ObjectKind::Onu => write!(f, "onu"),
            ObjectKind::NetworkPort => write!(f, "pon-port {}", self.instance),
            ObjectKind::Link => write!(f, "link {}", self.instance),
            ObjectKind::UserPort => write!(f, "user-port {}", self.instance),
            ObjectKind::Queue => write!(f, "queue {}", self.instance),
            ObjectKind::Other(l) => write!(f, "object {l:04X} {}", self.instance),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::hex;
    use super::super::{Dialect, Tlvs};
    use super::*;
    use std::string::ToString;

    #[test]
    fn objects_round_trip() {
        for (object, bytes) in [
            (Object::ONU, "D6 0000 01 00"),
            (Object::network_port(0), "D6 0001 01 00"),
            (Object::link(1), "D6 0002 01 01"),
            (Object::user_port(0), "D6 0003 01 00"),
        ] {
            let mut w = ListWriter::for_frame(Dialect::default());
            object.write(&mut w).unwrap();
            let list = w.finish();
            assert_eq!(&list[..5], &hex(bytes)[..]);
            let tlv = Tlvs::new(&list, Dialect::default()).next().unwrap().unwrap();
            assert_eq!(Object::from_tlv(&tlv), object);
        }
    }

    #[test]
    fn queue_and_unknown_objects() {
        // Queue 1 of link 0.
        let list = hex("D6 0004 04 0002 00 01 00");
        let tlv = Tlvs::new(&list, Dialect::default()).next().unwrap().unwrap();
        assert_eq!(Object::from_tlv(&tlv), Object::new(ObjectKind::Queue, 1));
        let list = hex("D6 0099 80 00");
        let tlv = Tlvs::new(&list, Dialect::default()).next().unwrap().unwrap();
        assert_eq!(Object::from_tlv(&tlv), Object::new(ObjectKind::Other(0x99), 0));
        assert_eq!(Object::link(3).to_string(), "link 3");
        for leaf in [0u16, 1, 2, 3, 4, 5, 0xFFFF] {
            assert_eq!(ObjectKind::from_leaf(leaf).leaf(), leaf);
        }
    }
}
