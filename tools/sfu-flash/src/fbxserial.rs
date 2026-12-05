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
//! | 0x46 | 4 | last-modified time |
//! | 0x4a | 4 | extended-info count |
//! | 0x4e | 16 x 132 | extended-info blocks |
//!
//! Each extended-info block is a 4-byte big-endian type and a 128-byte body.
//! The signature is carried by four blocks of types 2, 3, 4 and 5, whose
//! bodies, concatenated in that order, form a 512-byte RSA-4096 signature. It
//! is computed over the fixed header (0x4e bytes, with the CRC field read as
//! zero) followed by every other non-empty block, each over its full 132
//! bytes. The scheme is the one the image tag uses, with its own public key.

use crate::bail;
use crate::bytes::{be16, be32, slice};
use crate::crc32;
use crate::error::Result;

pub const MAGIC: u32 = 0x2d95_21ab;
const FIXED_LEN: usize = 0x46;
const MAX_LEN: usize = 8192;
/// Header before the extended-info blocks.
pub const EXT_HEADER_LEN: usize = 0x4e;
/// Size of one extended-info block: a 4-byte type and a 128-byte body.
pub const EXT_BLOCK_LEN: usize = 132;
const EXT_BODY_LEN: usize = 128;
/// Number of extended-info slots in the structure.
pub const EXT_SLOTS: usize = 16;
/// Block types whose bodies make up the signature, in order.
const SIGNATURE_TYPES: [u32; 4] = [2, 3, 4, 5];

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
    /// Number of populated extended-info blocks, if the structure reaches that
    /// far.
    pub extinfo_count: Option<u32>,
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
        let extinfo_count = (len >= EXT_HEADER_LEN)
            .then(|| be32(buf, 0x4a))
            .transpose()?;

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
            extinfo_count,
        })
    }

    pub fn crc_ok(&self) -> bool {
        self.crc32 == self.computed_crc32
    }

    /// Reads the type of extended-info slot `i`, or `None` past the structure.
    fn slot_type(&self, buf: &[u8], i: usize) -> Result<Option<u32>> {
        let off = EXT_HEADER_LEN + i * EXT_BLOCK_LEN;
        if off + EXT_BLOCK_LEN > self.len.min(buf.len()) {
            return Ok(None);
        }
        Ok(Some(be32(buf, off)?))
    }

    /// Types of the extended-info slots the structure holds.
    pub fn slot_types(&self, buf: &[u8]) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        for i in 0..EXT_SLOTS {
            match self.slot_type(buf, i)? {
                Some(kind) => out.push(kind),
                None => break,
            }
        }
        Ok(out)
    }

    /// Assembles the signature from the type 2..5 blocks, or `None` when any is
    /// missing.
    pub fn signature(&self, buf: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut signature = Vec::with_capacity(SIGNATURE_TYPES.len() * EXT_BODY_LEN);
        for want in SIGNATURE_TYPES {
            let mut found = false;
            for i in 0..EXT_SLOTS {
                if self.slot_type(buf, i)? == Some(want) {
                    let body = slice(buf, EXT_HEADER_LEN + i * EXT_BLOCK_LEN + 4, EXT_BODY_LEN)?;
                    signature.extend_from_slice(body);
                    found = true;
                    break;
                }
            }
            if !found {
                return Ok(None);
            }
        }
        Ok(Some(signature))
    }

    /// The bytes the signature is computed over.
    pub fn signed_message(&self, buf: &[u8]) -> Result<Vec<u8>> {
        let mut message = slice(buf, 0, EXT_HEADER_LEN)?.to_vec();
        message[0..4].fill(0); // CRC field read as zero
        for i in 0..EXT_SLOTS {
            match self.slot_type(buf, i)? {
                Some(kind) if kind != 0 && !SIGNATURE_TYPES.contains(&kind) => {
                    let block = slice(buf, EXT_HEADER_LEN + i * EXT_BLOCK_LEN, EXT_BLOCK_LEN)?;
                    message.extend_from_slice(block);
                }
                Some(_) => {}
                None => break,
            }
        }
        Ok(message)
    }

    /// Verifies the serial-data signature under `key`. `None` when the
    /// structure carries no signature.
    pub fn verify_signature(&self, buf: &[u8], key: &rsa::RsaPublicKey) -> Result<Option<bool>> {
        match self.signature(buf)? {
            Some(signature) => Ok(Some(crate::pki::verify(
                key,
                &self.signed_message(buf)?,
                &signature,
            ))),
            None => Ok(None),
        }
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

    /// A structure with a bundle block and the four signature blocks, signed.
    fn build_signed(key: &rsa::RsaPrivateKey) -> Vec<u8> {
        let slots = 5usize; // type 1 bundle, then types 2..5
        let len = EXT_HEADER_LEN + slots * EXT_BLOCK_LEN;
        let mut s = vec![0u8; len];
        s[4..8].copy_from_slice(&MAGIC.to_be_bytes());
        s[8..12].copy_from_slice(&1u32.to_be_bytes());
        s[12..16].copy_from_slice(&(len as u32).to_be_bytes());
        s[0x4a..0x4e].copy_from_slice(&(slots as u32).to_be_bytes());
        // Slot 0: a non-signature block of type 1 with some body.
        s[EXT_HEADER_LEN..EXT_HEADER_LEN + 4].copy_from_slice(&1u32.to_be_bytes());
        for (i, b) in s[EXT_HEADER_LEN + 4..EXT_HEADER_LEN + EXT_BLOCK_LEN]
            .iter_mut()
            .enumerate()
        {
            *b = i as u8;
        }
        // Slots 1..4: the signature block types, bodies filled below.
        for (slot, kind) in (1..5).zip(SIGNATURE_TYPES) {
            let off = EXT_HEADER_LEN + slot * EXT_BLOCK_LEN;
            s[off..off + 4].copy_from_slice(&kind.to_be_bytes());
        }

        let parsed = FbxSerial::parse(&s).unwrap();
        let signature = crate::pki::sign(key, &parsed.signed_message(&s).unwrap()).unwrap();
        assert_eq!(signature.len(), 4 * EXT_BODY_LEN);
        for (slot, chunk) in (1..5).zip(signature.as_chunks::<EXT_BODY_LEN>().0.iter()) {
            let off = EXT_HEADER_LEN + slot * EXT_BLOCK_LEN + 4;
            s[off..off + EXT_BODY_LEN].copy_from_slice(chunk);
        }
        let crc = crc32::raw(&s[4..len]);
        s[..4].copy_from_slice(&crc.to_be_bytes());
        s
    }

    #[test]
    fn verifies_the_signature() {
        let key =
            crate::pki::read_private_key(include_str!("testdata/key4096.pem").as_bytes()).unwrap();
        let data = build_signed(&key);
        let serial = FbxSerial::parse(&data).unwrap();
        assert!(serial.crc_ok());
        assert_eq!(serial.extinfo_count, Some(5));
        assert_eq!(serial.slot_types(&data).unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(
            serial
                .verify_signature(&data, &key.to_public_key())
                .unwrap(),
            Some(true)
        );

        let mut tampered = data.clone();
        tampered[EXT_HEADER_LEN + 8] ^= 1; // a byte of the bundle block
        assert_eq!(
            FbxSerial::parse(&tampered)
                .unwrap()
                .verify_signature(&tampered, &key.to_public_key())
                .unwrap(),
            Some(false)
        );
    }

    #[test]
    fn reports_absent_signature() {
        let data = build();
        assert_eq!(
            FbxSerial::parse(&data).unwrap().signature(&data).unwrap(),
            None
        );
    }
}
