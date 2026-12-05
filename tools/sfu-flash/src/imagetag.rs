//! Signed image tag placed at the start of each image bank.
//!
//! All integers are big-endian.
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0x000 | 4 | CRC-32 of the bytes from offset 4 to `total_size`, not inverted |
//! | 0x004 | 4 | magic, 0x8d7c90bc |
//! | 0x008 | 4 | version, 0xffff0001 |
//! | 0x00c | 4 | total size of the image, tag included |
//! | 0x010 | 4 | flags |
//! | 0x014 | 4 + 4 | device tree offset and size |
//! | 0x01c | 4 + 4 | kernel offset and size |
//! | 0x024 | 4 + 4 | root filesystem offset and size |
//! | 0x02c | 32 | image name |
//! | 0x04c | 32 | build user |
//! | 0x06c | 32 | build date |
//! | 0x08c | 512 | signature |
//!
//! Offsets are relative to the start of the tag. The three text fields are
//! NUL-terminated and padded with 0xFF. The CRC register is preset to all
//! ones and the result is stored without the usual final inversion.

use crate::bail;
use crate::bytes::{be32, cstr, slice};
use crate::crc32;
use crate::error::Result;

pub const MAGIC: u32 = 0x8d7c_90bc;
pub const VERSION: u32 = 0xffff_0001;
pub const HEADER_LEN: usize = 0x28c;
pub const SIGNATURE_OFFSET: usize = 0x8c;
pub const SIGNATURE_LEN: usize = 0x200;
const TEXT_LEN: usize = 32;

/// A region of the image, relative to the start of the tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section {
    pub offset: usize,
    pub size: usize,
}

impl Section {
    fn read(buf: &[u8], off: usize) -> Result<Section> {
        Ok(Section {
            offset: be32(buf, off)? as usize,
            size: be32(buf, off + 4)? as usize,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageTag {
    pub crc32: u32,
    pub version: u32,
    pub total_size: usize,
    /// Meaning not determined, zero in known images.
    pub flags: u32,
    pub device_tree: Section,
    pub kernel: Section,
    pub rootfs: Section,
    pub name: String,
    pub build_user: String,
    pub build_date: String,
    pub signature: Vec<u8>,
}

impl ImageTag {
    /// Parses the tag at the start of `bank`, the whole image bank.
    pub fn parse(bank: &[u8]) -> Result<ImageTag> {
        let header = slice(bank, 0, HEADER_LEN)?;
        let magic = be32(header, 4)?;
        if magic != MAGIC {
            bail!("invalid image tag magic 0x{magic:08x}");
        }
        let version = be32(header, 8)?;
        if version != VERSION {
            bail!("unsupported image tag version 0x{version:08x}");
        }
        let total_size = be32(header, 12)? as usize;
        if total_size < HEADER_LEN || total_size > bank.len() {
            bail!("image tag total size 0x{total_size:x} is out of range");
        }

        let tag = ImageTag {
            crc32: be32(header, 0)?,
            version,
            total_size,
            flags: be32(header, 16)?,
            device_tree: Section::read(header, 0x14)?,
            kernel: Section::read(header, 0x1c)?,
            rootfs: Section::read(header, 0x24)?,
            name: cstr(&header[0x2c..0x2c + TEXT_LEN]),
            build_user: cstr(&header[0x4c..0x4c + TEXT_LEN]),
            build_date: cstr(&header[0x6c..0x6c + TEXT_LEN]),
            signature: header[SIGNATURE_OFFSET..SIGNATURE_OFFSET + SIGNATURE_LEN].to_vec(),
        };
        for (what, section) in [
            ("device tree", tag.device_tree),
            ("kernel", tag.kernel),
            ("root filesystem", tag.rootfs),
        ] {
            let end = section.offset.checked_add(section.size);
            let inside = section.offset >= HEADER_LEN && end.is_some_and(|e| e <= total_size);
            if !section.is_empty() && !inside {
                bail!(
                    "image tag {what} section 0x{:x}+0x{:x} is out of range",
                    section.offset,
                    section.size
                );
            }
        }
        Ok(tag)
    }

    /// CRC-32 computed over the image, to compare with [`ImageTag::crc32`].
    pub fn compute_crc32(&self, bank: &[u8]) -> Result<u32> {
        Ok(crc32::uninverted(slice(bank, 4, self.total_size - 4)?))
    }

    /// The bytes the tag signature is computed over: the whole image with the
    /// CRC field read as zero and the signature field read as 0xFF.
    pub fn signed_message(&self, bank: &[u8]) -> Result<Vec<u8>> {
        let mut message = vec![0u8; 4];
        message.extend_from_slice(slice(bank, 4, SIGNATURE_OFFSET - 4)?);
        message.extend_from_slice(&[0xff; SIGNATURE_LEN]);
        message.extend_from_slice(slice(bank, HEADER_LEN, self.total_size - HEADER_LEN)?);
        Ok(message)
    }

    /// Verifies the RSA-4096 PKCS#1 v1.5 SHA-256 tag signature under `key`.
    pub fn verify_signature(&self, bank: &[u8], key: &rsa::RsaPublicKey) -> Result<bool> {
        Ok(crate::pki::verify(
            key,
            &self.signed_message(bank)?,
            &self.signature,
        ))
    }

    pub fn section<'a>(&self, bank: &'a [u8], section: Section) -> Result<&'a [u8]> {
        slice(bank, section.offset, section.size)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn text(value: &str) -> [u8; TEXT_LEN] {
        let mut field = [0xffu8; TEXT_LEN];
        field[..value.len()].copy_from_slice(value.as_bytes());
        field[value.len()] = 0;
        field[TEXT_LEN - 1] = 0;
        field
    }

    /// Builds a bank holding a tag, a device tree and a kernel.
    pub(crate) fn build(device_tree: &[u8], kernel: &[u8]) -> Vec<u8> {
        let dt_offset = 0x1000;
        let kernel_offset = dt_offset + device_tree.len().next_multiple_of(0x1000);
        let total = kernel_offset + kernel.len().next_multiple_of(0x1000);

        let mut bank = vec![0xffu8; total + 0x2000];
        let words = [
            MAGIC,
            VERSION,
            total as u32,
            0,
            dt_offset as u32,
            device_tree.len() as u32,
            kernel_offset as u32,
            kernel.len() as u32,
            total as u32,
            0,
        ];
        for (i, word) in words.iter().enumerate() {
            bank[4 + 4 * i..8 + 4 * i].copy_from_slice(&word.to_be_bytes());
        }
        bank[0x2c..0x4c].copy_from_slice(&text("test-bank0-01"));
        bank[0x4c..0x6c].copy_from_slice(&text("builder"));
        bank[0x6c..0x8c].copy_from_slice(&text("build date text"));
        bank[SIGNATURE_OFFSET..HEADER_LEN].fill(0x5a);
        bank[dt_offset..dt_offset + device_tree.len()].copy_from_slice(device_tree);
        bank[kernel_offset..kernel_offset + kernel.len()].copy_from_slice(kernel);
        let crc = crc32::uninverted(&bank[4..total]);
        bank[..4].copy_from_slice(&crc.to_be_bytes());
        bank
    }

    #[test]
    fn round_trip() {
        let bank = build(b"device-tree", b"kernel-payload");
        let tag = ImageTag::parse(&bank).unwrap();
        assert_eq!(tag.name, "test-bank0-01");
        assert_eq!(tag.build_user, "builder");
        assert_eq!(tag.build_date, "build date text");
        assert_eq!(tag.total_size, 0x3000);
        assert_eq!(tag.compute_crc32(&bank).unwrap(), tag.crc32);
        assert_eq!(tag.section(&bank, tag.device_tree).unwrap(), b"device-tree");
        assert_eq!(tag.section(&bank, tag.kernel).unwrap(), b"kernel-payload");
        assert!(tag.rootfs.is_empty());
        assert_eq!(tag.signature, vec![0x5a; SIGNATURE_LEN]);
    }

    #[test]
    fn verifies_a_tag_signature() {
        use crate::pki;
        let key = pki::read_private_key(include_str!("testdata/key4096.pem").as_bytes()).unwrap();
        let mut bank = build(b"device-tree", b"kernel-payload");
        let tag = ImageTag::parse(&bank).unwrap();
        let signature = pki::sign(&key, &tag.signed_message(&bank).unwrap()).unwrap();
        assert_eq!(signature.len(), SIGNATURE_LEN);
        bank[SIGNATURE_OFFSET..HEADER_LEN].copy_from_slice(&signature);

        let tag = ImageTag::parse(&bank).unwrap();
        let pubkey = key.to_public_key();
        assert!(tag.verify_signature(&bank, &pubkey).unwrap());
        // A different key, or a tampered body, must fail.
        let other = pki::read_private_key(include_str!("testdata/key1.pem").as_bytes())
            .unwrap()
            .to_public_key();
        assert!(!tag.verify_signature(&bank, &other).unwrap());
        let mut tampered = bank.clone();
        tampered[0x1000] ^= 1;
        assert!(!tag.verify_signature(&tampered, &pubkey).unwrap());
    }

    #[test]
    fn detects_corruption() {
        let mut bank = build(b"device-tree", b"kernel-payload");
        bank[0x1000] ^= 1;
        let tag = ImageTag::parse(&bank).unwrap();
        assert_ne!(tag.compute_crc32(&bank).unwrap(), tag.crc32);
    }

    #[test]
    fn rejects_bad_headers() {
        assert!(ImageTag::parse(&[0xffu8; 0x1000]).is_err());
        let good = build(b"dt", b"k");

        let mut bad = good.clone();
        bad[8..12].copy_from_slice(&1u32.to_be_bytes());
        assert!(ImageTag::parse(&bad).is_err());

        let mut bad = good.clone();
        bad[0x20..0x24].copy_from_slice(&0x10_0000u32.to_be_bytes());
        assert!(ImageTag::parse(&bad).is_err());

        let mut bad = good;
        bad[0x14..0x18].copy_from_slice(&0x100u32.to_be_bytes());
        assert!(ImageTag::parse(&bad).is_err());
    }
}
