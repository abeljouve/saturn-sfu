//! `isaprobe`: which instructions the CPU executes, in kernel mode.
//!
//! ```text
//! loadx a2020000
//! go a2020000
//! ```
//!
//! Installs its own exception handler (see `bare::trap`), runs each probe of
//! `isa.rs` that is safe in kernel mode, prints one line per probe, then
//! restores the RAM exception vectors and Status and returns to U-Boot with
//! the number of probes that did not behave as on a MIPS32r2 core.
//!
//! Uses 64 bytes of scratch RAM at 0x821f0000 (KSEG0).

#![no_std]
#![no_main]

use sfu_onboard::bare::{Args, SCRATCH_RW, cp0, trap, uart::{self, Uart}};
use sfu_onboard::isa::{self, Arg, Expect, PROBES, Verdict, Where};
use sfu_onboard::out::Out;

fn main(_args: Args) -> u32 {
    let mut u = Uart;
    u.ln().s("isaprobe: instruction support in kernel mode").ln();
    u.s("Status at entry ").x(cp0::status()).ln();
    u.s("installing the trap handler (RAM vectors 0x80000000-0x800001ff saved)").ln();
    trap::install();
    u.s("Status now ").x(trap::run_status()).ln();
    u.s("trap self-test with break; if nothing follows, the RAM vectors are not used: power cycle").ln();
    uart::flush();
    let st = match trap::probe(isa::p_break, [0; 4]) {
        Err(t) => t,
        Ok(_) => {
            u.s("break did not trap, stopping").ln();
            return 0xdead_0100;
        }
    };
    let exl = st.status & 2 != 0;
    u.s("  break: ").s(trap::exc_name(st.exc_code())).s(" cause=").x(st.cause).s(" epc=").x(st.epc);
    u.s(" status in handler=").x(st.status).ln();
    u.s("  exception model: ").s(if exl { "MIPS32 (EXL set on entry)" } else { "R3000 (no EXL)" }).ln();

    let word = SCRATCH_RW as *mut u32;
    let bytes = (SCRATCH_RW + 16) as *mut [u8; 8];
    let mut bad = 0;
    u.ln().s("instruction       ISA              result      value       expected    verdict").ln();
    for p in PROBES.iter() {
        if p.mode == Where::User {
            continue;
        }
        if exl && p.name == "rfe" {
            // On a MIPS32 core the probe would set KSU to user mode.
            u.pad(p.name, 18).pad(p.isa, 17).s("skipped (MIPS32 exception model)").ln();
            continue;
        }
        unsafe {
            word.write_volatile(isa::word_init(p));
            bytes.write_volatile(isa::BYTE_BUF.0);
        }
        let a0 = match p.a0 {
            Arg::Value(v) => v,
            Arg::Word => word as u32,
            Arg::Bytes => bytes as u32,
        };
        let r = trap::probe(p.f, [a0, p.a1, p.a2, p.a3]);
        cp0::set_status(trap::run_status());
        let (trapcode, value) = match r {
            Ok(v) => (None, v),
            Err(t) => (Some(t.exc_code()), 0),
        };
        let v = isa::verdict(p.expect, trapcode, value);
        u.pad(p.name, 18).pad(p.isa, 17);
        match r {
            Ok(_) => {
                u.pad("executed", 12);
            }
            Err(t) => {
                u.pad(trap::exc_name(t.exc_code()), 12);
            }
        }
        u.x(value).s("  ");
        match p.expect {
            Expect::Value(e) => {
                u.x(e);
            }
            Expect::Any => {
                u.pad("(any)", 10);
            }
            Expect::Trap(c) => {
                u.pad(trap::exc_name(c), 10);
            }
        }
        u.s("  ").s(v.text());
        if let Err(t) = r {
            u.s("  epc=").x(t.epc);
            if matches!(t.exc_code(), 2..=5) {
                u.s(" badvaddr=").x(t.badvaddr);
            }
        }
        if p.name == "ll/sc" && r.is_ok() {
            u.s("  (mem ").dec(unsafe { word.read_volatile() }).s(")");
        }
        u.ln();
        if v != Verdict::Ok && v != Verdict::OkAny {
            bad += 1;
        }
    }

    // Timing with Count, from KSEG1 (uncached fetch): only relative.
    u.ln().s("timing, Count ticks per iteration (code runs uncached):").ln();
    for (name, f) in [("nop loop", isa::p_nop_loop as unsafe extern "C" fn(u32, u32, u32, u32) -> u32), ("mflxc0 $8 loop", isa::p_mflxc0_8_loop)] {
        let n = 1000;
        let t0 = cp0::count();
        let r = trap::probe(f, [n, 0, 0, 0]);
        let t1 = cp0::count();
        u.pad(name, 18);
        match r {
            Ok(_) => {
                u.dec(t1.wrapping_sub(t0) / n);
            }
            Err(t) => {
                u.s(trap::exc_name(t.exc_code()));
            }
        }
        u.ln();
    }
    let traps = trap::count();
    trap::uninstall();
    u.ln().s("done: ").dec(traps).s(" exceptions taken, ").dec(bad).s(" probes not OK; vectors and Status restored").ln();
    bad
}

sfu_onboard::bare_main!(main);
