//! The read of the optical module's memory, in the extended OAM of the EPON
//! chip vendor (OUI `00-0D-B6`).
//!
//! After the OUI:
//!
//! ```text
//!   request  : 13 | selector | address (4) | length (4)
//!   response : 14 | status | selector | address (4) | length (4) | data
//! ```
//!
//! Status 0 carries the bytes read. Status 1 answers a read that failed or
//! was refused, and stops after the address. Selector 6 names the first page
//! (`A0h`) of the module's memory.
//!
//! An OLT reads the module this way, 16 bytes at a time, from an ONU that
//! presents the identity of an ONU module rather than that of a residential
//! gateway.

use crate::pdu::{self, Flags, TooLong};
use crate::types::{MacAddr, Oui};
use alloc::vec::Vec;

/// The OUI of the chip vendor's extended OAM.
pub const OUI: Oui = Oui([0x00, 0x0D, 0xB6]);
/// The opcode of a read request.
pub const READ: u8 = 0x13;
/// The opcode of its response.
pub const READ_RESPONSE: u8 = 0x14;
/// The selector of the module's first page (`A0h`).
pub const SELECTOR_FIRST_PAGE: u8 = 6;
/// Size of a page of the module's memory.
pub const PAGE_LEN: u32 = 256;

/// The status byte of a response.
pub mod status {
    pub const OK: u8 = 0;
    pub const FAILED: u8 = 1;
}

/// A read request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReadRequest {
    pub selector: u8,
    pub address: u32,
    pub length: u32,
}

impl ReadRequest {
    /// Parse the bytes after the OUI. `None` for another opcode or a request
    /// cut short; padding after the request is ignored.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let b = data.get(..10)?;
        if b[0] != READ {
            return None;
        }
        Some(Self {
            selector: b[1],
            address: u32::from_be_bytes([b[2], b[3], b[4], b[5]]),
            length: u32::from_be_bytes([b[6], b[7], b[8], b[9]]),
        })
    }

    /// The bytes after the OUI.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(10);
        out.push(READ);
        out.push(self.selector);
        out.extend_from_slice(&self.address.to_be_bytes());
        out.extend_from_slice(&self.length.to_be_bytes());
        out
    }

    /// The offset and length of the bytes asked for in the first page, when
    /// the request names a non-empty range of it.
    pub fn first_page_range(&self) -> Option<(u8, usize)> {
        let end = self.address.checked_add(self.length)?;
        if self.selector != SELECTOR_FIRST_PAGE || self.length == 0 || end > PAGE_LEN {
            return None;
        }
        Some((u8::try_from(self.address).ok()?, self.length as usize))
    }

    /// The bytes after the OUI of the response: `data` holds the bytes read,
    /// or is `None` when the read failed or was refused. Data of another
    /// length than the one asked for is a failed read.
    pub fn response(&self, data: Option<&[u8]>) -> Vec<u8> {
        let data = data.filter(|d| d.len() as u64 == u64::from(self.length));
        let mut out = Vec::with_capacity(11 + data.map_or(0, <[u8]>::len));
        out.push(READ_RESPONSE);
        out.push(if data.is_some() { status::OK } else { status::FAILED });
        out.push(self.selector);
        out.extend_from_slice(&self.address.to_be_bytes());
        if let Some(d) = data {
            out.extend_from_slice(&self.length.to_be_bytes());
            out.extend_from_slice(d);
        }
        out
    }

    /// The whole frame of the response.
    pub fn response_frame(&self, source: MacAddr, flags: Flags, data: Option<&[u8]>) -> Result<Vec<u8>, TooLong> {
        pdu::build_organization(source, flags, OUI, &self.response(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dpoe::testutil::hex;

    const ONU: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);

    #[test]
    fn a_read_of_the_first_page() {
        let r = ReadRequest::parse(&hex("13 06 00000028 00000010 0000")).unwrap();
        assert_eq!(r, ReadRequest { selector: 6, address: 0x28, length: 16 });
        assert_eq!(r.first_page_range(), Some((0x28, 16)));
        assert_eq!(ReadRequest::parse(&r.encode()), Some(r));
    }

    #[test]
    fn the_answer_to_a_read_carries_the_bytes() {
        let r = ReadRequest { selector: 6, address: 0x14, length: 4 };
        let f = r.response_frame(ONU, Flags::STABLE, Some(&[0xDE, 0xAD, 0xBE, 0xEF])).unwrap();
        let mut want = hex("0180C2000002 00005E005301 8809 03 0050 FE 000DB6 14 00 06 00000014 00000004 DEADBEEF");
        want.resize(60, 0);
        assert_eq!(f, want);
    }

    #[test]
    fn a_failed_read_stops_after_the_address() {
        let r = ReadRequest { selector: 5, address: 0x100, length: 4 };
        assert_eq!(r.response(None), hex("14 01 05 00000100"));
        // Fewer bytes than asked for is a failed read too.
        let r = ReadRequest { selector: 6, address: 0, length: 4 };
        assert_eq!(r.response(Some(&[1, 2])), hex("14 01 06 00000000"));
    }

    #[test]
    fn ranges_outside_the_first_page() {
        let range = |selector, address, length| ReadRequest { selector, address, length }.first_page_range();
        assert_eq!(range(6, 240, 16), Some((240, 16)));
        assert_eq!(range(6, 0, 256), Some((0, 256)));
        assert_eq!(range(6, 241, 16), None);
        assert_eq!(range(6, 0, 0), None);
        assert_eq!(range(5, 0, 4), None);
        assert_eq!(range(6, u32::MAX, 2), None);
    }

    #[test]
    fn other_messages_are_not_reads() {
        assert_eq!(ReadRequest::parse(&hex("14 06 00000028 00000010")), None);
        assert_eq!(ReadRequest::parse(&hex("13 06 00000028 000000")), None);
        assert_eq!(ReadRequest::parse(&[]), None);
    }
}
