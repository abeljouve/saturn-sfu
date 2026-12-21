//! UART0, left at 115200 baud by the boot ROM. Polled transmit only.
//!
//! Registers per `regs/ca8271a/per.json` (block `uart`): the transmit data
//! register at +0x10 and the status register at +0x18, whose bit 3 reads
//! one when the transmit FIFO is empty.

use crate::mmio::{read32, reg, write32};
use core::fmt;

const UART0: u32 = reg(0x1222_4148);
const TX_DATA: u32 = UART0 + 0x10;
const INFO: u32 = UART0 + 0x18;
const INFO_TX_FIFO_EMPTY: u32 = 1 << 3;
/// Polls before a byte is sent anyway: a dead UART cannot hang the boot.
const SPIN_LIMIT: u32 = 2_000_000;

fn wait_empty() {
    let mut n = 0;
    while read32(INFO) & INFO_TX_FIFO_EMPTY == 0 && n < SPIN_LIMIT {
        n += 1;
    }
}

pub fn putb(b: u8) {
    wait_empty();
    write32(TX_DATA, b as u32);
}

pub fn flush() {
    wait_empty();
}

pub struct Console;

impl fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                putb(b'\r');
            }
            putb(b);
        }
        Ok(())
    }
}

macro_rules! print {
    ($($arg:tt)*) => {{
        let _ = core::fmt::Write::write_fmt(&mut $crate::console::Console, format_args!($($arg)*));
    }};
}

macro_rules! println {
    ($($arg:tt)*) => {{
        $crate::console::print!($($arg)*);
        $crate::console::print!("\n");
    }};
}

pub(crate) use {print, println};
