//! Runtime of the payloads started from the U-Boot prompt with `go`.

pub mod cp0;
pub mod mmio;
pub mod rt;
pub mod trap;
pub mod uart;

pub use rt::Args;

/// Scratch RAM of the payloads, 1 MiB at 0x82100000 (KSEG0 view), apart
/// from the 64 KiB load slots at 0xa2000000..0xa2050000. Its parts are never
/// accessed through both views, so that a dirty data-cache line can never
/// overwrite what was written uncached:
///
/// | Range | Use | View |
/// | --- | --- | --- |
/// | +0x00000 | generated code (timing kernels) | written KSEG1, run KSEG0 |
/// | +0x10000 | generated code (instruction-cache block, 128 KiB + 8) | written KSEG1, run KSEG0 |
/// | +0x40000 | data-cache walk area, 704 KiB | read KSEG0 only |
/// | +0xf0000 | words read and written by probes | KSEG0 only |
pub const SCRATCH: u32 = 0x8210_0000;
pub const SCRATCH_CODE: u32 = SCRATCH;
pub const SCRATCH_IBLOCK: u32 = SCRATCH + 0x1_0000;
pub const SCRATCH_DWALK: u32 = SCRATCH + 0x4_0000;
pub const SCRATCH_DWALK_SIZE: u32 = 0xb_0000;
pub const SCRATCH_RW: u32 = SCRATCH + 0xf_0000;
/// KSEG1 view of a KSEG0 address.
pub const fn uncached(a: u32) -> u32 {
    a | 0x2000_0000
}
