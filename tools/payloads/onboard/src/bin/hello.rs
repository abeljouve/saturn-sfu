//! `hello`: prints a line and its arguments, and returns to U-Boot.
//!
//! ```text
//! loadx a2000000        (or loady / tftpboot)
//! go a2000000 [args...]
//! ```
//!
//! Checks the load address, the calling convention of `go` and the UART
//! driver. Touches nothing but UART0. Returns 0x600d to U-Boot.

#![no_std]
#![no_main]

use sfu_onboard::bare::{Args, cp0, uart::Uart};
use sfu_onboard::out::Out;

fn main(args: Args) -> u32 {
    let mut u = Uart;
    u.ln().s("hello from the payload at ");
    if let Some(a) = args.address() {
        u.bytes(a);
    }
    u.ln().s("arguments: ").dec(args.len() as u32).ln();
    for i in 0..args.len() {
        u.s("  ").dec(i as u32).s(": ");
        u.bytes(args.get(i).unwrap_or(b""));
        u.ln();
    }
    u.s("Status ").x(cp0::status()).s("  Count ").x(cp0::count()).ln();
    0x600d
}

sfu_onboard::bare_main!(main);
