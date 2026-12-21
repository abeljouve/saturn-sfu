//! Register access, through the uncached segment.

#[inline(always)]
pub fn read32(addr: u32) -> u32 {
    // SAFETY: callers pass register addresses of this SoC.
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}

#[inline(always)]
pub fn write32(addr: u32, val: u32) {
    // SAFETY: callers pass register addresses of this SoC.
    unsafe { core::ptr::write_volatile(addr as *mut u32, val) }
}

/// Uncached (KSEG1) address of a physical register address.
pub const fn reg(phys: u32) -> u32 {
    phys | 0xa000_0000
}
