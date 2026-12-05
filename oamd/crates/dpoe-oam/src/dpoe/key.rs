//! The Key Exchange message (opcode `08`).
//!
//! ```text
//!   key number (1) | key length (1) | key
//! ```
//!
//! With downstream-only encryption the ONU draws the key and sends it
//! upstream in this message; the OLT does not acknowledge it. The key number
//! names the slot the key goes into: the preamble of each encrypted frame
//! says which slot it was encrypted with, so the two slots overlap while the
//! OLT changes over.

use super::Opcode;
use crate::pdu::{Flags, TooLong};
use crate::types::MacAddr;
use alloc::vec::Vec;
use core::fmt;

/// Length of an AES-128 key.
pub const KEY_LEN: usize = 16;

/// A Key Exchange message.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyExchange {
    /// The slot: 0 or 1.
    pub key_number: u8,
    pub key: Vec<u8>,
}

/// Key material never reaches a log through `Debug`.
impl fmt::Debug for KeyExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyExchange {{ key_number: {}, key: <{} bytes> }}", self.key_number, self.key.len())
    }
}

/// The message is cut short.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Truncated;

impl KeyExchange {
    /// Parse the bytes after the opcode.
    pub fn parse(body: &[u8]) -> Result<Self, Truncated> {
        let (&key_number, rest) = body.split_first().ok_or(Truncated)?;
        let (&len, rest) = rest.split_first().ok_or(Truncated)?;
        let key = rest.get(..usize::from(len)).ok_or(Truncated)?.to_vec();
        Ok(Self { key_number, key })
    }

    /// The bytes after the opcode, or `None` for a key longer than 255 bytes.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut body = Vec::with_capacity(2 + self.key.len());
        body.push(self.key_number);
        body.push(u8::try_from(self.key.len()).ok()?);
        body.extend_from_slice(&self.key);
        Some(body)
    }

    /// The whole frame.
    pub fn frame(&self, source: MacAddr, flags: Flags) -> Result<Vec<u8>, TooLong> {
        super::frame(source, flags, Opcode::KeyExchange, &self.encode().ok_or(TooLong)?)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::hex;
    use super::*;
    use std::format;

    const ONU: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);

    #[test]
    fn frame_layout() {
        let key: Vec<u8> = (0xA0..0xB0).collect();
        let m = KeyExchange { key_number: 1, key: key.clone() };
        let f = m.frame(ONU, Flags::STABLE).unwrap();
        let mut want = hex("0180C2000002 00005E005301 8809 03 0050 FE 001000 08 01 10");
        want.extend(&key);
        want.resize(60, 0);
        assert_eq!(f, want);
        assert_eq!(KeyExchange::parse(&f[22..]), Ok(m));
    }

    #[test]
    fn truncated_messages() {
        assert_eq!(KeyExchange::parse(&[]), Err(Truncated));
        assert_eq!(KeyExchange::parse(&[0]), Err(Truncated));
        assert_eq!(KeyExchange::parse(&[0, 16, 1, 2, 3]), Err(Truncated));
        assert_eq!(KeyExchange::parse(&[1, 0]), Ok(KeyExchange { key_number: 1, key: Vec::new() }));
    }

    #[test]
    fn debug_hides_the_key() {
        let m = KeyExchange { key_number: 0, key: [0xAB; 16].to_vec() };
        let text = format!("{m:?}");
        assert!(text.contains("16 bytes"));
        assert!(!text.to_lowercase().contains("ab"), "{text}");
        assert_eq!(KeyExchange { key_number: 0, key: [0; 256].to_vec() }.encode(), None);
    }
}
