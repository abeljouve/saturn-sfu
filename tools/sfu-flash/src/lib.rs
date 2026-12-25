//! Parsers for the structures found on the flash of Saturn SFU boards
//! running the vendor firmware.

pub mod bootarea;
pub mod bytes;
pub mod certchain;
pub mod cpio;
pub mod crc32;
pub mod der;
pub mod embedded;
pub mod error;
pub mod fbxserial;
pub mod fdt;
pub mod fip;
pub mod gpt;
pub mod imagetag;
pub mod layout;
pub mod nand;
pub mod pki;
pub mod report;
pub mod resign;
pub mod sha1;
pub mod ubootkey;
pub mod uimage;
pub mod x509;
