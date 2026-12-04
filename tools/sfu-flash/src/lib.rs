//! Parsers for the structures found on the flash of Saturn SFU boards
//! running the vendor firmware.

pub mod bytes;
pub mod cpio;
pub mod crc32;
pub mod embedded;
pub mod error;
pub mod fbxserial;
pub mod fdt;
pub mod fip;
pub mod gpt;
pub mod imagetag;
pub mod layout;
pub mod report;
pub mod uimage;
