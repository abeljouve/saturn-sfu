//! Polled driver of UART0, the console, left configured by the boot loader.
//!
//! Register offsets and bits follow `regs/ca8271a/per.json` (block `uart`).
//! Transmit waits for `INFO.TX_FIFO_EMPTY` (bit 3) before each byte, as the
//! early console of the vendor kernel does; `TX_FIFO_FULL` is only inferred
//! from a related chip and is not used. Receive uses `RX_FIFO_EMPTY` (bit 1),
//! also inferred: it is only used to stop a long output on Ctrl-C or `q`,
//! and a wrong reading cannot do more than stop it early.

use super::mmio;
use crate::out::Out;

pub const UART0: u32 = 0xb222_4148;
const CFG: u32 = UART0;
const TX_DATA: u32 = UART0 + 0x10;
const RX_SAMPLE: u32 = UART0 + 0x8;
const RX_DATA: u32 = UART0 + 0x14;
const INFO: u32 = UART0 + 0x18;

const INFO_RX_FIFO_EMPTY: u32 = 1 << 1;
const INFO_TX_FIFO_EMPTY: u32 = 1 << 3;

/// Peripheral clock of the UART, per the vendor device tree (`io_clk`).
pub const PERIPHERAL_HZ: u32 = 125_000_000;

/// Upper bound of polls before giving up on a byte, so that a dead UART
/// cannot hang a payload forever (about a second at any plausible speed).
const TX_SPIN_LIMIT: u32 = 20_000_000;

pub fn putb(b: u8) {
    let mut n = 0;
    while mmio::read32(INFO) & INFO_TX_FIFO_EMPTY == 0 && n < TX_SPIN_LIMIT {
        n += 1;
    }
    mmio::uart0_write_tx(TX_DATA, b as u32);
}

/// Waits until the transmit FIFO is empty.
pub fn flush() {
    let mut n = 0;
    while mmio::read32(INFO) & INFO_TX_FIFO_EMPTY == 0 && n < TX_SPIN_LIMIT {
        n += 1;
    }
}

/// A byte from the receiver, if one is waiting.
pub fn try_getb() -> Option<u8> {
    if mmio::read32(INFO) & INFO_RX_FIFO_EMPTY != 0 {
        None
    } else {
        Some(mmio::read32(RX_DATA) as u8)
    }
}

/// True when Ctrl-C or `q` was typed. Other bytes are dropped.
pub fn interrupted() -> bool {
    let mut n = 0;
    while let Some(b) = try_getb() {
        if b == 0x03 || b == b'q' || b == b'Q' {
            return true;
        }
        n += 1;
        if n > 64 {
            break;
        }
    }
    false
}

/// Current configuration register.
pub fn cfg() -> u32 {
    mmio::read32(CFG)
}

/// Baud rate implied by the configuration register.
pub fn baud() -> u32 {
    let div = cfg() >> 8;
    if div == 0 { 0 } else { PERIPHERAL_HZ / div }
}

/// Saved line configuration: `CFG` and `RX_SAMPLE`.
#[derive(Clone, Copy)]
pub struct Saved {
    cfg: u32,
    sample: u32,
}

pub fn save() -> Saved {
    Saved { cfg: cfg(), sample: mmio::read32(RX_SAMPLE) }
}

/// Changes the baud rate: the divider field of `CFG` (line settings kept)
/// and the receive sampling point. Waits for the transmitter to drain first.
pub fn set_baud(baud: u32) {
    flush();
    let div = (PERIPHERAL_HZ + baud / 2) / baud;
    mmio::uart0_write_cfg(CFG, (cfg() & 0xff) | (div << 8));
    mmio::uart0_write_cfg(RX_SAMPLE, (div / 2).max(7));
}

pub fn restore(s: Saved) {
    flush();
    mmio::uart0_write_cfg(CFG, s.cfg);
    mmio::uart0_write_cfg(RX_SAMPLE, s.sample);
}

/// The console, as an [`Out`] sink.
pub struct Uart;

impl Out for Uart {
    fn bytes(&mut self, b: &[u8]) {
        for &c in b {
            putb(c);
        }
    }
}
