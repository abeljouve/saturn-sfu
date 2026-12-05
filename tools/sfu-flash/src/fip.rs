//! Trusted Firmware-A firmware image package (FIP).
//!
//! A FIP starts with a table of contents: a 16-byte header followed by
//! 40-byte entries, closed by an entry with an all-zero UUID. All fields
//! are little-endian and entry offsets are relative to the header.

use crate::bail;
use crate::bytes::{le32, le64, slice};
use crate::error::Result;

pub const TOC_HEADER_NAME: u32 = 0xaa64_0001;
const HEADER_LEN: usize = 16;
const ENTRY_LEN: usize = 40;
const MAX_ENTRIES: usize = 64;

/// UUIDs as stored in the table of contents, with a file stem and a title.
const KNOWN: &[([u8; 16], &str, &str)] = &[
    (
        [
            0x5f, 0xf9, 0xec, 0x0b, 0x4d, 0x22, 0x3e, 0x4d, 0xa5, 0x44, 0xc3, 0x9d, 0x81, 0xc7,
            0x3f, 0x0a,
        ],
        "bl2",
        "Trusted Boot Firmware BL2",
    ),
    (
        [
            0x97, 0x66, 0xfd, 0x3d, 0x89, 0xbe, 0xe8, 0x49, 0xae, 0x5d, 0x78, 0xa1, 0x40, 0x60,
            0x82, 0x13,
        ],
        "scp-bl2",
        "SCP Firmware SCP_BL2",
    ),
    (
        [
            0x47, 0xd4, 0x08, 0x6d, 0x4c, 0xfe, 0x98, 0x46, 0x9b, 0x95, 0x29, 0x50, 0xcb, 0xbd,
            0x5a, 0x00,
        ],
        "bl31",
        "EL3 Runtime Firmware BL31",
    ),
    (
        [
            0x05, 0xd0, 0xe1, 0x89, 0x53, 0xdc, 0x13, 0x47, 0x8d, 0x2b, 0x50, 0x0a, 0x4b, 0x7a,
            0x3e, 0x38,
        ],
        "bl32",
        "Secure Payload BL32",
    ),
    (
        [
            0xd6, 0xd0, 0xee, 0xa7, 0xfc, 0xea, 0xd5, 0x4b, 0x97, 0x82, 0x99, 0x34, 0xf2, 0x34,
            0xb6, 0xe4,
        ],
        "bl33",
        "Non-Trusted Firmware BL33",
    ),
    (
        [
            0x08, 0xb8, 0xf1, 0xd9, 0xc9, 0xcf, 0x93, 0x49, 0xa9, 0x62, 0x6f, 0xbc, 0x6b, 0x72,
            0x65, 0xcc,
        ],
        "hw-config",
        "Hardware configuration",
    ),
    (
        [
            0x6c, 0x04, 0x58, 0xff, 0xaf, 0x6b, 0x7d, 0x4f, 0x82, 0xed, 0xaa, 0x27, 0xbc, 0x69,
            0xbf, 0xd2,
        ],
        "tb-fw-config",
        "Trusted boot firmware configuration",
    ),
    (
        [
            0x28, 0xda, 0x98, 0x15, 0x93, 0xe8, 0x7e, 0x44, 0xac, 0x66, 0x1a, 0xaf, 0x80, 0x15,
            0x50, 0xf9,
        ],
        "nt-fw-config",
        "Non-trusted firmware configuration",
    ),
    (
        [
            0x82, 0x7e, 0xe8, 0x90, 0xf8, 0x60, 0xe4, 0x11, 0xa1, 0xb4, 0x77, 0x7a, 0x21, 0xb4,
            0xf9, 0x4c,
        ],
        "trusted-key-cert",
        "Trusted key certificate",
    ),
    (
        [
            0x02, 0x42, 0x21, 0xa1, 0xf8, 0x60, 0xe4, 0x11, 0x8d, 0x9b, 0xf3, 0x3c, 0x0e, 0x15,
            0xa0, 0x14,
        ],
        "scp-fw-key-cert",
        "SCP firmware key certificate",
    ),
    (
        [
            0x8a, 0xb8, 0xbe, 0xcc, 0xf9, 0x60, 0xe4, 0x11, 0x9a, 0xd0, 0xeb, 0x48, 0x22, 0xd8,
            0xdc, 0xf8,
        ],
        "soc-fw-key-cert",
        "SoC firmware key certificate",
    ),
    (
        [
            0x94, 0x77, 0xd6, 0x03, 0xfb, 0x60, 0xe4, 0x11, 0x85, 0xdd, 0xb7, 0x10, 0x5b, 0x8c,
            0xee, 0x04,
        ],
        "tos-fw-key-cert",
        "Trusted OS firmware key certificate",
    ),
    (
        [
            0x8a, 0xd5, 0x83, 0x2a, 0xfb, 0x60, 0xe4, 0x11, 0x8a, 0xaf, 0xdf, 0x30, 0xbb, 0xc4,
            0x98, 0x59,
        ],
        "nt-fw-key-cert",
        "Non-trusted firmware key certificate",
    ),
    (
        [
            0xd6, 0xe2, 0x69, 0xea, 0x5d, 0x63, 0xe4, 0x11, 0x8d, 0x8c, 0x9f, 0xba, 0xbe, 0x99,
            0x56, 0xa5,
        ],
        "tb-fw-cert",
        "Trusted boot firmware certificate",
    ),
    (
        [
            0x44, 0xbe, 0x6f, 0x04, 0x5e, 0x63, 0xe4, 0x11, 0xb2, 0x8b, 0x73, 0xd8, 0xea, 0xae,
            0x96, 0x56,
        ],
        "scp-fw-cert",
        "SCP firmware content certificate",
    ),
    (
        [
            0xe2, 0xb2, 0x0c, 0x20, 0x5e, 0x63, 0xe4, 0x11, 0x9c, 0xe8, 0xab, 0xcc, 0xf9, 0x2b,
            0xb6, 0x66,
        ],
        "soc-fw-cert",
        "SoC firmware content certificate",
    ),
    (
        [
            0xa4, 0x9f, 0x44, 0x11, 0x5e, 0x63, 0xe4, 0x11, 0x87, 0x28, 0x3f, 0x05, 0x72, 0x2a,
            0xf3, 0x3d,
        ],
        "tos-fw-cert",
        "Trusted OS firmware content certificate",
    ),
    (
        [
            0x8e, 0xc4, 0xc1, 0xf3, 0x5d, 0x63, 0xe4, 0x11, 0xa7, 0xa9, 0x87, 0xee, 0x40, 0xb2,
            0x3f, 0xa7,
        ],
        "nt-fw-cert",
        "Non-trusted firmware content certificate",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FipEntry {
    pub uuid: [u8; 16],
    /// Offset of the payload from the start of the package.
    pub offset: usize,
    pub size: usize,
    pub flags: u64,
}

impl FipEntry {
    fn known(&self) -> Option<&'static ([u8; 16], &'static str, &'static str)> {
        KNOWN.iter().find(|k| k.0 == self.uuid)
    }

    /// Human-readable role of the payload.
    pub fn title(&self) -> &'static str {
        self.known().map_or("unknown", |k| k.2)
    }

    /// Short stem for the payload, e.g. `bl2` or `nt-fw-cert`.
    pub fn stem(&self) -> Option<&'static str> {
        self.known().map(|k| k.1)
    }

    /// Name suited to a file holding the payload. Certificates are DER
    /// encoded X.509, everything else is an opaque binary.
    pub fn file_name(&self) -> String {
        match self.known() {
            Some((_, stem, _)) if stem.ends_with("-cert") => format!("{stem}.der"),
            Some((_, stem, _)) => format!("{stem}.bin"),
            None => format!("{}.bin", self.uuid_text()),
        }
    }

    pub fn uuid_text(&self) -> String {
        let hex = |r: std::ops::Range<usize>| -> String {
            self.uuid[r].iter().map(|b| format!("{b:02x}")).collect()
        };
        format!(
            "{}-{}-{}-{}-{}",
            hex(0..4),
            hex(4..6),
            hex(6..8),
            hex(8..10),
            hex(10..16)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fip {
    pub serial_number: u32,
    pub flags: u64,
    pub entries: Vec<FipEntry>,
    /// Total length of the package, taken from the closing entry.
    pub size: usize,
}

impl Fip {
    /// Parses the package that starts at the beginning of `buf`. Returns
    /// `None` when the header name does not match.
    pub fn parse(buf: &[u8]) -> Result<Option<Fip>> {
        if buf.len() < HEADER_LEN || le32(buf, 0)? != TOC_HEADER_NAME {
            return Ok(None);
        }
        let serial_number = le32(buf, 4)?;
        let flags = le64(buf, 8)?;

        let mut entries = Vec::new();
        for index in 0..MAX_ENTRIES {
            let raw = slice(buf, HEADER_LEN + index * ENTRY_LEN, ENTRY_LEN)?;
            let mut uuid = [0u8; 16];
            uuid.copy_from_slice(&raw[..16]);
            let offset = le64(raw, 16)? as usize;
            let size = le64(raw, 24)? as usize;
            if uuid == [0u8; 16] {
                return Ok(Some(Fip {
                    serial_number,
                    flags,
                    entries,
                    size: offset,
                }));
            }
            if slice(buf, offset, size).is_err() {
                bail!("FIP entry {index} (0x{offset:x}+0x{size:x}) is out of bounds");
            }
            entries.push(FipEntry {
                uuid,
                offset,
                size,
                flags: le64(raw, 32)?,
            });
        }
        bail!("FIP table of contents has no closing entry");
    }

    pub fn payload<'a>(&self, buf: &'a [u8], entry: &FipEntry) -> Result<&'a [u8]> {
        slice(buf, entry.offset, entry.size)
    }

    /// The entry with the given stem, such as `bl2` or `trusted-key-cert`.
    pub fn entry(&self, stem: &str) -> Option<&FipEntry> {
        self.entries.iter().find(|e| e.stem() == Some(stem))
    }

    /// Payload bytes of the entry with the given stem.
    pub fn payload_of<'a>(&self, buf: &'a [u8], stem: &str) -> Option<&'a [u8]> {
        self.entry(stem).and_then(|e| self.payload(buf, e).ok())
    }
}

/// The UUID of a known payload stem, such as `bl2` or `nt-fw-cert`.
pub fn uuid_of(stem: &str) -> Option<[u8; 16]> {
    KNOWN.iter().find(|k| k.1 == stem).map(|k| k.0)
}

/// Builds a package from a table of contents and payloads laid out back to
/// back, the way the vendor tool does (no padding between entries). Each item
/// is a UUID and its payload, kept in the given order.
pub fn build(serial_number: u32, flags: u64, items: &[([u8; 16], &[u8])]) -> Vec<u8> {
    let toc_len = HEADER_LEN + (items.len() + 1) * ENTRY_LEN;
    let mut header = Vec::with_capacity(toc_len);
    header.extend_from_slice(&TOC_HEADER_NAME.to_le_bytes());
    header.extend_from_slice(&serial_number.to_le_bytes());
    header.extend_from_slice(&flags.to_le_bytes());

    let mut body = Vec::new();
    let mut offset = toc_len;
    for (uuid, payload) in items {
        header.extend_from_slice(uuid);
        header.extend_from_slice(&(offset as u64).to_le_bytes());
        header.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        header.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(payload);
        offset += payload.len();
    }
    // Closing entry: zero UUID, with the total size carried in its offset.
    header.extend_from_slice(&[0u8; 16]);
    header.extend_from_slice(&(offset as u64).to_le_bytes());
    header.extend_from_slice(&[0u8; 16]);

    debug_assert_eq!(header.len(), toc_len);
    header.extend_from_slice(&body);
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(uuid: [u8; 16], offset: u64, size: u64) -> Vec<u8> {
        let mut e = uuid.to_vec();
        e.extend_from_slice(&offset.to_le_bytes());
        e.extend_from_slice(&size.to_le_bytes());
        e.extend_from_slice(&0u64.to_le_bytes());
        e
    }

    fn sample() -> Vec<u8> {
        let mut fip = TOC_HEADER_NAME.to_le_bytes().to_vec();
        fip.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        fip.extend_from_slice(&0u64.to_le_bytes());
        fip.extend(entry(KNOWN[0].0, 0x88, 4));
        fip.extend(entry([0xab; 16], 0x8c, 2));
        fip.extend(entry([0; 16], 0x8e, 0));
        assert_eq!(fip.len(), 0x88);
        fip.extend_from_slice(b"BL2!xy");
        fip
    }

    #[test]
    fn parses_table_of_contents() {
        let buf = sample();
        let fip = Fip::parse(&buf).unwrap().unwrap();
        assert_eq!(fip.serial_number, 0x1234_5678);
        assert_eq!(fip.size, 0x8e);
        assert_eq!(fip.entries.len(), 2);
        assert_eq!(fip.entries[0].file_name(), "bl2.bin");
        assert_eq!(fip.payload(&buf, &fip.entries[0]).unwrap(), b"BL2!");
        assert_eq!(fip.entries[1].title(), "unknown");
        assert_eq!(
            fip.entries[1].file_name(),
            "abababab-abab-abab-abab-abababababab.bin"
        );
    }

    #[test]
    fn certificates_get_a_der_extension() {
        let e = FipEntry {
            uuid: KNOWN[8].0,
            offset: 0,
            size: 0,
            flags: 0,
        };
        assert_eq!(e.file_name(), "trusted-key-cert.der");
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(Fip::parse(&[0u8; 64]).unwrap(), None);
        let mut buf = sample();
        buf.truncate(0x89);
        assert!(Fip::parse(&buf).is_err());
    }

    #[test]
    fn build_round_trips() {
        let built = build(
            0x1234_5678,
            0,
            &[(KNOWN[0].0, b"BL2!"), (KNOWN[4].0, b"uboot")],
        );
        let fip = Fip::parse(&built).unwrap().unwrap();
        assert_eq!(fip.serial_number, 0x1234_5678);
        assert_eq!(fip.entries.len(), 2);
        assert_eq!(fip.payload(&built, &fip.entries[0]).unwrap(), b"BL2!");
        assert_eq!(fip.payload(&built, &fip.entries[1]).unwrap(), b"uboot");
        // Payloads are contiguous right after the table of contents.
        assert_eq!(fip.entries[0].offset, HEADER_LEN + 3 * ENTRY_LEN);
        assert_eq!(fip.entries[1].offset, fip.entries[0].offset + 4);
        assert_eq!(fip.size, built.len());
    }
}
