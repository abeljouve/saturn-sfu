//! Readable registers of the CA8271A, generated from `regs/ca8271a/*.json`.
//!
//! Only 32-bit registers that can be read without a side effect are listed:
//! write-only registers, data and FIFO registers, and the flash, I2C, SPI and
//! MDIO controllers are left out.

#[derive(Clone, Copy)]
pub struct Reg {
    pub block: &'static str,
    pub name: &'static str,
    /// KSEG1 address; the physical address is `addr & 0x1fff_ffff`.
    pub addr: u32,
}

include!(concat!(env!("OUT_DIR"), "/regs_table.rs"));
