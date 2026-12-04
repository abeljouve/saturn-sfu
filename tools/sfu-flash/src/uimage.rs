//! Legacy U-Boot image header (64 bytes, big-endian).

use crate::bail;
use crate::bytes::{be32, cstr, slice};
use crate::crc32;
use crate::error::Result;

pub const MAGIC: u32 = 0x2705_1956;
pub const HEADER_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UImage {
    pub header_crc: u32,
    /// Creation time, in seconds since the Unix epoch.
    pub time: u32,
    /// Payload size, header excluded.
    pub size: usize,
    pub load: u32,
    pub entry: u32,
    pub data_crc: u32,
    pub os: u8,
    pub arch: u8,
    pub kind: u8,
    pub compression: u8,
    pub name: String,
    pub header_crc_ok: bool,
}

impl UImage {
    pub fn parse(buf: &[u8]) -> Result<UImage> {
        let header = slice(buf, 0, HEADER_LEN)?;
        let magic = be32(header, 0)?;
        if magic != MAGIC {
            bail!("invalid uImage magic 0x{magic:08x}");
        }
        let header_crc = be32(header, 4)?;
        let mut zeroed = [0u8; HEADER_LEN];
        zeroed.copy_from_slice(header);
        zeroed[4..8].fill(0);

        Ok(UImage {
            header_crc,
            time: be32(header, 8)?,
            size: be32(header, 12)? as usize,
            load: be32(header, 16)?,
            entry: be32(header, 20)?,
            data_crc: be32(header, 24)?,
            os: header[28],
            arch: header[29],
            kind: header[30],
            compression: header[31],
            name: cstr(&header[32..]),
            header_crc_ok: crc32::ieee(&zeroed) == header_crc,
        })
    }

    pub fn payload<'a>(&self, buf: &'a [u8]) -> Result<&'a [u8]> {
        slice(buf, HEADER_LEN, self.size)
    }

    pub fn data_crc_ok(&self, buf: &[u8]) -> Result<bool> {
        Ok(crc32::ieee(self.payload(buf)?) == self.data_crc)
    }

    pub fn os_name(&self) -> &'static str {
        match self.os {
            2 => "NetBSD",
            5 => "Linux",
            17 => "U-Boot",
            _ => "other",
        }
    }

    pub fn arch_name(&self) -> &'static str {
        match self.arch {
            2 => "ARM",
            5 => "MIPS",
            6 => "MIPS64",
            7 => "PowerPC",
            22 => "ARM64",
            26 => "RISC-V",
            _ => "other",
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            1 => "standalone",
            2 => "kernel",
            3 => "ramdisk",
            4 => "multi",
            5 => "firmware",
            8 => "flat device tree",
            _ => "other",
        }
    }

    pub fn compression_name(&self) -> &'static str {
        match self.compression {
            0 => "none",
            1 => "gzip",
            2 => "bzip2",
            3 => "lzma",
            4 => "lzo",
            5 => "lz4",
            6 => "zstd",
            _ => "other",
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn build(payload: &[u8]) -> Vec<u8> {
        let mut image = vec![0u8; HEADER_LEN];
        image[0..4].copy_from_slice(&MAGIC.to_be_bytes());
        image[8..12].copy_from_slice(&86_400u32.to_be_bytes());
        image[12..16].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        image[16..20].copy_from_slice(&0x8001_0000u32.to_be_bytes());
        image[20..24].copy_from_slice(&0x8001_0400u32.to_be_bytes());
        image[24..28].copy_from_slice(&crc32::ieee(payload).to_be_bytes());
        image[28..32].copy_from_slice(&[5, 5, 2, 0]);
        image[32..42].copy_from_slice(b"Linux-test");
        let crc = crc32::ieee(&image);
        image[4..8].copy_from_slice(&crc.to_be_bytes());
        image.extend_from_slice(payload);
        image
    }

    #[test]
    fn round_trip() {
        let image = build(b"payload");
        let header = UImage::parse(&image).unwrap();
        assert!(header.header_crc_ok);
        assert!(header.data_crc_ok(&image).unwrap());
        assert_eq!(header.name, "Linux-test");
        assert_eq!(header.load, 0x8001_0000);
        assert_eq!(header.payload(&image).unwrap(), b"payload");
        assert_eq!(
            (
                header.os_name(),
                header.arch_name(),
                header.kind_name(),
                header.compression_name()
            ),
            ("Linux", "MIPS", "kernel", "none")
        );
    }

    #[test]
    fn detects_corruption() {
        let mut image = build(b"payload");
        image[HEADER_LEN] ^= 1;
        image[40] ^= 1;
        let header = UImage::parse(&image).unwrap();
        assert!(!header.header_crc_ok);
        assert!(!header.data_crc_ok(&image).unwrap());
        assert!(UImage::parse(&[0u8; HEADER_LEN]).is_err());
    }
}
