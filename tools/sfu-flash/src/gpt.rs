//! GUID partition table, as found at the start of the bootloader area.

use crate::bytes::{le32, le64, slice};
use crate::error::Result;

const SECTOR: usize = 512;
const SIGNATURE: &[u8] = b"EFI PART";
const MAX_ENTRIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptEntry {
    pub name: String,
    /// Byte offset of the first sector.
    pub offset: usize,
    /// Size in bytes.
    pub size: usize,
}

/// Returns the used entries of the table, or `None` when `buf` holds no GPT.
pub fn parse(buf: &[u8]) -> Result<Option<Vec<GptEntry>>> {
    let Ok(header) = slice(buf, SECTOR, 92) else {
        return Ok(None);
    };
    if &header[..8] != SIGNATURE {
        return Ok(None);
    }
    let table = le64(header, 72)? as usize * SECTOR;
    let count = (le32(header, 80)? as usize).min(MAX_ENTRIES);
    let entry_size = le32(header, 84)? as usize;
    if entry_size < 128 {
        crate::bail!("GPT entry size {entry_size} is too small");
    }

    let mut entries = Vec::new();
    for index in 0..count {
        let entry = slice(buf, table + index * entry_size, entry_size)?;
        if entry[..16].iter().all(|&b| b == 0) {
            continue;
        }
        let first = le64(entry, 32)? as usize;
        let last = le64(entry, 40)? as usize;
        let units: Vec<u16> = entry[56..128]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        entries.push(GptEntry {
            name: String::from_utf16_lossy(&units),
            offset: first * SECTOR,
            size: (last + 1).saturating_sub(first) * SECTOR,
        });
    }
    Ok(Some(entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_entries() {
        let mut disk = vec![0u8; 0x1000];
        disk[0x200..0x208].copy_from_slice(SIGNATURE);
        disk[0x200 + 72..0x200 + 80].copy_from_slice(&2u64.to_le_bytes());
        disk[0x200 + 80..0x200 + 84].copy_from_slice(&4u32.to_le_bytes());
        disk[0x200 + 84..0x200 + 88].copy_from_slice(&128u32.to_le_bytes());
        for (slot, (name, first, last)) in [("fip0", 0x100u64, 0x43eu64), ("fip1", 0x800, 0xb3e)]
            .into_iter()
            .enumerate()
        {
            let e = 0x400 + slot * 128;
            disk[e] = 1;
            disk[e + 32..e + 40].copy_from_slice(&first.to_le_bytes());
            disk[e + 40..e + 48].copy_from_slice(&last.to_le_bytes());
            for (i, unit) in name.encode_utf16().enumerate() {
                disk[e + 56 + 2 * i..e + 58 + 2 * i].copy_from_slice(&unit.to_le_bytes());
            }
        }
        let entries = parse(&disk).unwrap().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "fip0");
        assert_eq!(entries[0].offset, 0x2_0000);
        assert_eq!(entries[0].size, 0x33f * 512);
        assert_eq!(entries[1].offset, 0x10_0000);
    }

    #[test]
    fn absent() {
        assert_eq!(parse(&[0u8; 0x1000]).unwrap(), None);
        assert_eq!(parse(&[0u8; 16]).unwrap(), None);
    }
}
