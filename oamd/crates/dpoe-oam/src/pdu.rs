//! The OAMPDU header (IEEE 802.3 clause 57).
//!
//! ```text
//!   0..6   destination, the slow-protocols multicast address
//!   6..12  source
//!  12..14  EtherType 88 09
//!  14      subtype 03
//!  15..17  flags
//!  17      code
//!  18..    data; for code FE: OUI (3 bytes), then the organization's own
//! ```
//!
//! Frames are handled without their FCS.

use crate::types::{MacAddr, Oui};
use alloc::vec::Vec;

/// EtherType of the slow protocols.
pub const ETHERTYPE: u16 = 0x8809;
/// Slow-protocol subtype of OAM.
pub const SUBTYPE: u8 = 0x03;
/// Length of the header, up to and including the code.
pub const HEADER_LEN: usize = 18;
/// Offset of the organization's data in an organization-specific OAMPDU.
pub const ORG_DATA: usize = HEADER_LEN + 3;
/// Shortest frame on the wire, without its FCS.
pub const MIN_FRAME: usize = 60;
/// Longest OAMPDU, without its FCS.
pub const MAX_FRAME: usize = 1514;

/// The flags field.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Flags(pub u16);

impl Flags {
    pub const LINK_FAULT: u16 = 0x0001;
    pub const DYING_GASP: u16 = 0x0002;
    pub const CRITICAL_EVENT: u16 = 0x0004;
    pub const LOCAL_EVALUATING: u16 = 0x0008;
    pub const LOCAL_STABLE: u16 = 0x0010;
    pub const REMOTE_EVALUATING: u16 = 0x0020;
    pub const REMOTE_STABLE: u16 = 0x0040;

    /// No flag: what broadcast messages of an OLT carry.
    pub const NONE: Self = Self(0);
    /// Local and remote discovery both complete: a link in service.
    pub const STABLE: Self = Self(Self::LOCAL_STABLE | Self::REMOTE_STABLE);

    /// The two bits that describe the sender's own discovery state.
    pub const fn local_bits(self) -> u16 {
        self.0 & (Self::LOCAL_EVALUATING | Self::LOCAL_STABLE)
    }

    /// True when the sender reports its own discovery as complete.
    pub const fn local_stable(self) -> bool {
        self.local_bits() == Self::LOCAL_STABLE
    }

    /// True when the sender reports the discovery of its peer as complete.
    pub const fn remote_stable(self) -> bool {
        self.0 & (Self::REMOTE_EVALUATING | Self::REMOTE_STABLE) == Self::REMOTE_STABLE
    }

    /// The sender's local bits moved to the remote position: what the
    /// receiver sends back as its view of the sender.
    pub const fn as_remote_bits(self) -> u16 {
        self.local_bits() << 2
    }
}

/// The code field.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Code {
    Information,
    EventNotification,
    VariableRequest,
    VariableResponse,
    LoopbackControl,
    OrganizationSpecific,
    Other(u8),
}

impl Code {
    pub const fn from_byte(b: u8) -> Self {
        match b {
            0x00 => Self::Information,
            0x01 => Self::EventNotification,
            0x02 => Self::VariableRequest,
            0x03 => Self::VariableResponse,
            0x04 => Self::LoopbackControl,
            0xFE => Self::OrganizationSpecific,
            b => Self::Other(b),
        }
    }

    pub const fn byte(self) -> u8 {
        match self {
            Self::Information => 0x00,
            Self::EventNotification => 0x01,
            Self::VariableRequest => 0x02,
            Self::VariableResponse => 0x03,
            Self::LoopbackControl => 0x04,
            Self::OrganizationSpecific => 0xFE,
            Self::Other(b) => b,
        }
    }
}

/// Why a frame is not an OAMPDU.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotOam {
    /// Shorter than the OAMPDU header.
    TooShort,
    /// Another EtherType.
    EtherType,
    /// A slow protocol other than OAM.
    Subtype,
}

/// A parsed OAMPDU header.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    pub destination: MacAddr,
    pub source: MacAddr,
    pub flags: Flags,
    pub code: Code,
}

impl Header {
    /// A header addressed to the slow-protocols group.
    pub const fn new(source: MacAddr, flags: Flags, code: Code) -> Self {
        Self { destination: MacAddr::SLOW_PROTOCOLS, source, flags, code }
    }

    /// The header of `frame` (from its destination address).
    pub fn parse(frame: &[u8]) -> Result<Self, NotOam> {
        if frame.len() < HEADER_LEN {
            return Err(NotOam::TooShort);
        }
        if u16::from_be_bytes([frame[12], frame[13]]) != ETHERTYPE {
            return Err(NotOam::EtherType);
        }
        if frame[14] != SUBTYPE {
            return Err(NotOam::Subtype);
        }
        Ok(Self {
            destination: MacAddr([frame[0], frame[1], frame[2], frame[3], frame[4], frame[5]]),
            source: MacAddr([frame[6], frame[7], frame[8], frame[9], frame[10], frame[11]]),
            flags: Flags(u16::from_be_bytes([frame[15], frame[16]])),
            code: Code::from_byte(frame[17]),
        })
    }

    /// Append the header to `out`.
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.destination.octets());
        out.extend_from_slice(self.source.octets());
        out.extend_from_slice(&ETHERTYPE.to_be_bytes());
        out.push(SUBTYPE);
        out.extend_from_slice(&self.flags.0.to_be_bytes());
        out.push(self.code.byte());
    }
}

/// A parsed OAMPDU: its header and the bytes after the code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pdu<'a> {
    pub header: Header,
    pub data: &'a [u8],
}

impl<'a> Pdu<'a> {
    pub fn parse(frame: &'a [u8]) -> Result<Self, NotOam> {
        Ok(Self { header: Header::parse(frame)?, data: &frame[HEADER_LEN..] })
    }

    /// The OUI and the organization's data of an organization-specific
    /// OAMPDU; `None` for another code or a frame cut inside the OUI.
    pub fn organization(&self) -> Option<(Oui, &'a [u8])> {
        if self.header.code != Code::OrganizationSpecific {
            return None;
        }
        Some((Oui::read(self.data, 0)?, &self.data[3..]))
    }
}

/// The frame did not fit an OAMPDU.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TooLong;

/// Build a whole frame: header, `data`, zero padding up to the minimum frame.
pub fn build(header: &Header, data: &[u8]) -> Result<Vec<u8>, TooLong> {
    if HEADER_LEN + data.len() > MAX_FRAME {
        return Err(TooLong);
    }
    let mut out = Vec::with_capacity((HEADER_LEN + data.len()).max(MIN_FRAME));
    header.write(&mut out);
    out.extend_from_slice(data);
    if out.len() < MIN_FRAME {
        out.resize(MIN_FRAME, 0);
    }
    Ok(out)
}

/// Build an organization-specific frame: header, `oui`, `data`, padding.
pub fn build_organization(source: MacAddr, flags: Flags, oui: Oui, data: &[u8]) -> Result<Vec<u8>, TooLong> {
    let mut body = Vec::with_capacity(3 + data.len());
    body.extend_from_slice(&oui.0);
    body.extend_from_slice(data);
    build(&Header::new(source, flags, Code::OrganizationSpecific), &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    const ONU: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);

    #[test]
    fn header_round_trip() {
        let h = Header::new(ONU, Flags::STABLE, Code::OrganizationSpecific);
        let f = build(&h, &[]).unwrap();
        assert_eq!(f.len(), MIN_FRAME);
        assert_eq!(&f[..18], &[1, 0x80, 0xC2, 0, 0, 2, 0, 0, 0x5E, 0, 0x53, 1, 0x88, 0x09, 3, 0, 0x50, 0xFE]);
        assert_eq!(Header::parse(&f), Ok(h));
        assert!(f[18..].iter().all(|&b| b == 0));
    }

    #[test]
    fn not_an_oampdu() {
        let mut f = build(&Header::new(ONU, Flags::NONE, Code::Information), &[]).unwrap();
        assert_eq!(Header::parse(&f[..17]), Err(NotOam::TooShort));
        f[13] = 0x08;
        assert_eq!(Header::parse(&f), Err(NotOam::EtherType));
        f[13] = 0x09;
        f[14] = 0x01;
        assert_eq!(Header::parse(&f), Err(NotOam::Subtype));
        assert_eq!(Pdu::parse(&[]), Err(NotOam::TooShort));
    }

    #[test]
    fn organization_data() {
        let f = build_organization(ONU, Flags::STABLE, Oui([0x00, 0x10, 0x00]), &[0x01, 0xD7]).unwrap();
        let p = Pdu::parse(&f).unwrap();
        let (oui, data) = p.organization().unwrap();
        assert_eq!(oui, Oui([0x00, 0x10, 0x00]));
        assert_eq!(&data[..2], &[0x01, 0xD7]);
        // Another code has no organization.
        let f = build(&Header::new(ONU, Flags::NONE, Code::Information), &[0, 0x10, 0]).unwrap();
        assert_eq!(Pdu::parse(&f).unwrap().organization(), None);
        // A frame cut inside the OUI has none either.
        let mut cut = vec![0u8; 20];
        cut[..18].copy_from_slice(&f[..18]);
        cut[17] = 0xFE;
        assert_eq!(Pdu::parse(&cut).unwrap().organization(), None);
    }

    #[test]
    fn frames_are_bounded() {
        let h = Header::new(ONU, Flags::NONE, Code::Information);
        assert_eq!(build(&h, &vec![0; MAX_FRAME - HEADER_LEN]).unwrap().len(), MAX_FRAME);
        assert_eq!(build(&h, &vec![0; MAX_FRAME - HEADER_LEN + 1]), Err(TooLong));
    }

    #[test]
    fn flag_helpers() {
        assert!(Flags(0x0050).local_stable());
        assert!(Flags(0x0050).remote_stable());
        assert!(!Flags(0x0008).local_stable());
        assert!(!Flags(0x0018).local_stable());
        assert!(!Flags(0x0060).remote_stable());
        assert_eq!(Flags(0x0008).as_remote_bits(), 0x0020);
        assert_eq!(Flags(0x0010).as_remote_bits(), 0x0040);
        for b in 0..=255u8 {
            assert_eq!(Code::from_byte(b).byte(), b);
        }
    }
}
