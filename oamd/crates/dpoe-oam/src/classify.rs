//! What a received frame is, so that the caller can route it.

use crate::dpoe::{self, Opcode};
use crate::operator::{Malformed, Message};
use crate::pdu::{Code, Header, NotOam, Pdu};
use crate::types::Oui;

/// A received OAMPDU.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Incoming<'a> {
    /// An Information OAMPDU: `data` holds its TLVs.
    Information { header: Header, data: &'a [u8] },
    /// A DPoE message: `body` is what follows the opcode.
    Dpoe { header: Header, opcode: Opcode, body: &'a [u8] },
    /// A message under the operator's OUI.
    Operator { header: Header, message: Result<Message<'a>, Malformed> },
    /// An organization-specific OAMPDU of another organization.
    Organization { header: Header, oui: Oui, data: &'a [u8] },
    /// Any other OAMPDU.
    Other { header: Header },
}

impl Incoming<'_> {
    pub fn header(&self) -> &Header {
        match self {
            Self::Information { header, .. }
            | Self::Dpoe { header, .. }
            | Self::Operator { header, .. }
            | Self::Organization { header, .. }
            | Self::Other { header } => header,
        }
    }
}

/// Classify `frame` (from its destination address). `operator` is the OUI
/// of the operator's private OAM, when one is known. The DPoE OUI is routed
/// first: an operator OUI equal to it takes nothing from it.
pub fn classify(frame: &[u8], operator: Option<Oui>) -> Result<Incoming<'_>, NotOam> {
    let pdu = Pdu::parse(frame)?;
    let header = pdu.header;
    Ok(match header.code {
        Code::Information => Incoming::Information { header, data: pdu.data },
        Code::OrganizationSpecific => match pdu.organization() {
            Some((dpoe::OUI, data)) => match data.split_first() {
                Some((&op, body)) => Incoming::Dpoe { header, opcode: Opcode::from_byte(op), body },
                None => Incoming::Other { header },
            },
            Some((oui, data)) if Some(oui) == operator => Incoming::Operator { header, message: Message::parse(data) },
            Some((oui, data)) => Incoming::Organization { header, oui, data },
            None => Incoming::Other { header },
        },
        _ => Incoming::Other { header },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operator::kind;
    use crate::pdu::{self, Flags};
    use crate::types::MacAddr;

    const OLT: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0xFE]);
    const OPERATOR: Oui = Oui([0x00, 0x00, 0x5E]);

    fn org(oui: Oui, data: &[u8]) -> alloc::vec::Vec<u8> {
        pdu::build_organization(OLT, Flags::STABLE, oui, data).unwrap()
    }

    #[test]
    fn routes() {
        let f = org(dpoe::OUI, &[0x03, 0xD6]);
        assert!(
            matches!(classify(&f, Some(OPERATOR)), Ok(Incoming::Dpoe { opcode: Opcode::SetRequest, body, .. }) if body[0] == 0xD6)
        );
        let f = org(dpoe::OUI, &[0x09, 0x01]);
        assert!(matches!(classify(&f, None), Ok(Incoming::Dpoe { opcode: Opcode::FileTransfer, .. })));
        let probe = Message { kind: kind::PROBE, response: false, body: &[] };
        let f = probe.frame(OLT, Flags::STABLE, OPERATOR).unwrap();
        assert!(matches!(classify(&f, Some(OPERATOR)), Ok(Incoming::Operator { message: Ok(m), .. }) if m == probe));
        // Without the operator's OUI its messages are another organization's.
        assert!(matches!(classify(&f, None), Ok(Incoming::Organization { oui: OPERATOR, .. })));
        let f = org(OPERATOR, &[1, 2, 3]);
        assert!(matches!(classify(&f, Some(OPERATOR)), Ok(Incoming::Operator { message: Err(_), .. })));
        let f = pdu::build(&Header::new(OLT, Flags(0x0008), Code::Information), &[0x01, 0x10]).unwrap();
        let c = classify(&f, Some(OPERATOR)).unwrap();
        assert!(matches!(c, Incoming::Information { data, .. } if data[0] == 0x01));
        assert_eq!(c.header().source, OLT);
        let f = pdu::build(&Header::new(OLT, Flags(0), Code::LoopbackControl), &[]).unwrap();
        assert!(matches!(classify(&f, None), Ok(Incoming::Other { .. })));
        assert_eq!(classify(&[0u8; 10], None), Err(NotOam::TooShort));
    }

    #[test]
    fn an_operator_oui_equal_to_the_dpoe_one_takes_nothing_from_it() {
        let f = org(dpoe::OUI, &[0x01, 0xD7]);
        assert!(matches!(classify(&f, Some(dpoe::OUI)), Ok(Incoming::Dpoe { opcode: Opcode::GetRequest, .. })));
    }

    #[test]
    fn frames_cut_inside_the_organization_header() {
        let f = org(dpoe::OUI, &[0x01]);
        assert!(matches!(classify(&f[..20], None), Ok(Incoming::Other { .. })));
        assert!(matches!(classify(&f[..21], None), Ok(Incoming::Other { .. })));
        assert!(matches!(classify(&f[..22], None), Ok(Incoming::Dpoe { body: &[], .. })));
    }
}
