//! Coprocessor 0 access and the time base.
//!
//! Every `mfc0` is followed by a `nop` (MIPS I coprocessor load delay) and
//! every `mtc0` by two, whatever the core does about these hazards.

use core::arch::asm;

pub const STATUS_BEV: u32 = 1 << 22;
pub const STATUS_IM: u32 = 0xff00;
/// KUo IEo KUp IEp KUc IEc on an R3000-style core; IE, EXL, ERL, KSU on MIPS32.
pub const STATUS_LOW: u32 = 0x3f;

#[inline(always)]
pub fn status() -> u32 {
    let v: u32;
    unsafe { asm!(".set push", ".set noreorder", ".set noat", "mfc0 {0}, $12", "nop", ".set pop", out(reg) v, options(nomem, nostack)) };
    v
}

#[inline(always)]
pub fn set_status(v: u32) {
    unsafe {
        asm!(".set push", ".set noreorder", ".set noat", "mtc0 {0}, $12", "nop", "nop", ".set pop", in(reg) v, options(nostack))
    };
}

/// CP0 Count. Runs at the CPU clock on this SoC per the vendor kernel
/// (`mips_hpt_frequency` = CPU clock); measured by `cpuinfo`.
#[inline(always)]
pub fn count() -> u32 {
    let v: u32;
    unsafe { asm!(".set push", ".set noreorder", ".set noat", "mfc0 {0}, $9", "nop", ".set pop", out(reg) v, options(nomem, nostack)) };
    v
}

/// Count rate assumed when it cannot be measured: the CPU clock printed by
/// the boot ROM of this board.
pub const DEFAULT_COUNT_HZ: u32 = 666_000_000;

/// A time base built on Count, with its rate.
#[derive(Clone, Copy)]
pub struct Clock {
    pub hz: u32,
}

impl Clock {
    pub fn ticks_per_ms(&self) -> u32 {
        (self.hz / 1000).max(1)
    }

    /// Busy-waits `us` microseconds.
    pub fn delay_us(&self, us: u32) {
        let t0 = count();
        let n = ((self.hz as u64 * us as u64) / 1_000_000) as u32;
        while count().wrapping_sub(t0) < n {}
    }

    /// Milliseconds since `t0` (a Count value), valid up to one wrap of
    /// Count (6.4 s at 666 MHz): callers sample at least every second.
    pub fn ms_since(&self, t0: u32) -> u32 {
        count().wrapping_sub(t0) / self.ticks_per_ms()
    }
}

/// Measures the Count rate against the UART: with the transmitter kept
/// busy, each character takes ten bit times at the configured baud rate.
/// Returns `None` if Count does not move or the UART is not configured.
pub fn calibrate(chars: u32) -> Option<u32> {
    use super::uart;
    let baud = uart::baud();
    if baud == 0 {
        return None;
    }
    let c0 = count();
    for _ in 0..1000 {}
    if count() == c0 {
        return None;
    }
    // Prime the transmitter so that the measured characters are back to back.
    uart::putb(b' ');
    uart::putb(b' ');
    uart::flush();
    let t0 = count();
    for _ in 0..chars {
        uart::putb(b'.');
    }
    uart::flush();
    let t1 = count();
    let ticks = t1.wrapping_sub(t0) as u64;
    // ticks over (chars - 1 .. chars) character times; the first putb returns
    // at once into the empty holding register, so count chars - 1 periods
    // plus the final flush of one: about `chars` character times.
    let hz = ticks * baud as u64 / (10 * chars as u64);
    if hz == 0 || hz > u32::MAX as u64 { None } else { Some(hz as u32) }
}
