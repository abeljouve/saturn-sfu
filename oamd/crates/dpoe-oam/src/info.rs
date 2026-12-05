//! The TLVs of the Information OAMPDU (IEEE 802.3 clause 57.5.2).
//!
//! ```text
//!  Local / Remote Information TLV, 16 bytes:
//!    type (01 local, 02 remote) | length 10 | OAM version | revision (2)
//!    | state | OAM configuration | OAMPDU configuration (2) | OUI (3)
//!    | vendor specific information (4)
//!  Organization specific TLV:
//!    type FE | length | OUI (3) | value
//!  End: type 00
//! ```
//!
//! The length of a TLV counts its type and length bytes.

use crate::types::Oui;
use alloc::vec::Vec;

pub const TYPE_END: u8 = 0x00;
pub const TYPE_LOCAL: u8 = 0x01;
pub const TYPE_REMOTE: u8 = 0x02;
pub const TYPE_ORGANIZATION: u8 = 0xFE;

/// Length of a Local or Remote Information TLV.
pub const INFO_LEN: usize = 16;
/// The OAM version of IEEE 802.3 clause 57.
pub const OAM_VERSION: u8 = 0x01;

/// Bits of the OAM configuration field.
pub mod oam_config {
    /// The sender is in active mode.
    pub const ACTIVE: u8 = 0x01;
    pub const UNIDIRECTIONAL: u8 = 0x02;
    pub const LOOPBACK: u8 = 0x04;
    pub const LINK_EVENTS: u8 = 0x08;
    pub const VARIABLE_RETRIEVAL: u8 = 0x10;
}

/// The body of a Local or Remote Information TLV.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Info {
    pub version: u8,
    /// Incremented by the sender each time its TLV changes.
    pub revision: u16,
    /// Parser action (bits 1:0) and multiplexer action (bit 2).
    pub state: u8,
    pub oam_config: u8,
    /// Largest OAMPDU the sender accepts, in bytes (11 bits).
    pub pdu_config: u16,
    pub oui: Oui,
    pub vendor_info: [u8; 4],
}

impl Info {
    fn parse(body: &[u8]) -> Option<Self> {
        let b = body.get(..INFO_LEN - 2)?;
        Some(Self {
            version: b[0],
            revision: u16::from_be_bytes([b[1], b[2]]),
            state: b[3],
            oam_config: b[4],
            pdu_config: u16::from_be_bytes([b[5], b[6]]),
            oui: Oui([b[7], b[8], b[9]]),
            vendor_info: [b[10], b[11], b[12], b[13]],
        })
    }

    /// Append the TLV to `out` as a local (`TYPE_LOCAL`) or remote
    /// (`TYPE_REMOTE`) one.
    pub fn write(&self, kind: u8, out: &mut Vec<u8>) {
        out.push(kind);
        out.push(INFO_LEN as u8);
        out.push(self.version);
        out.extend_from_slice(&self.revision.to_be_bytes());
        out.push(self.state);
        out.push(self.oam_config);
        out.extend_from_slice(&self.pdu_config.to_be_bytes());
        out.extend_from_slice(&self.oui.0);
        out.extend_from_slice(&self.vendor_info);
    }

    /// True when the sender is in active mode.
    pub const fn is_active(&self) -> bool {
        self.oam_config & oam_config::ACTIVE != 0
    }
}

/// One TLV of an Information OAMPDU.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item<'a> {
    Local(Info),
    Remote(Info),
    Organization { oui: Oui, value: &'a [u8] },
    Other { kind: u8, value: &'a [u8] },
}

/// Why the TLV list of an Information OAMPDU stopped early.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Malformed {
    /// A TLV runs past the end of the frame.
    Truncated,
    /// A length below 2, or one that does not fit the TLV's type.
    BadLength,
}

/// The TLVs of an Information OAMPDU, from the bytes after the code.
#[derive(Clone, Debug)]
pub struct Items<'a> {
    rest: &'a [u8],
}

impl<'a> Items<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { rest: data }
    }
}

impl<'a> Iterator for Items<'a> {
    type Item = Result<Item<'a>, Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        let kind = *self.rest.first()?;
        if kind == TYPE_END {
            return None;
        }
        let fail = |this: &mut Self, e| {
            this.rest = &[];
            Some(Err(e))
        };
        let Some(&len) = self.rest.get(1) else {
            return fail(self, Malformed::Truncated);
        };
        let len = usize::from(len);
        if len < 2 {
            return fail(self, Malformed::BadLength);
        }
        let Some(tlv) = self.rest.get(..len) else {
            return fail(self, Malformed::Truncated);
        };
        let value = &tlv[2..];
        let item = match kind {
            TYPE_LOCAL | TYPE_REMOTE => {
                if len != INFO_LEN {
                    return fail(self, Malformed::BadLength);
                }
                match Info::parse(value) {
                    Some(i) if kind == TYPE_LOCAL => Item::Local(i),
                    Some(i) => Item::Remote(i),
                    None => return fail(self, Malformed::BadLength),
                }
            }
            TYPE_ORGANIZATION => match Oui::read(value, 0) {
                Some(oui) => Item::Organization { oui, value: &value[3..] },
                None => return fail(self, Malformed::BadLength),
            },
            kind => Item::Other { kind, value },
        };
        self.rest = &self.rest[len..];
        Some(Ok(item))
    }
}

/// The Local Information TLV of an Information OAMPDU's data, when it holds
/// one before any malformed TLV.
pub fn local_info(data: &[u8]) -> Option<Info> {
    Items::new(data).map_while(Result::ok).find_map(|i| match i {
        Item::Local(info) => Some(info),
        _ => None,
    })
}

/// Append an organization specific TLV to `out`. Returns `false`, writing
/// nothing, when the value is too long for a TLV.
pub fn write_organization(oui: Oui, value: &[u8], out: &mut Vec<u8>) -> bool {
    let Ok(len) = u8::try_from(5 + value.len()) else {
        return false;
    };
    out.push(TYPE_ORGANIZATION);
    out.push(len);
    out.extend_from_slice(&oui.0);
    out.extend_from_slice(value);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn sample() -> Info {
        Info {
            version: OAM_VERSION,
            revision: 3,
            state: 0,
            oam_config: oam_config::ACTIVE | oam_config::VARIABLE_RETRIEVAL,
            pdu_config: 1518,
            oui: Oui([0x00, 0x00, 0x5E]),
            vendor_info: [1, 2, 3, 4],
        }
    }

    #[test]
    fn info_round_trip() {
        let mut data = Vec::new();
        sample().write(TYPE_LOCAL, &mut data);
        sample().write(TYPE_REMOTE, &mut data);
        assert!(write_organization(Oui([0x00, 0x10, 0x00]), &[0x00, 0x20], &mut data));
        data.extend_from_slice(&[0x77, 0x03, 0xAA]);
        data.push(TYPE_END);
        data.extend_from_slice(&[0xFF; 4]);
        let items: Vec<_> = Items::new(&data).collect();
        assert_eq!(
            items,
            vec![
                Ok(Item::Local(sample())),
                Ok(Item::Remote(sample())),
                Ok(Item::Organization { oui: Oui([0x00, 0x10, 0x00]), value: &[0x00, 0x20] }),
                Ok(Item::Other { kind: 0x77, value: &[0xAA] }),
            ]
        );
        assert_eq!(local_info(&data), Some(sample()));
        assert!(sample().is_active());
    }

    #[test]
    fn wire_layout_of_the_local_tlv() {
        let mut data = Vec::new();
        sample().write(TYPE_LOCAL, &mut data);
        assert_eq!(data, [0x01, 0x10, 0x01, 0x00, 0x03, 0x00, 0x11, 0x05, 0xEE, 0x00, 0x00, 0x5E, 1, 2, 3, 4]);
    }

    #[test]
    fn malformed_lists_stop_with_an_error() {
        // Length below 2 would never advance.
        assert_eq!(Items::new(&[0x01, 0x00, 0x00]).collect::<Vec<_>>(), vec![Err(Malformed::BadLength)]);
        assert_eq!(Items::new(&[0x55, 0x01]).collect::<Vec<_>>(), vec![Err(Malformed::BadLength)]);
        // A local TLV of the wrong length.
        assert_eq!(Items::new(&[0x01, 0x04, 0x00, 0x00]).collect::<Vec<_>>(), vec![Err(Malformed::BadLength)]);
        // A TLV longer than what is left.
        assert_eq!(Items::new(&[0x01, 0x10, 0x01]).collect::<Vec<_>>(), vec![Err(Malformed::Truncated)]);
        assert_eq!(Items::new(&[0x01]).collect::<Vec<_>>(), vec![Err(Malformed::Truncated)]);
        // An organization TLV too short for its OUI.
        assert_eq!(Items::new(&[0xFE, 0x04, 0x00, 0x10]).collect::<Vec<_>>(), vec![Err(Malformed::BadLength)]);
        assert_eq!(Items::new(&[]).count(), 0);
        assert_eq!(local_info(&[0x01, 0x10, 0x01]), None);
    }

    #[test]
    fn organization_tlv_is_bounded() {
        let mut out = Vec::new();
        assert!(!write_organization(Oui([0, 0, 0]), &[0; 251], &mut out));
        assert!(out.is_empty());
        assert!(write_organization(Oui([0, 0, 0]), &[0; 250], &mut out));
        assert_eq!(out.len(), 255);
    }
}
