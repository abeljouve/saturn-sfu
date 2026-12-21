//! Firmware image package (Trusted Firmware-A format): a 16-byte header,
//! then a table of 40-byte entries (UUID, offset, size, flags) that ends
//! with a null UUID. Only the U-Boot entry is used.

use crate::spinand::{Error as FlashError, SpiNand};

const TOC_NAME: u32 = 0xaa64_0001;
/// UUID of the non-trusted firmware (BL33, U-Boot), as stored.
const UUID_BL33: [u8; 16] = [
    0xd6, 0xd0, 0xee, 0xa7, 0xfc, 0xea, 0xd5, 0x4b, 0x97, 0x82, 0x99, 0x34, 0xf2, 0x34, 0xb6, 0xe4,
];
/// Entries read before giving up.
const MAX_ENTRIES: u32 = 16;
/// Package size accepted for an entry: offset and size stay in the partition.
const FIP_MAX: u64 = 0x0006_8000;

pub struct Image {
    pub offset: u32,
    pub size: u32,
}

pub enum Error {
    Flash(FlashError),
    Name(u32),
    NoBl33,
    Bounds,
}

impl From<FlashError> for Error {
    fn from(e: FlashError) -> Self {
        Error::Flash(e)
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Error::Flash(e) => write!(f, "{}", e),
            Error::Name(n) => write!(f, "no package here (name {:#010x})", n),
            Error::NoBl33 => write!(f, "no U-Boot entry"),
            Error::Bounds => write!(f, "U-Boot entry outside the package"),
        }
    }
}

fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn u64le(b: &[u8]) -> u64 {
    u32le(b) as u64 | (u32le(&b[4..]) as u64) << 32
}

/// Finds the U-Boot image of the package that starts at `base` in the flash.
pub fn find_bl33(flash: &mut SpiNand, base: u32) -> Result<Image, Error> {
    let mut hdr = [0u8; 16];
    flash.read(base, &mut hdr)?;
    let name = u32le(&hdr);
    if name != TOC_NAME {
        return Err(Error::Name(name));
    }
    for i in 0..MAX_ENTRIES {
        let mut e = [0u8; 40];
        flash.read(base + 16 + 40 * i, &mut e)?;
        let uuid = &e[..16];
        if uuid.iter().all(|&b| b == 0) {
            break;
        }
        if uuid == UUID_BL33 {
            let off = u64le(&e[16..]);
            let size = u64le(&e[24..]);
            // Checked in 64 bits: no sum can wrap.
            if off.checked_add(size).is_none_or(|end| end > FIP_MAX) {
                return Err(Error::Bounds);
            }
            return Ok(Image { offset: base + off as u32, size: size as u32 });
        }
    }
    Err(Error::NoBl33)
}
