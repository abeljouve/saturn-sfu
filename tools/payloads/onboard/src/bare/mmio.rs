//! Register and memory access of the bare-metal payloads.
//!
//! Reads go anywhere. Writes are confined, by construction, to a short list
//! of functions, each limited to fixed registers:
//!
//! | Function | Registers |
//! | --- | --- |
//! | [`uart0_write_tx`] | UART0 `TX_DATA` |
//! | [`uart0_write_cfg`] | UART0 `CFG`, `RX_SAMPLE` (baud rate change of `dump`) |
//! | [`gpio0_write`] | GPIO bank 0 `CFG` and `OUT` (`wdt` only) |
//! | [`dram_write32`] | DRAM, through KSEG0 or KSEG1 (vector save area, scratch buffers) |
//!
//! Each one checks its address and stops the payload on anything else.
//! There is no store to the flash controllers, to the OTP controller or to
//! any other register: `sfu-payload isa --census` lists every constant
//! address an image stores to, and fails on anything outside these.

use core::ptr::{read_volatile, write_volatile};

pub const UART0_TX_DATA: u32 = 0xb222_4158;
pub const UART0_CFG: u32 = 0xb222_4148;
pub const UART0_RX_SAMPLE: u32 = 0xb222_4150;
pub const GPIO0_CFG: u32 = 0xb222_4280;
pub const GPIO0_OUT: u32 = 0xb222_4284;

#[inline(always)]
pub fn read32(addr: u32) -> u32 {
    // SAFETY: the caller names a readable address; payloads only read
    // documented registers, RAM, ROM and OTP, or addresses the operator gave.
    unsafe { read_volatile(addr as usize as *const u32) }
}

#[cold]
fn refused(addr: u32) -> ! {
    use crate::out::Out;
    super::uart::Uart.s("\r\nrefused write to ").x(addr).ln();
    super::rt::abort(0xdead_0001)
}

pub fn uart0_write_tx(addr: u32, v: u32) {
    if addr != UART0_TX_DATA {
        refused(addr);
    }
    unsafe { write_volatile(addr as usize as *mut u32, v) }
}

pub fn uart0_write_cfg(addr: u32, v: u32) {
    if addr != UART0_CFG && addr != UART0_RX_SAMPLE {
        refused(addr);
    }
    unsafe { write_volatile(addr as usize as *mut u32, v) }
}

pub fn gpio0_write(addr: u32, v: u32) {
    if addr != GPIO0_CFG && addr != GPIO0_OUT {
        refused(addr);
    }
    unsafe { write_volatile(addr as usize as *mut u32, v) }
}

/// True for DRAM through KSEG0 or KSEG1 (256 MiB from physical 0).
pub fn is_dram(addr: u32) -> bool {
    (0x8000_0000..0x9000_0000).contains(&addr) || (0xa000_0000..0xb000_0000).contains(&addr)
}

pub fn dram_write32(addr: u32, v: u32) {
    if !is_dram(addr) || addr & 3 != 0 {
        refused(addr);
    }
    unsafe { write_volatile(addr as usize as *mut u32, v) }
}
