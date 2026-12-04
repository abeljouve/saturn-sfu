//! Flash partition layout, in the kernel `mtdparts` syntax.

use crate::bail;
use crate::error::Result;

/// Layout used by the vendor firmware of the F-MDONU05A.
pub const DEFAULT_MTDPARTS: &str = "ca_spinand_flash:4M@0x0(ssb)ro,1M(uboot-env)ro,47M(image0)ro,\
     47M(image1),20M(userdata),1M(fbxserial)ro";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    pub name: String,
    pub offset: usize,
    pub size: usize,
    pub read_only: bool,
}

impl Partition {
    pub fn end(&self) -> usize {
        self.offset + self.size
    }
}

fn parse_size(text: &str) -> Result<usize> {
    let (digits, shift) = match text.as_bytes().last() {
        Some(b'k' | b'K') => (&text[..text.len() - 1], 10),
        Some(b'm' | b'M') => (&text[..text.len() - 1], 20),
        Some(b'g' | b'G') => (&text[..text.len() - 1], 30),
        _ => (text, 0),
    };
    let value = match digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        Some(hex) => usize::from_str_radix(hex, 16),
        None => digits.parse(),
    };
    match value.ok().and_then(|v| v.checked_shl(shift)) {
        Some(v) => Ok(v),
        None => bail!("invalid size '{text}'"),
    }
}

/// Parses `[mtdparts=][<mtd-id>:]<size>[@<offset>](<name>)[ro],...` for a
/// device of `device_size` bytes. A size of `-` takes the remaining space.
pub fn parse_mtdparts(spec: &str, device_size: usize) -> Result<Vec<Partition>> {
    let spec = spec.trim();
    let spec = spec.strip_prefix("mtdparts=").unwrap_or(spec);
    let list = match spec.split_once(':') {
        Some((_mtd_id, list)) => list,
        None => spec,
    };

    let mut parts = Vec::new();
    let mut cursor = 0usize;
    for item in list.split(',') {
        let item = item.trim();
        let Some((geometry, rest)) = item.split_once('(') else {
            bail!("partition '{item}' has no name");
        };
        let Some((name, flags)) = rest.split_once(')') else {
            bail!("partition '{item}' has an unterminated name");
        };
        let (size_text, offset) = match geometry.split_once('@') {
            Some((size, offset)) => (size, parse_size(offset)?),
            None => (geometry, cursor),
        };
        let size = if size_text == "-" {
            device_size.saturating_sub(offset)
        } else {
            parse_size(size_text)?
        };
        let end = offset.checked_add(size);
        if size == 0 || end.is_none_or(|end| end > device_size) {
            bail!("partition '{name}' does not fit in a 0x{device_size:x}-byte device");
        }
        cursor = offset + size;
        parts.push(Partition {
            name: name.to_string(),
            offset,
            size,
            read_only: flags.contains("ro"),
        });
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout() {
        let parts = parse_mtdparts(DEFAULT_MTDPARTS, 128 << 20).unwrap();
        let names: Vec<_> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "ssb",
                "uboot-env",
                "image0",
                "image1",
                "userdata",
                "fbxserial"
            ]
        );
        assert_eq!(parts[2].offset, 0x50_0000);
        assert_eq!(parts[2].size, 47 << 20);
        assert!(parts[2].read_only);
        assert!(!parts[3].read_only);
        assert_eq!(parts[5].end(), 0x780_0000);
    }

    #[test]
    fn remaining_space_and_prefix() {
        let parts = parse_mtdparts("mtdparts=nand:64k(a),0x100@0x20000(b),-(c)", 1 << 20).unwrap();
        assert_eq!(parts[0].size, 0x1_0000);
        assert_eq!((parts[1].offset, parts[1].size), (0x2_0000, 0x100));
        assert_eq!((parts[2].offset, parts[2].end()), (0x2_0100, 1 << 20));
    }

    #[test]
    fn rejects_overflow() {
        assert!(parse_mtdparts("2M(a)", 1 << 20).is_err());
        assert!(parse_mtdparts("1M", 1 << 20).is_err());
    }
}
