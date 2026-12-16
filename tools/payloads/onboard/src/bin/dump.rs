//! `dump`: sends memory ranges over the console, in checked lines.
//!
//! ```text
//! loadx a2030000
//! go a2030000 <addr> <len> [<addr> <len>...] [baud=<rate>]
//! go a2030000 rom | otp | otpcopy | sram | global | all
//! ```
//!
//! Addresses and lengths are hexadecimal. Each range is read one 32-bit word
//! at a time (aligned `lw`, under the trap handler: a word whose read faults
//! is reported, not fatal), except the one-time-programmable memory, which is
//! addressed by byte and read with `lbu`. The result is printed in the line
//! format of
//! `common/src/dumpline.rs`: 32 bytes per line, each line with its CRC-32.
//! `sfu-payload dump` on the host checks the lines and rebuilds the files;
//! a missing or damaged range can be read again with a narrower `go` line.
//!
//! Ctrl-C or `q` on the console stops the dump after the current line.
//!
//! `baud=<rate>` switches UART0 to that rate for the data and back to the
//! original setting at the end (the terminal must follow; two seconds of
//! notice are given). Rates are approximate: the divider is
//! 125 MHz / rate, rounded.
//!
//! Presets (KSEG1 addresses):
//!
//! | Name | Range | Content |
//! | --- | --- | --- |
//! | `rom` | 0xbfc00000 + 0x20000 | boot ROM |
//! | `otp` | 0xba000000 + 0x400 | one-time-programmable memory, data area only (the controller registers at +0x800 are not touched) |
//! | `otpcopy` | 0xb807fc00 + 0x400 | the copy of the OTP left in boot SRAM by the second boot stage, if still there |
//! | `sram` | 0xb8040000 + 0x40000 | boot SRAM where the second boot stage ran |
//! | `global` | 0xbc100000 + 0x200 | first SoC control registers |
//!
//! Flash content: copy it to RAM with the U-Boot `spi_nand read` command
//! first (read only), then dump the RAM range through KSEG0.
//!
//! Writes: UART0 configuration (with `baud=`, restored), the saved RAM
//! exception vectors, Status (restored). Nothing else.

#![no_std]
#![no_main]

use sfu_onboard::bare::{Args, cp0, trap, uart::{self, Uart}};
use sfu_onboard::out::Out;
use sfu_payload_common::crc32::Crc32;
use sfu_payload_common::dumpline::{LINE_BYTES, LineBuf};
use sfu_payload_common::{byte_wide, parse_hex_u32};

const PRESETS: [(&[u8], u32, u32); 5] = [
    (b"rom", 0xbfc0_0000, 0x2_0000),
    (b"otp", 0xba00_0000, 0x400),
    (b"otpcopy", 0xb807_fc00, 0x400),
    (b"sram", 0xb804_0000, 0x4_0000),
    (b"global", 0xbc10_0000, 0x200),
];

const MAX_RANGES: usize = 8;

fn usage(u: &mut Uart) -> u32 {
    u.s("usage: go <load address> <addr> <len> [<addr> <len>...] [baud=<rate>]").ln();
    u.s("       go <load address> rom|otp|otpcopy|sram|global|all").ln();
    0xdead_0200
}

struct Totals {
    bytes: u32,
    bad: u32,
    aborted: bool,
}

/// Four bytes read one at a time, as the little-endian word they form.
fn read_bytes(addr: u32) -> Result<u32, trap::Trap> {
    let mut b = [0u8; 4];
    for (k, x) in b.iter_mut().enumerate() {
        *x = trap::read8(addr + k as u32)?;
    }
    Ok(u32::from_le_bytes(b))
}

fn dump_range(u: &mut Uart, lb: &mut LineBuf, start: u32, len: u32, tot: &mut Totals) {
    u.bytes(lb.range_start(start, len));
    let mut crc = Crc32::new();
    let mut bad = 0u32;
    let mut off = 0u32;
    while off < len {
        let addr = start.wrapping_add(off);
        let n = (len - off).min(LINE_BYTES as u32);
        let mut buf = [0u8; LINE_BYTES];
        let mut fault = None;
        let mut i = 0;
        while i < n {
            // KSEG0 and KSEG1 addresses: the physical address is the low
            // 29 bits.
            let word = if byte_wide((addr + i) & 0x1fff_ffff) {
                read_bytes(addr + i)
            } else {
                trap::read32(addr + i)
            };
            match word {
                Ok(w) => buf[i as usize..i as usize + 4].copy_from_slice(&w.to_le_bytes()),
                Err(t) => {
                    fault = Some(t);
                    break;
                }
            }
            i += 4;
        }
        cp0::set_status(trap::run_status());
        match fault {
            None => {
                crc.update(&buf[..n as usize]);
                u.bytes(lb.data(addr, &buf[..n as usize]));
                tot.bytes += n;
            }
            Some(t) => {
                u.bytes(lb.unreadable(addr, n, t.cause, t.epc));
                bad += n;
            }
        }
        off += n;
        if uart::interrupted() {
            u.bytes(lb.aborted(start.wrapping_add(off)));
            tot.aborted = true;
            break;
        }
    }
    if !tot.aborted {
        u.bytes(lb.range_end(start, len, crc.finish(), bad));
    }
    tot.bad += bad;
}

fn main(args: Args) -> u32 {
    let mut u = Uart;
    let mut ranges = [(0u32, 0u32); MAX_RANGES];
    let mut nr = 0;
    let mut baud = 0u32;
    let mut i = 0;
    while let Some(a) = args.get(i) {
        i += 1;
        if let Some(rate) = a.strip_prefix(b"baud=") {
            let mut v = 0u32;
            for &c in rate {
                if !c.is_ascii_digit() {
                    return usage(&mut u);
                }
                v = v.saturating_mul(10).saturating_add((c - b'0') as u32);
            }
            if !(9600..=3_000_000).contains(&v) {
                return usage(&mut u);
            }
            baud = v;
            continue;
        }
        let mut matched = false;
        for (name, s, l) in PRESETS {
            if a == name || a == b"all" {
                if nr < MAX_RANGES {
                    ranges[nr] = (s, l);
                    nr += 1;
                }
                matched = true;
            }
        }
        if matched {
            continue;
        }
        let (Some(s), Some(l)) = (parse_hex_u32(a), args.get(i).and_then(parse_hex_u32)) else {
            return usage(&mut u);
        };
        i += 1;
        if s & 3 != 0 || l == 0 || l & 3 != 0 || nr == MAX_RANGES {
            u.s("addresses and lengths must be multiples of 4, at most 8 ranges").ln();
            return usage(&mut u);
        }
        ranges[nr] = (s, l);
        nr += 1;
    }
    if nr == 0 {
        return usage(&mut u);
    }

    trap::install();
    let saved = uart::save();
    u.ln();
    let mut clock = cp0::Clock { hz: cp0::DEFAULT_COUNT_HZ };
    if baud != 0 {
        clock.hz = cp0::calibrate(16).unwrap_or(cp0::DEFAULT_COUNT_HZ);
        u.ln();
        u.s("switching the console to ").dec(baud).s(" baud in 2 s").ln();
        clock.delay_us(2_000_000);
        uart::set_baud(baud);
        clock.delay_us(100_000);
    }
    let mut lb = LineBuf::new();
    let mut tot = Totals { bytes: 0, bad: 0, aborted: false };
    for &(s, l) in &ranges[..nr] {
        dump_range(&mut u, &mut lb, s, l, &mut tot);
        if tot.aborted {
            break;
        }
    }
    if baud != 0 {
        uart::flush();
        clock.delay_us(200_000);
        uart::restore(saved);
        clock.delay_us(100_000);
    }
    trap::uninstall();
    u.ln().s("dump: ").dec(tot.bytes).s(" bytes read, ").dec(tot.bad).s(" unreadable");
    if tot.aborted {
        u.s(", interrupted");
    }
    u.ln();
    if tot.aborted { 0xdead_0201 } else { tot.bad }
}

sfu_onboard::bare_main!(main);
