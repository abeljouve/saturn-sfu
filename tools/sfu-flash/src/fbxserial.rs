//! Unit serial data stored in the `fbxserial` partition.
//!
//! All integers are big-endian and the structure is packed.
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0x00 | 4 | CRC-32 (zero preset, no final inversion) of bytes 4 to `len` |
//! | 0x04 | 4 | magic, 0x2d9521ab |
//! | 0x08 | 4 | structure version |
//! | 0x0c | 4 | `len`, length of the structure |
//! | 0x10 | 2 | board type |
//! | 0x12 | 1 | board version |
//! | 0x13 | 1 | manufacturer, an ASCII letter |
//! | 0x14 | 2 | manufacturing year |
//! | 0x16 | 1 | manufacturing week |
//! | 0x17 | 4 | serial number |
//! | 0x1b | 4 | flags |
//! | 0x1f | 6 | first MAC address |
//! | 0x25 | 1 | number of MAC addresses |
//! | 0x26 | 32 | random data |
//!
//! The rest of the structure is not decoded.

use crate::bail;
use crate::bytes::{be16, be32, slice};
use crate::crc32;
use crate::error::Result;

pub const MAGIC: u32 = 0x2d95_21ab;
const FIXED_LEN: usize = 0x46;
const MAX_LEN: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FbxSerial {
    pub crc32: u32,
    pub computed_crc32: u32,
    pub struct_version: u32,
    pub len: usize,
    pub board_type: u16,
    pub board_version: u8,
    pub manufacturer: char,
    pub year: u16,
    pub week: u8,
    pub number: u32,
    pub flags: u32,
    pub mac_base: [u8; 6],
    pub mac_count: u8,
}

impl FbxSerial {
    pub fn parse(buf: &[u8]) -> Result<FbxSerial> {
        let fixed = slice(buf, 0, FIXED_LEN)?;
        let magic = be32(fixed, 4)?;
        if magic != MAGIC {
            bail!("invalid serial data magic 0x{magic:08x}");
        }
        let len = be32(fixed, 12)? as usize;
        if !(FIXED_LEN..=MAX_LEN).contains(&len) {
            bail!("serial data length {len} is out of range");
        }
        let covered = slice(buf, 4, len - 4)?;
        let mut mac_base = [0u8; 6];
        mac_base.copy_from_slice(&fixed[0x1f..0x25]);

        Ok(FbxSerial {
            crc32: be32(fixed, 0)?,
            computed_crc32: crc32::raw(covered),
            struct_version: be32(fixed, 8)?,
            len,
            board_type: be16(fixed, 0x10)?,
            board_version: fixed[0x12],
            manufacturer: char::from(fixed[0x13]),
            year: be16(fixed, 0x14)?,
            week: fixed[0x16],
            number: be32(fixed, 0x17)?,
            flags: be32(fixed, 0x1b)?,
            mac_base,
            mac_count: fixed[0x25],
        })
    }

    pub fn crc_ok(&self) -> bool {
        self.crc32 == self.computed_crc32
    }

    pub fn mac_text(&self) -> String {
        let octets: Vec<String> = self.mac_base.iter().map(|b| format!("{b:02x}")).collect();
        octets.join(":")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn build() -> Vec<u8> {
        let len = 0x80usize;
        let mut s = vec![0u8; len];
        s[4..8].copy_from_slice(&MAGIC.to_be_bytes());
        s[8..12].copy_from_slice(&1u32.to_be_bytes());
        s[12..16].copy_from_slice(&(len as u32).to_be_bytes());
        s[0x10..0x12].copy_from_slice(&1234u16.to_be_bytes());
        s[0x12] = 2;
        s[0x13] = b'Z';
        s[0x14..0x16].copy_from_slice(&2000u16.to_be_bytes());
        s[0x16] = 7;
        s[0x17..0x1b].copy_from_slice(&42u32.to_be_bytes());
        s[0x1f..0x25].copy_from_slice(&[0x00, 0x00, 0x5e, 0x00, 0x53, 0x10]);
        s[0x25] = 4;
        let crc = crc32::raw(&s[4..len]);
        s[..4].copy_from_slice(&crc.to_be_bytes());
        s.resize(0x200, 0xff);
        s
    }

    #[test]
    fn round_trip() {
        let serial = FbxSerial::parse(&build()).unwrap();
        assert!(serial.crc_ok());
        assert_eq!(serial.board_type, 1234);
        assert_eq!(serial.board_version, 2);
        assert_eq!(serial.manufacturer, 'Z');
        assert_eq!((serial.year, serial.week, serial.number), (2000, 7, 42));
        assert_eq!(serial.mac_text(), "00:00:5e:00:53:10");
        assert_eq!(serial.mac_count, 4);
    }

    #[test]
    fn rejects_bad_input() {
        let mut data = build();
        data[0x30] ^= 1;
        assert!(!FbxSerial::parse(&data).unwrap().crc_ok());
        data[5] ^= 1;
        assert!(FbxSerial::parse(&data).is_err());
        assert!(FbxSerial::parse(&[0xffu8; 0x200]).is_err());
    }
}
