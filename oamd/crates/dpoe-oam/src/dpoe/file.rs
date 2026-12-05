//! The File Transfer messages (opcode `09`): how an OLT pushes a firmware
//! image to an ONU.
//!
//! ```text
//!   01 write request : file name, NUL terminated
//!   02 data          : block number (2) | data length (2) | data
//!   03 acknowledgment: block number (2) | response code
//! ```
//!
//! The OLT opens the transfer with a write request, the ONU acknowledges
//! block 0, the OLT sends numbered data blocks, each acknowledged. Any
//! acknowledgment with a response code other than [`response::OK`] ends the
//! transfer.

use super::Opcode;
use crate::pdu::{Flags, TooLong};
use crate::types::MacAddr;
use alloc::vec::Vec;

mod kind {
    pub const WRITE_REQUEST: u8 = 0x01;
    pub const DATA: u8 = 0x02;
    pub const ACK: u8 = 0x03;
}

/// Response codes of an acknowledgment.
pub mod response {
    pub const OK: u8 = 0x00;
    pub const UNDEFINED: u8 = 0x01;
    pub const NOT_FOUND: u8 = 0x02;
    pub const NO_ACCESS: u8 = 0x03;
    pub const FULL: u8 = 0x04;
    pub const ILLEGAL_OPERATION: u8 = 0x05;
    pub const UNKNOWN_ID: u8 = 0x06;
    pub const BAD_BLOCK: u8 = 0x07;
    pub const TIMEOUT: u8 = 0x08;
    pub const BUSY: u8 = 0x09;
    pub const INCOMPATIBLE_FILE: u8 = 0x0A;
    pub const CORRUPTED_FILE: u8 = 0x0B;
}

/// A File Transfer message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileTransfer<'a> {
    /// The OLT asks to write a file; the name stops before its NUL.
    WriteRequest {
        name: &'a [u8],
    },
    Data {
        block: u16,
        data: &'a [u8],
    },
    Ack {
        block: u16,
        code: u8,
    },
    Other {
        kind: u8,
        body: &'a [u8],
    },
}

/// The message is cut short.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Truncated;

impl<'a> FileTransfer<'a> {
    /// Parse the bytes after the opcode.
    pub fn parse(body: &'a [u8]) -> Result<Self, Truncated> {
        let (&k, rest) = body.split_first().ok_or(Truncated)?;
        Ok(match k {
            kind::WRITE_REQUEST => {
                let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                Self::WriteRequest { name: &rest[..end] }
            }
            kind::DATA => {
                let head = rest.get(..4).ok_or(Truncated)?;
                let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
                Self::Data {
                    block: u16::from_be_bytes([head[0], head[1]]),
                    data: rest.get(4..4 + len).ok_or(Truncated)?,
                }
            }
            kind::ACK => {
                let b = rest.get(..3).ok_or(Truncated)?;
                Self::Ack { block: u16::from_be_bytes([b[0], b[1]]), code: b[2] }
            }
            kind => Self::Other { kind, body: rest },
        })
    }

    /// The bytes after the opcode, or `None` when a block is too long.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        match *self {
            Self::WriteRequest { name } => {
                out.push(kind::WRITE_REQUEST);
                out.extend_from_slice(name);
                out.push(0);
            }
            Self::Data { block, data } => {
                out.push(kind::DATA);
                out.extend_from_slice(&block.to_be_bytes());
                out.extend_from_slice(&u16::try_from(data.len()).ok()?.to_be_bytes());
                out.extend_from_slice(data);
            }
            Self::Ack { block, code } => {
                out.push(kind::ACK);
                out.extend_from_slice(&block.to_be_bytes());
                out.push(code);
            }
            Self::Other { kind, body } => {
                out.push(kind);
                out.extend_from_slice(body);
            }
        }
        Some(out)
    }

    /// The whole frame.
    pub fn frame(&self, source: MacAddr, flags: Flags) -> Result<Vec<u8>, TooLong> {
        super::frame(source, flags, Opcode::FileTransfer, &self.encode().ok_or(TooLong)?)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::hex;
    use super::*;

    const ONU: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]);

    #[test]
    fn messages_round_trip() {
        for m in [
            FileTransfer::WriteRequest { name: b"image.bin" },
            FileTransfer::Data { block: 7, data: &[1, 2, 3, 4, 5] },
            FileTransfer::Data { block: 0xFFFF, data: &[] },
            FileTransfer::Ack { block: 0x0102, code: response::NO_ACCESS },
        ] {
            let body = m.encode().unwrap();
            assert_eq!(FileTransfer::parse(&body), Ok(m));
        }
        let other = FileTransfer::parse(&[0x7F, 1, 2]).unwrap();
        assert_eq!(other, FileTransfer::Other { kind: 0x7F, body: &[1, 2] });
        assert_eq!(other.encode().unwrap(), [0x7F, 1, 2]);
    }

    #[test]
    fn refusal_frame_layout() {
        let nack = FileTransfer::Ack { block: 0, code: response::NO_ACCESS };
        let f = nack.frame(ONU, Flags::STABLE).unwrap();
        let mut want = hex("0180C2000002 00005E005301 8809 03 0050 FE 001000 09 03 0000 03");
        want.resize(60, 0);
        assert_eq!(f, want);
    }

    #[test]
    fn a_name_without_terminator_runs_to_the_end() {
        assert_eq!(FileTransfer::parse(&[1, b'a', b'b']), Ok(FileTransfer::WriteRequest { name: b"ab" }));
        assert_eq!(FileTransfer::parse(&[1]), Ok(FileTransfer::WriteRequest { name: b"" }));
    }

    #[test]
    fn truncated_messages() {
        assert_eq!(FileTransfer::parse(&[]), Err(Truncated));
        assert_eq!(FileTransfer::parse(&[2, 0, 1, 0]), Err(Truncated));
        assert_eq!(FileTransfer::parse(&[2, 0, 1, 0, 4, 9, 9, 9]), Err(Truncated));
        assert_eq!(FileTransfer::parse(&[3, 0, 1]), Err(Truncated));
    }
}
