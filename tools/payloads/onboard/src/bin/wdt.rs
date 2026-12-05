//! `wdt`: characterizes the external watchdog on GPIO3.
//!
//! ```text
//! loadx a2040000
//! go a2040000                    read-only report (default)
//! go a2040000 kick <s>           toggle GPIO3 every 50 ms for <s> seconds, then restore it
//! go a2040000 bite reset [<s>]   toggle for 1 s, then hold GPIO3: RESETS THE BOARD
//! go a2040000 float reset [<s>]  toggle for 1 s, then release GPIO3 (input): may reset
//! ```
//!
//! The board has a supervisor whose watchdog input is GPIO3 (bank 0, bit 3).
//! Supervisors of this family disable their watchdog while the input floats
//! and reset the board when a driven input stops changing for about 1.6 s.
//!
//! `bite` and `float` exist to measure that delay and are meant to reset the
//! board: they require the word `reset` on the command line. After the
//! one-second arming phase they print `t=<ms>` every 20 ms; the last value
//! printed before the boot ROM banner is the delay, within 20 ms plus the
//! console latency. If no reset comes within <s> seconds (default 10), GPIO3
//! is restored and the payload returns 0xdead0300.
//!
//! GPIO3 is only driven if pin multiplexing gives it to the GPIO controller
//! (GLOBAL GPIO_MUX_0 bit 3), which the second boot stage sets; the payload
//! never writes the multiplexer.
//!
//! Writes: GPIO bank 0 CFG and OUT, bit 3 only (restored unless the board
//! resets), the saved RAM exception vectors, Status (restored).

#![no_std]
#![no_main]

use sfu_onboard::bare::{Args, cp0, mmio, trap, uart::{self, Uart}};
use sfu_onboard::out::Out;

const GPIO_MUX_0: u32 = 0xbc10_0058;
const RESET1: u32 = 0xbc10_0048;
const WDT: u32 = 0xb222_401c;
const BIT: u32 = 1 << 3;

struct Elapsed {
    last: u32,
    ticks: u64,
    hz: u32,
}

impl Elapsed {
    fn new(hz: u32) -> Self {
        Elapsed { last: cp0::count(), ticks: 0, hz }
    }
    fn ms(&mut self) -> u32 {
        let c = cp0::count();
        self.ticks += c.wrapping_sub(self.last) as u64;
        self.last = c;
        (self.ticks * 1000 / self.hz as u64) as u32
    }
}

fn read(a: u32) -> Option<u32> {
    let r = trap::read32(a).ok();
    cp0::set_status(trap::run_status());
    r
}

fn report(u: &mut Uart) -> bool {
    let show = |u: &mut Uart, name: &str, a: u32| {
        u.s("  ").pad(name, 22).x(a).s("  ");
        match read(a) {
            Some(v) => {
                u.x(v);
            }
            None => {
                u.s("unreadable");
            }
        }
        u.ln();
    };
    u.s("GPIO3 and watchdog registers").ln();
    show(u, "GLOBAL GPIO_MUX_0", GPIO_MUX_0);
    show(u, "GLOBAL RESET1", RESET1);
    show(u, "GPIO0 CFG (1 = input)", mmio::GPIO0_CFG);
    show(u, "GPIO0 OUT", mmio::GPIO0_OUT);
    show(u, "GPIO0 IN", mmio::GPIO0_CFG + 8);
    for (name, off) in [("PER WDT CTRL", 0u32), ("PER WDT LD", 0xc), ("PER WDT CNT", 0x14), ("PER WDT STAT", 0x20)] {
        show(u, name, WDT + off);
    }
    let mux = read(GPIO_MUX_0).unwrap_or(0) & BIT != 0;
    let cfg = read(mmio::GPIO0_CFG).unwrap_or(BIT);
    let out = read(mmio::GPIO0_OUT).unwrap_or(0);
    let inp = read(mmio::GPIO0_CFG + 8).unwrap_or(0);
    u.s("GPIO3: ").s(if mux { "given to the GPIO controller" } else { "NOT given to the GPIO controller" });
    if cfg & BIT != 0 {
        u.s(", input (the watchdog input floats unless driven on the board), level ").dec((inp >> 3) & 1);
    } else {
        u.s(", output, driven ").dec((out >> 3) & 1);
    }
    u.ln();
    let ctrl = read(WDT).unwrap_or(0);
    u.s("internal watchdog: ").s(if ctrl & 1 != 0 { "ENABLED" } else { "disabled" }).s(" (CTRL bit 0)").ln();
    mux
}

fn set_bit(addr: u32, on: bool) {
    let v = mmio::read32(addr);
    mmio::gpio0_write(addr, if on { v | BIT } else { v & !BIT });
}

/// Drives GPIO3 and toggles it every 50 ms for `ms` milliseconds.
fn kick(u: &mut Uart, clock: &cp0::Clock, ms: u32) -> bool {
    set_bit(mmio::GPIO0_OUT, true);
    set_bit(mmio::GPIO0_CFG, false);
    let mut e = Elapsed::new(clock.hz);
    let mut level = true;
    let mut next = 50;
    let mut second = 1000;
    loop {
        let t = e.ms();
        if t >= ms {
            return true;
        }
        if t >= next {
            level = !level;
            set_bit(mmio::GPIO0_OUT, level);
            next += 50;
        }
        if t >= second {
            u.s(".");
            second += 1000;
        }
        if uart::interrupted() {
            return false;
        }
    }
}

fn parse_dec(a: Option<&[u8]>, default: u32) -> u32 {
    let Some(a) = a else { return default };
    let mut v = 0u32;
    for &c in a {
        if !c.is_ascii_digit() {
            return default;
        }
        v = v.saturating_mul(10).saturating_add((c - b'0') as u32);
    }
    v.clamp(1, 600)
}

fn main(args: Args) -> u32 {
    let mut u = Uart;
    u.ln();
    trap::install();
    let mux = report(&mut u);
    let mode = args.get(0).unwrap_or(b"status");
    if mode == b"status" {
        return 0;
    }
    let destructive = mode == b"bite" || mode == b"float";
    if destructive && args.get(1) != Some(b"reset") {
        u.s("'").bytes(mode);
        u.s("' resets the board: confirm with 'go <address> ").bytes(mode);
        u.s(" reset [seconds]'").ln();
        return 0xdead_0301;
    }
    if mode != b"kick" && !destructive {
        u.s("unknown mode; use status, kick <s>, bite reset [<s>] or float reset [<s>]").ln();
        return 0xdead_0302;
    }
    if !mux {
        u.s("GPIO3 is not routed to the GPIO controller: nothing to drive, stopping").ln();
        return 0xdead_0303;
    }
    let cfg0 = mmio::read32(mmio::GPIO0_CFG);
    let out0 = mmio::read32(mmio::GPIO0_OUT);
    let restore = || {
        set_bit(mmio::GPIO0_OUT, out0 & BIT != 0);
        set_bit(mmio::GPIO0_CFG, cfg0 & BIT != 0);
    };
    u.s("calibrating the time base: ");
    let clock = cp0::Clock { hz: cp0::calibrate(64).unwrap_or(cp0::DEFAULT_COUNT_HZ) };
    u.ln().s("Count rate ").dec(clock.hz / 1000).s(" kHz").ln();

    if mode == b"kick" {
        let secs = parse_dec(args.get(1), 10);
        u.s("toggling GPIO3 every 50 ms for ").dec(secs).s(" s (Ctrl-C stops)").ln();
        let done = kick(&mut u, &clock, secs * 1000);
        restore();
        u.ln().s(if done { "no reset while toggling; GPIO3 restored" } else { "interrupted; GPIO3 restored" }).ln();
        return 0;
    }

    let secs = parse_dec(args.get(2), 10);
    u.s("arming: toggling GPIO3 every 50 ms for 1 s").ln();
    if !kick(&mut u, &clock, 1000) {
        restore();
        u.ln().s("interrupted; GPIO3 restored").ln();
        return 0xdead_0304;
    }
    if mode == b"float" {
        set_bit(mmio::GPIO0_CFG, true);
        u.ln().s("GPIO3 released (input) at t=0").ln();
    } else {
        u.ln().s("GPIO3 held at t=0").ln();
    }
    uart::flush();
    let mut e = Elapsed::new(clock.hz);
    let mut next = 0;
    loop {
        let t = e.ms();
        if t >= secs * 1000 {
            break;
        }
        if t >= next {
            u.s("t=").dec(t).ln();
            next += 20;
        }
        if uart::interrupted() {
            break;
        }
    }
    restore();
    u.s("no reset within ").dec(secs).s(" s; GPIO3 restored").ln();
    0xdead_0300
}

sfu_onboard::bare_main!(main);
