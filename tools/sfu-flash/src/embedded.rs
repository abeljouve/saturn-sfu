//! Compressed streams embedded in a kernel image.

use std::io::Read;

use flate2::bufread::GzDecoder;

const GZIP_MAGIC: [u8; 3] = [0x1f, 0x8b, 0x08];
const GZIP_RESERVED_FLAGS: u8 = 0xe0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// A cpio archive in the "new ASCII" format: an initramfs.
    Initramfs,
    /// The kernel build configuration.
    KernelConfig,
    Unknown,
}

impl StreamKind {
    fn detect(data: &[u8]) -> StreamKind {
        let head = &data[..data.len().min(256)];
        if head.starts_with(b"070701") || head.starts_with(b"070702") {
            StreamKind::Initramfs
        } else if head.windows(7).any(|w| w == b"CONFIG_") || head.starts_with(b"#\n# Auto") {
            StreamKind::KernelConfig
        } else {
            StreamKind::Unknown
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            StreamKind::Initramfs => "initramfs (cpio archive)",
            StreamKind::KernelConfig => "kernel configuration",
            StreamKind::Unknown => "unidentified data",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    /// Offset of the gzip member in the scanned buffer.
    pub offset: usize,
    /// Length of the gzip member.
    pub compressed_len: usize,
    pub kind: StreamKind,
    pub data: Vec<u8>,
}

/// Finds the gzip members of `buf` that decompress, checksum included, to at
/// least `min_len` bytes.
pub fn scan_gzip(buf: &[u8], min_len: usize) -> Vec<Stream> {
    let mut found = Vec::new();
    let mut pos = 0usize;
    while let Some(hit) = buf[pos..].windows(3).position(|w| w == GZIP_MAGIC) {
        let offset = pos + hit;
        pos = offset + 1;
        if buf
            .get(offset + 3)
            .is_none_or(|flags| flags & GZIP_RESERVED_FLAGS != 0)
        {
            continue;
        }
        let mut decoder = GzDecoder::new(&buf[offset..]);
        let mut data = Vec::new();
        if decoder.read_to_end(&mut data).is_err() || data.len() < min_len {
            continue;
        }
        let compressed_len = buf.len() - offset - decoder.into_inner().len();
        pos = offset + compressed_len;
        found.push(Stream {
            offset,
            compressed_len,
            kind: StreamKind::detect(&data),
            data,
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn finds_members_between_noise() {
        let config = b"#\n# Automatically generated file\n#\nCONFIG_MIPS=y\n".repeat(4);
        let archive = [b"070701".as_slice(), &[b'0'; 200]].concat();
        let (first, second) = (gzip(&config), gzip(&archive));

        let mut image = vec![0x1f, 0x8b, 0x08, 0x00, 0xde, 0xad];
        image.extend_from_slice(&[0x55; 100]);
        let first_offset = image.len();
        image.extend_from_slice(&first);
        image.extend_from_slice(&[0x1f, 0x8b, 0x08, 0xff]);
        let second_offset = image.len();
        image.extend_from_slice(&second);
        image.extend_from_slice(&[0xaa; 32]);

        let streams = scan_gzip(&image, 64);
        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0].offset, first_offset);
        assert_eq!(streams[0].compressed_len, first.len());
        assert_eq!(streams[0].kind, StreamKind::KernelConfig);
        assert_eq!(streams[0].data, config);
        assert_eq!(streams[1].offset, second_offset);
        assert_eq!(streams[1].compressed_len, second.len());
        assert_eq!(streams[1].kind, StreamKind::Initramfs);
    }

    #[test]
    fn ignores_small_streams() {
        assert!(scan_gzip(&gzip(b"tiny"), 64).is_empty());
        assert!(scan_gzip(&[], 0).is_empty());
    }
}
