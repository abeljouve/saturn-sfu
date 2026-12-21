//! `smpprobe`: what a multiprocessor kernel needs from the second core.
//!
//! ```text
//! loadx a2000000                       (the slot of hello)
//! go a2000000 <step> [options]
//! ```
//!
//! The program runs on the first core, starts the second core itself (stub
//! at its reset vector, entry 7 of its address translation unit, reset bits
//! 19 and 21 of GLOBAL+0x28), gives it commands through a mailbox in DRAM,
//! prints what both cores measured, then puts the second core back in reset
//! and restores what it changed. One step per `go`, so that a hang points at
//! one step; the first core gives up on any command after a time-out.
//!
//! Steps, from the least to the most intrusive:
//!
//! | Step | What |
//! | --- | --- |
//! | `regs` | Read only (apart from the read pulses of the translation unit): reset, strap, interrupt aggregators of both cores, mailbox registers, the eight entries of the translation unit |
//! | `boot` | Starts the second core: identity, Count of both cores side by side, code fetched cached |
//! | `view` | Words of the DRAM, GLOBAL, the clock generator, PER and the SRAM read by both cores and compared; DRAM written by one core and read by the other |
//! | `exc` | Exceptions on the second core: which vector, Cause, EPC, BadVAddr, the KU/IE stack and `rfe` |
//! | `tlb` | TLB of the second core: write, read back, probe, translated load, miss, Mod, ASID, Context; independence from the TLB of the first core |
//! | `timer` | Count and Compare of the second core, its timer interrupt, `wait` |
//! | `cache` | Data and instruction caches across the two cores, Hit operations and CCTL |
//! | `llsc` | `ll`/`sc` on one word from both cores, uncached and cached; what breaks a link |
//! | `sem` | A hardware semaphore: who gets it, release, mutual exclusion |
//! | `ipi` | Interrupts between the cores: mailbox doorbells and the two kinds of software interrupt of GLOBAL; pending bits, interrupt taken, round trip |
//! | `perirq` | A peripheral interrupt (the software interrupt of PER) towards each core |
//!
//! Options: `vec=ddr` (reset vector of the second core in DRAM instead of the
//! SRAM), `ram` (`exc`, `timer`, `ipi`: also with the RAM vectors, Status.BEV
//! clear), `route` (`ipi`: also enable the soft-interrupt aggregators of both
//! cores), `at=<hex>` (`view`: DRAM word of the write test, 2200000 to
//! dffffff, default 6000000), `sem=<dec>` (`sem`: semaphore 1 to 47, default 8),
//! `n=<dec>` (`llsc`, `sem`: iterations per core).
//!
//! Return code: 0 done; 0xdead0500 bad arguments; 0xdead0501 the second core
//! was not in reset; 0xdead0502 it did not start; 0xdead0503 it did not
//! answer a command in time; 0xdead0504 it took an unexpected exception;
//! 0xdead0505 something could not be restored; 0xdead0506 a write outside the
//! list below was attempted (nothing written); 0xdead0507 the second core
//! refused a command; 0xdead0508 the semaphore was not free.
//!
//! Writes: GLOBAL+0x28 bits 19, 21 and 24 only; the address translation unit
//! of the second core (entry 7, the read pulses); the first 0x500 bytes of the
//! on-chip SRAM (saved and restored); the scratch DRAM 0x02100000-0x0211ffff;
//! with `view`, the two DRAM words `at` (saved and restored); the RAM vectors
//! (saved and restored by the runtime); with `sem`, `llsc` and `ipi`, the
//! semaphore words, the mailbox registers, the software interrupt registers
//! and the soft-interrupt aggregators of GLOBAL (enables saved and restored);
//! with `perirq`, the software interrupt and the aggregator pairs of PER
//! (saved and restored); coprocessor 0 of both cores, including TLB entry 63
//! of the first core (restored). Never the flash, the OTP, 0xbc1000fc, the
//! memory controller, nor the DRAM aliases above 0x20000000.

#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

#[path = "smpprobe/asm.rs"]
#[allow(dead_code)]
mod asm;
#[path = "smpprobe/core1.rs"]
mod core1;
#[path = "smpprobe/shared.rs"]
#[allow(dead_code)]
mod shared;

use core::ptr::{read_volatile, write_volatile};

use asm::*;
use sfu_onboard::bare::{Args, mmio, rt, trap, uart::{self, Uart}};
use sfu_onboard::out::Out;
use sfu_payload_common::parse_hex_u32;
use shared::*;

const RC_ARGS: u32 = 0xdead_0500;
const RC_RUNNING: u32 = 0xdead_0501;
const RC_NOSTART: u32 = 0xdead_0502;
const RC_TIMEOUT: u32 = 0xdead_0503;
const RC_PARKED: u32 = 0xdead_0504;
const RC_RESTORE: u32 = 0xdead_0505;
const RC_REFUSED: u32 = 0xdead_0506;
const RC_CORE1: u32 = 0xdead_0507;
const RC_SEM: u32 = 0xdead_0508;

/// Stack pointer of the caller.
pub fn sp() -> u32 {
    let v: u32;
    unsafe { core::arch::asm!("addu {0}, $29, $0", out(reg) v, options(nomem, nostack)) };
    v
}

/// The console, with every output function out of line: chained calls on
/// `Uart` are inlined at each use and the program would not fit its slot.
struct P;

impl Out for P {
    #[inline(never)]
    fn bytes(&mut self, b: &[u8]) {
        Uart.bytes(b)
    }

    #[inline(never)]
    fn s(&mut self, s: &str) -> &mut Self {
        Uart.bytes(s.as_bytes());
        self
    }

    #[inline(never)]
    fn hex(&mut self, v: u32) -> &mut Self {
        Uart.hexn(v, 8);
        self
    }

    #[inline(never)]
    fn hexn(&mut self, v: u32, digits: u32) -> &mut Self {
        Uart.hexn(v, digits);
        self
    }

    #[inline(never)]
    fn x(&mut self, v: u32) -> &mut Self {
        Uart.x(v);
        self
    }

    #[inline(never)]
    fn dec(&mut self, v: u32) -> &mut Self {
        Uart.dec64(v as u64);
        self
    }

    #[inline(never)]
    fn pad(&mut self, s: &str, width: usize) -> &mut Self {
        Uart.pad(s, width);
        self
    }

    #[inline(never)]
    fn ln(&mut self) -> &mut Self {
        Uart.nl();
        self
    }
}

// ---------------------------------------------------------------------------
// State of the first core, for the restore.

const SRAM_WORDS: usize = (SRAM_SPAN / 4) as usize;
const MAX_SAVED: usize = 24;

struct State {
    started: bool,
    atu_open: bool,
    atu_was_reset: bool,
    atu_en: u32,
    e7: [u32; 3],
    e7_saved: bool,
    sram: [u32; SRAM_WORDS],
    sram_saved: bool,
    regs: [(u32, u32); MAX_SAVED],
    nregs: usize,
    at: u32,
    at_words: [u32; 2],
    at_dirty: bool,
    per: bool,
    seq: u32,
    /// `attr=`, `aru=`, `awu=`: the attributes, and what to put back.
    ace: Option<[u32; 3]>,
    ace0_en: u32,
    ace0_set: bool,
    ace1_set: bool,
}

static mut ST: State = State {
    started: false,
    atu_open: false,
    atu_was_reset: false,
    atu_en: 0,
    e7: [0; 3],
    e7_saved: false,
    sram: [0; SRAM_WORDS],
    sram_saved: false,
    regs: [(0, 0); MAX_SAVED],
    nregs: 0,
    at: 0,
    at_words: [0; 2],
    at_dirty: false,
    per: false,
    seq: 0,
    ace: None,
    ace0_en: 0,
    ace0_set: false,
    ace1_set: false,
};

fn st() -> &'static mut State {
    unsafe { &mut *(&raw mut ST) }
}

#[inline(always)]
fn rd(a: u32) -> u32 {
    unsafe { read_volatile(a as usize as *const u32) }
}

/// Registers the first core may write in the interrupt tests.
const W0_REGS: [u32; 15] = [
    IPC0_BELL, IPC0_STAT, IPC0_EN, IPC1_EN, IPC1_STAT, SW_INT0, SW_INT1, SW_EXT0, SW_EXT1, IPC_SOFT0, IPC_SOFT1,
    IPC_SOFT_EN0, IPC_SOFT_EN1, SYSTEM_INT0, SYSTEM_INT1,
];
/// And in `perirq` only.
const PER_REGS: [u32; 5] = [PER_SWI, PER_ICTL0, PER_ICTL0 + 4, PER_ICTL1, PER_ICTL1 + 4];

fn writable0(a: u32, v: u32) -> bool {
    if a & 3 != 0 {
        return false;
    }
    if a == BLOCK_RESET {
        return (v ^ rd(BLOCK_RESET)) & !(CORE1_RESET | ATU1_RESET) == 0;
    }
    if (ATU1..ATU1 + 0x10).contains(&a) || (SRAM..SRAM + SRAM_SPAN).contains(&a) || in_scratch(a) {
        return true;
    }
    // Read through a raw pointer: callers may hold the state.
    let (at, per, ace) = unsafe { ((*(&raw const ST)).at, (*(&raw const ST)).per, (*(&raw const ST)).ace.is_some()) };
    if ace && (a == ATU0 || (ATU0 + 4..=ATU0 + ATU_AWUSER).contains(&a) || (ATU1 + ATU_ATTR..=ATU1 + ATU_AWUSER).contains(&a)) {
        return ace_write_ok(a, v);
    }
    let p = a & 0x1fff_ffff;
    if at != 0 && (0xa000_0000..0xb000_0000).contains(&a) && (p == at || p == at + 4) {
        return true;
    }
    if (SEM..SEM + 4 * SEM_COUNT).contains(&a) {
        return v == SEM_RELEASE;
    }
    W0_REGS.contains(&a) || (per && PER_REGS.contains(&a))
}

/// The only store of the first core outside DRAM it owns and the vectors.
#[inline(never)]
fn w(a: u32, v: u32) {
    if !writable0(a, v) {
        refused(a);
    }
    unsafe { write_volatile(a as usize as *mut u32, v) }
}

static mut STOPPING: bool = false;

#[cold]
fn refused(a: u32) -> ! {
    P.ln().s("refused write to ").x(a).ln();
    let again = unsafe { core::mem::replace(&mut *(&raw mut STOPPING), true) };
    if !again {
        stop_core1(&mut P);
    }
    rt::abort(RC_REFUSED)
}

/// Saves a register once, to be written back by [`stop_core1`].
fn save_reg(a: u32) {
    let s = st();
    if s.regs[..s.nregs].iter().any(|r| r.0 == a) || s.nregs == MAX_SAVED {
        return;
    }
    s.regs[s.nregs] = (a, rd(a));
    s.nregs += 1;
}

fn restore_regs() {
    let s = st();
    while s.nregs > 0 {
        s.nregs -= 1;
        let (a, v) = s.regs[s.nregs];
        w(a, v);
    }
}

// ---------------------------------------------------------------------------
// Address translation unit of the second core.

fn atu_open() {
    let s = st();
    if s.atu_open {
        return;
    }
    let br = rd(BLOCK_RESET);
    s.atu_was_reset = br & ATU1_RESET != 0;
    if s.atu_was_reset {
        w(BLOCK_RESET, br & !ATU1_RESET);
    }
    s.atu_open = true;
    s.atu_en = rd(ATU1) & 0xff;
}

fn atu_read(n: u32) -> [u32; 3] {
    w(ATU1, 0x4000_0000 | (n << 24) | st().atu_en);
    [rd(ATU_CMP) & 0xffff, rd(ATU_MASK) & 0xffff, rd(ATU_OUT) & 0xffff]
}

fn atu_write(n: u32, e: [u32; 3]) {
    w(ATU_CMP, e[0]);
    w(ATU_MASK, e[1]);
    w(ATU_OUT, e[2]);
    w(ATU1, 0x8000_0000 | (n << 24) | st().atu_en);
}

// ---------------------------------------------------------------------------
// `attr=`, `aru=`, `awu=`: bus attributes on an identity window over the scratch DRAM.

/// The command word of the first core's unit may change the enable bit of
/// `ACE_ENTRY0` only, and select that entry only.
fn ace_write_ok(a: u32, v: u32) -> bool {
    if a != ATU0 {
        return true;
    }
    let en = unsafe { (*(&raw const ST)).ace0_en };
    let idx = (v >> 24) & 0x3f;
    let mask = v & 0xff;
    (v & 0x00ff_ff00) == 0 && idx == ACE_ENTRY0 && (mask & !(1 << ACE_ENTRY0)) == (en & !(1 << ACE_ENTRY0))
}

/// Reads entry `n` of the unit at `base`: compare, mask, output, attributes.
fn atu_read6(base: u32, en: u32, n: u32) -> [u32; 6] {
    w(base, 0x4000_0000 | (n << 24) | en);
    let mut e = [0u32; 6];
    for (i, v) in e.iter_mut().enumerate() {
        *v = rd(base + 4 + 4 * i as u32);
    }
    for v in e.iter_mut().take(3) {
        *v &= 0xffff;
    }
    e
}

fn atu_write6(base: u32, en: u32, n: u32, e: [u32; 6]) {
    for (i, v) in e.iter().enumerate() {
        w(base + 4 + 4 * i as u32, *v);
    }
    w(base, 0x8000_0000 | (n << 24) | en);
}

fn ace_entry(a: [u32; 3]) -> [u32; 6] {
    [ACE_WINDOW[0], ACE_WINDOW[1], ACE_WINDOW[2], a[0], a[1], a[2]]
}

/// Sets the window in both units before the second core is released.
fn ace_apply(u: &mut P, a: [u32; 3]) -> Result<(), u32> {
    let s = st();
    let en0 = rd(ATU0) & 0xff;
    s.ace0_en = en0;
    if en0 & (1 << ACE_ENTRY0) != 0 || s.atu_en & (1 << ACE_ENTRY1) != 0 {
        u.s("ace: entry already in use (first core ").hexn(en0, 2).s(", second ").hexn(s.atu_en, 2).s("): nothing done").ln();
        return Err(RC_NOSTART);
    }
    let want = ace_entry(a);
    s.ace1_set = true;
    atu_write6(ATU1, s.atu_en | (1 << ACE_ENTRY1), ACE_ENTRY1, want);
    s.atu_en |= 1 << ACE_ENTRY1;
    let got1 = atu_read6(ATU1, s.atu_en, ACE_ENTRY1);
    s.ace0_set = true;
    atu_write6(ATU0, en0 | (1 << ACE_ENTRY0), ACE_ENTRY0, want);
    let got0 = atu_read6(ATU0, en0 | (1 << ACE_ENTRY0), ACE_ENTRY0);
    u.s("ace: window ").hexn(want[0], 4).s("/").hexn(want[1], 4).s(" -> ").hexn(want[2], 4);
    u.s(", attributes ").x(a[0]).s(" ").x(a[1]).s(" ").x(a[2]).ln();
    u.s("  read back, first core entry 5: ");
    for v in got0 {
        u.x(v).s(" ");
    }
    u.s(", second core entry 6: ");
    for v in got1 {
        u.x(v).s(" ");
    }
    u.s(", enable masks ").hexn(rd(ATU0) & 0xff, 2).s(" ").hexn(rd(ATU1) & 0xff, 2).ln();
    if got0[..3] != want[..3] || got1[..3] != want[..3] {
        u.s("ace: window not read back: core not released").ln();
        return Err(RC_NOSTART);
    }
    Ok(())
}

/// Takes both entries away again, attributes cleared. Idempotent.
fn ace_restore() -> bool {
    let s = st();
    let mut ok = true;
    if s.ace0_set {
        // The data cache of the first core may hold lines read through the
        // window: write them back before the attributes go.
        for i in 0..(SCR_SIZE / 32) {
            unsafe { cache_wbinv_d(0x8000_0000 | (SCR_PHYS + 32 * i)) };
        }
        atu_write6(ATU0, s.ace0_en & !(1 << ACE_ENTRY0), ACE_ENTRY0, [0; 6]);
        ok &= atu_read6(ATU0, s.ace0_en & !(1 << ACE_ENTRY0), ACE_ENTRY0) == [0; 6];
        ok &= rd(ATU0) & 0xff == s.ace0_en;
        s.ace0_set = false;
    }
    if s.ace1_set {
        s.atu_en &= !(1 << ACE_ENTRY1);
        atu_write6(ATU1, s.atu_en, ACE_ENTRY1, [0; 6]);
        ok &= atu_read6(ATU1, s.atu_en, ACE_ENTRY1) == [0; 6];
        s.ace1_set = false;
    }
    ok
}

// ---------------------------------------------------------------------------
// Starting and stopping the second core.

fn mbr(i: u32) -> u32 {
    rd(MB + 4 * i)
}

fn mbw(i: u32, v: u32) {
    w(MB + 4 * i, v)
}

#[inline(never)]
fn r(i: u32) -> u32 {
    mbr(MB_R + i)
}

fn stub_base(ddr: bool) -> u32 {
    if ddr { DDR_VECTOR } else { SRAM }
}

fn start_core1(u: &mut P, ddr: bool) -> Result<(), u32> {
    let br = rd(BLOCK_RESET);
    u.s("GLOBAL+0x28 ").x(br).s(", strap ").x(rd(STRAP)).ln();
    if br & CORE1_RESET != CORE1_RESET {
        u.s("the second core is not in reset (bits 19 and 21): nothing done").ln();
        return Err(RC_RUNNING);
    }
    atu_open();
    let s = st();
    s.e7 = atu_read(7);
    s.e7_saved = true;
    u.s("entry 7 found ").hexn(s.e7[0], 4).s("/").hexn(s.e7[1], 4).s(" -> ").hexn(s.e7[2], 4);
    u.s(", enable mask ").hexn(s.atu_en, 2).ln();

    let base = stub_base(ddr);
    if !ddr {
        for i in 0..SRAM_WORDS {
            s.sram[i] = rd(SRAM + 4 * i as u32);
        }
        s.sram_saved = true;
    }
    let (from, to) = (addr(c1_stub), addr(c1_stub_end));
    let mut a = from;
    while a < to {
        w(base + (a - from), rd(a));
        a += 4;
    }
    let mut o = to - from;
    while o < SRAM_SPAN {
        w(base + o, 0);
        o += 4;
    }
    w(base + P_HANDLER, addr(c1_exc));
    w(base + P_SP, STACK1_TOP);
    w(base + P_ARG, MB);
    w(base + P_ENTRY, addr(c1_start));
    for i in 0..(MB_R + MB_RN) {
        mbw(i, 0);
    }
    for i in 0..(X_LOG / 4 + 8 * X_ENTRIES) {
        w(EXC + 4 * i, 0);
    }
    mbw(MB_AT, st().at);

    let out = if ddr { SCR_PHYS >> 16 } else { 0x4000 };
    atu_write(7, [0x1fc0, 0xfff0, out]);
    let e = atu_read(7);
    if e != [0x1fc0, 0xfff0, out] {
        u.s("entry 7 reads back ").hexn(e[0], 4).s("/").hexn(e[1], 4).s(" -> ").hexn(e[2], 4).s(": core not released").ln();
        return Err(RC_NOSTART);
    }
    u.s("entry 7 set 1fc0/fff0 -> ").hexn(out, 4).s(if ddr { " (DRAM " } else { " (SRAM " }).x(base & 0x1fff_ffff).s(")").ln();
    if let Some(a) = st().ace {
        ace_apply(u, a)?;
    }

    let t0 = count();
    w(BLOCK_RESET, rd(BLOCK_RESET) & !CORE1_RESET);
    st().started = true;
    let ok = wait_ticks(200 * TICKS_PER_MS, || mbr(MB_MAGIC) == CORE1_MAGIC);
    let dt = count().wrapping_sub(t0);
    let rep = base + P_REPORT;
    u.s("stub: ").x(rd(rep)).s(" PRId ").x(rd(rep + 4)).s(" Status ").x(rd(rep + 8)).s(" Cause ").x(rd(rep + 12));
    u.s(" Count ").x(rd(rep + 16)).s(" (found at reset)").ln();
    if !ok {
        u.s("the second core did not reach its program in 200 ms").ln();
        exc_report(u);
        return Err(RC_NOSTART);
    }
    u.s("program reached in ").dec(dt).s(" ticks of the first core; PRId ").x(mbr(MB_BOOT)).s(" Status ").x(mbr(MB_BOOT + 1));
    u.s(" Cause ").x(mbr(MB_BOOT + 2)).s(" Count ").x(mbr(MB_BOOT + 3)).ln();
    u.s("  CCTL ").x(mbr(MB_BOOT + 4)).s(" ESTATUS ").x(mbr(MB_BOOT + 5)).s(" ECAUSE ").x(mbr(MB_BOOT + 6));
    u.s(" INTVEC ").x(mbr(MB_BOOT + 7)).s(" Compare ").x(mbr(MB_BOOT + 8)).s(" Config ").x(mbr(MB_BOOT + 9));
    u.s(" Random ").x(mbr(MB_BOOT + 10)).s(" sp ").x(mbr(MB_BOOT + 11)).ln();
    Ok(())
}

/// Puts the second core back in reset and restores everything. Idempotent.
fn stop_core1(u: &mut P) -> bool {
    let mut ok = true;
    let s = st();
    let br = rd(BLOCK_RESET);
    if br & CORE1_RESET != CORE1_RESET {
        w(BLOCK_RESET, br | CORE1_RESET);
    }
    let was = s.started;
    s.started = false;
    restore_regs();
    if s.at_dirty {
        w(uncached(s.at), s.at_words[0]);
        w(uncached(s.at + 4), s.at_words[1]);
        s.at_dirty = false;
        ok &= rd(uncached(s.at)) == s.at_words[0] && rd(uncached(s.at + 4)) == s.at_words[1];
    }
    ok &= ace_restore();
    if s.e7_saved {
        atu_write(7, s.e7);
        ok &= atu_read(7) == s.e7;
        s.e7_saved = false;
    }
    if s.atu_open {
        if s.atu_was_reset {
            w(BLOCK_RESET, rd(BLOCK_RESET) | ATU1_RESET);
        }
        s.atu_open = false;
    }
    if s.sram_saved {
        for i in 0..SRAM_WORDS {
            w(SRAM + 4 * i as u32, s.sram[i]);
        }
        for i in 0..SRAM_WORDS {
            ok &= rd(SRAM + 4 * i as u32) == s.sram[i];
        }
        s.sram_saved = false;
    }
    let br = rd(BLOCK_RESET);
    ok &= br & CORE1_RESET == CORE1_RESET;
    if was || !ok {
        u.s("second core back in reset: GLOBAL+0x28 ").x(br).s(if ok { ", everything restored" } else { ", RESTORE FAILED" }).ln();
    }
    ok
}

/// Busy-waits until `f()` or `ticks` of Count; true if `f()` held.
fn wait_ticks(ticks: u32, mut f: impl FnMut() -> bool) -> bool {
    let mut last = count();
    let mut el: u64 = 0;
    loop {
        if f() {
            return true;
        }
        let n = count();
        el += n.wrapping_sub(last) as u64;
        last = n;
        if el > ticks as u64 {
            return false;
        }
    }
}

fn delay_ms(ms: u32) {
    for _ in 0..ms {
        wait_ticks(TICKS_PER_MS, || false);
    }
}

// ---------------------------------------------------------------------------
// Commands.

#[derive(Clone, Copy)]
enum Fail {
    Timeout,
    Parked,
    Refused(u32),
}

#[inline(never)]
fn issue(op: u32, a: [u32; 4]) {
    for (i, v) in a.iter().enumerate() {
        mbw(MB_ARG + i as u32, *v);
    }
    let s = st();
    s.seq = (s.seq + 1) & 0xffff;
    if s.seq == 0 {
        s.seq = 1;
    }
    mbw(MB_CMD, (s.seq << 16) | op);
}

#[inline(never)]
fn wait_ack(ms: u32) -> Result<(), Fail> {
    let seq = st().seq;
    let ok = wait_ticks(ms * TICKS_PER_MS, || mbr(MB_ACK) == seq || rd(EXC + X_PARK) == PARK_MAGIC || mbr(MB_PHASE) == 0xdead);
    if rd(EXC + X_PARK) == PARK_MAGIC {
        return Err(Fail::Parked);
    }
    if !ok {
        return Err(Fail::Timeout);
    }
    match mbr(MB_ERR) {
        E_OK => Ok(()),
        e => Err(Fail::Refused(e)),
    }
}

#[inline(never)]
fn cmd(op: u32, a: [u32; 4]) -> Result<(), Fail> {
    issue(op, a);
    wait_ack(2000)
}

fn exc_report(u: &mut P) {
    let n = rd(EXC + X_COUNT);
    u.s("  exceptions taken by the second core: ").dec(n);
    if rd(EXC + X_PARK) == PARK_MAGIC {
        u.s(", PARKED (unexpected)");
    }
    u.ln();
    if n > 0 {
        let k = (n - 1) & (X_ENTRIES - 1);
        let e = EXC + X_LOG + 32 * k;
        u.s("  last: vector ").s(vector_name(rd(e))).s(" Cause ").x(rd(e + 4)).s(" (").s(trap::exc_name((rd(e + 4) >> 2) & 31));
        u.s(") EPC ").x(rd(e + 8)).s(" BadVAddr ").x(rd(e + 12)).s(" Status ").x(rd(e + 16)).ln();
    }
}

fn fail(u: &mut P, what: &str, f: Fail) -> u32 {
    u.s(what).s(": ");
    let rc = match f {
        Fail::Timeout => {
            u.s("no answer from the second core (phase ").x(mbr(MB_PHASE)).s(")").ln();
            RC_TIMEOUT
        }
        Fail::Parked => {
            u.s("the second core took an unexpected exception and stopped").ln();
            RC_PARKED
        }
        Fail::Refused(e) => {
            u.s("the second core answered error ").x(e).s(" (").x(r(MB_RN - 1)).s(")").ln();
            RC_CORE1
        }
    };
    exc_report(u);
    rc
}

macro_rules! try_cmd {
    ($u:expr, $what:expr, $e:expr) => {
        if let Err(f) = $e {
            return fail($u, $what, f);
        }
    };
}

fn vector_name(v: u32) -> &'static str {
    match v {
        V_BEV_UTLB => "bev-utlb (0xbfc00100)",
        V_BEV_GEN => "bev-general (0xbfc00180)",
        V_RAM_UTLB => "ram-utlb (0x80000000)",
        V_RAM_GEN => "ram-general (0x80000080)",
        0x10..=0x17 => "lexra-vectored (INTVEC)",
        5 | 6 => "ram-0x100/0x180 (MIPS32 model)",
        _ => "?",
    }
}

fn last_entry() -> [u32; 8] {
    let mut e = [0; 8];
    for i in 0..8 {
        e[i] = r(8 + i as u32);
    }
    e
}

// ---------------------------------------------------------------------------
// Steps.

fn reg_line(u: &mut P, name: &str, a: u32) {
    u.s("  ").pad(name, 30).x(a & 0x1fff_ffff).s("  ").x(rd(a)).ln();
}

/// Status and enable pairs of the aggregators: (name, first core, second core).
const AGGREGATORS: [(&str, u32, u32); 7] = [
    ("SYSTEM_INTERRUPT", 0x70, 0xa4),
    ("CPU_IPC_SOFT_INTERRUPT", 0x7c, 0xb0),
    ("CPU_LSOSSPFBM_INTERRUPT", 0x84, 0xb8),
    ("LDMA_INTERRUPT", 0x8c, 0xc0),
    ("CPU_QM_INTERRUPT", 0x94, 0xc8),
    ("NETWORK_ENGINE_INTERRUPT", 0x9c, 0xd0),
    ("TAROKO_INT", 0xd8, 0xd8),
];

fn step_regs(u: &mut P) -> u32 {
    reg_line(u, "BLOCK_RESET", BLOCK_RESET);
    reg_line(u, "STRAP", STRAP);
    reg_line(u, "TAROKO_STATE", TAROKO_STATE);
    reg_line(u, "TAROKO_INT", TAROKO_INT);
    reg_line(u, "TAROKO_INTENABLE", TAROKO_INTEN);
    reg_line(u, "OPT_INTERRUPT", GLOBAL + 0x18);
    reg_line(u, "OPT_INTENABLE", GLOBAL + 0x1c);
    reg_line(u, "MISC_INTERRUPT", GLOBAL + 0xe0);
    reg_line(u, "MISC_INTENABLE", GLOBAL + 0xe4);
    reg_line(u, "SW_INTERRUPT_0", SW_INT0);
    reg_line(u, "SW_INTERRUPT_1", SW_INT1);
    reg_line(u, "SW_INTERRUPT_EXT_0", SW_EXT0);
    reg_line(u, "SW_INTERRUPT_EXT_1", SW_EXT1);
    u.s("  aggregator                    first core: status enable   second core: status enable").ln();
    for (name, a0, a1) in AGGREGATORS {
        if a0 == a1 {
            continue;
        }
        u.s("  ").pad(name, 30).hex(rd(GLOBAL + a0)).s(" ").hex(rd(GLOBAL + a0 + 4)).s("              ");
        u.hex(rd(GLOBAL + a1)).s(" ").hex(rd(GLOBAL + a1 + 4)).ln();
    }
    u.s("  ").pad("PER interrupt pair", 30).hex(rd(PER_ICTL0)).s(" ").hex(rd(PER_ICTL0 + 4)).s("              ");
    u.hex(rd(PER_ICTL1)).s(" ").hex(rd(PER_ICTL1 + 4)).ln();
    reg_line(u, "PER software interrupt", PER_SWI);
    reg_line(u, "mailbox CPU 1 status", IPC0_STAT);
    reg_line(u, "mailbox CPU 1 enable", IPC0_EN);
    reg_line(u, "mailbox CPU 2 status", IPC1_STAT);
    reg_line(u, "mailbox CPU 2 enable", IPC1_EN);
    u.s("first core: Status ").x(status()).s(" Cause ").x(cause()).s(" ESTATUS ").x(unsafe { lx_estatus() });
    u.s(" ECAUSE ").x(unsafe { lx_ecause() }).s(" INTVEC ").x(unsafe { lx_intvec() }).ln();
    u.s("  PRId ").x(prid()).s(" Compare ").x(compare()).s(" Context ").x(context()).s(" CCTL ").x(cctl()).ln();
    atu_open();
    u.s("address translation unit of the second core, enable mask ").hexn(st().atu_en, 2).ln();
    for n in 0..8 {
        let e = atu_read(n);
        u.s("  entry ").dec(n).s(": ").hexn(e[0], 4).s("/").hexn(e[1], 4).s(" -> ").hexn(e[2], 4);
        u.s(if st().atu_en & (1 << n) != 0 { "  enabled" } else { "" }).ln();
    }
    0
}

/// Count of the second core against the first: three pings 100 ms apart.
fn count_sync(u: &mut P) -> Result<(), Fail> {
    let mut mids = [0u32; 3];
    let mut c1s = [0u32; 3];
    for k in 0..3 {
        let t0 = count();
        cmd(C_COUNT, [0; 4])?;
        let t1 = count();
        let mid = t0.wrapping_add(t1.wrapping_sub(t0) / 2);
        mids[k] = mid;
        c1s[k] = r(0);
        u.s("  ping ").dec(k as u32).s(": second core ").x(r(0)).s(", first core ").x(mid);
        u.s(" +/- ").dec(t1.wrapping_sub(t0) / 2).s(", offset ").x(r(0).wrapping_sub(mid)).ln();
        if k < 2 {
            delay_ms(100);
        }
    }
    let d0 = mids[2].wrapping_sub(mids[0]);
    let d1 = c1s[2].wrapping_sub(c1s[0]);
    let diff = d1.wrapping_sub(d0) as i32;
    u.s("  over ").dec(d0).s(" ticks of the first core, the second counted ").dec(d1).s(" (difference ");
    if diff < 0 {
        u.s("-").dec(diff.unsigned_abs());
    } else {
        u.dec(diff as u32);
    }
    u.s(")").ln();
    Ok(())
}

fn step_boot(u: &mut P) -> u32 {
    try_cmd!(u, "hello", cmd(C_HELLO, [0; 4]));
    u.s("second core: PRId ").x(r(0)).s(" Status ").x(r(1)).s(" Cause ").x(r(2)).s(" Count ").x(r(3));
    u.s(" Compare ").x(r(4)).ln();
    u.s("  CCTL ").x(r(5)).s(" ESTATUS ").x(r(6)).s(" ECAUSE ").x(r(7)).s(" INTVEC ").x(r(8)).s(" Config ").x(r(9));
    u.s(" Random ").x(r(10)).s(" Context ").x(r(11)).ln();
    u.s("Count of both cores:").ln();
    try_cmd!(u, "count", count_sync(u));
    try_cmd!(u, "cached call", cmd(C_CACHED, [0; 4]));
    u.s("call through KSEG0 (instruction cache): returned ").x(r(0)).s(" in ").dec(r(1)).s(" ticks, again ");
    u.x(r(2)).s(" in ").dec(r(3)).s(" ticks").ln();
    0
}

const VIEW_REGS: [(u32, &str); 11] = [
    (GLOBAL, "GLOBAL JTAG_ID"),
    (STRAP, "GLOBAL STRAP"),
    (BLOCK_RESET, "GLOBAL BLOCK_RESET"),
    (GLOBAL + 0x48, "GLOBAL GLOBAL_CONFIG"),
    (GLOBAL + 0x58, "GLOBAL GPIO_MUX_0"),
    (0xbc10_9008, "CLKGEN CPLL"),
    (0xbc10_9028, "CLKGEN CPU0_FREQ_CONF"),
    (0xb222_4148, "PER UART0 CFG"),
    (PER_ICTL0 + 4, "PER interrupt mask 0"),
    (0xb800_0040, "SRAM +0x40"),
    (RESET_VECTOR, "reset vector 0x1fc00000"),
];

fn step_view(u: &mut P) -> u32 {
    // The list: 16 points of the DRAM, 4 words each, then the registers.
    let mut n = 0;
    for k in 0..16u32 {
        for j in 0..4 {
            w(LIST + 4 * n, 0xa000_0000 | (k << 24) | 0x40 | (4 * j));
            n += 1;
        }
    }
    for (a, _) in VIEW_REGS {
        w(LIST + 4 * n, a);
        n += 1;
    }
    let mut mine = [0u32; 64 + VIEW_REGS.len()];
    for i in 0..n {
        mine[i as usize] = rd(rd(LIST + 4 * i));
    }
    try_cmd!(u, "read list", cmd(C_READ, [LIST, n, 0, 0]));
    let mut same = 0;
    let mut uniform = 0;
    u.s("DRAM, 16 points, 4 words each (first core = second core?):").ln();
    for k in 0..16u32 {
        let mut eq = true;
        let w0 = mine[4 * k as usize];
        let mut all_eq = true;
        for j in 0..4 {
            let i = (4 * k + j) as usize;
            eq &= mine[i] == rd(LIST_OUT + 4 * i as u32);
            all_eq &= mine[i] == w0;
        }
        if all_eq {
            uniform += 1;
        }
        if eq {
            same += 1;
        }
        u.s("  ").x((k << 24) | 0x40).s("  ").hex(mine[4 * k as usize]).s(" ").hex(mine[4 * k as usize + 1]);
        u.s(if eq { "  same" } else { "  DIFFERENT: " });
        if !eq {
            u.hex(rd(LIST_OUT + 16 * k)).s(" ").hex(rd(LIST_OUT + 16 * k + 4));
        }
        u.s(if all_eq { " (uniform words)" } else { "" }).ln();
    }
    u.s("  ").dec(same).s(" of 16 points the same, ").dec(uniform).s(" uniform").ln();
    u.s("registers and SRAM:").ln();
    for (i, (a, name)) in VIEW_REGS.iter().enumerate() {
        let k = 64 + i;
        let theirs = rd(LIST_OUT + 4 * k as u32);
        u.s("  ").pad(name, 26).x(*a & 0x1fff_ffff).s("  first ").hex(mine[k]).s("  second ").hex(theirs);
        u.s(if mine[k] == theirs { "  same" } else { "  different" }).ln();
    }

    // Write test: one word of the scratch area and the two `at` words.
    let s = st();
    let at = s.at;
    s.at_words = [rd(uncached(at)), rd(uncached(at + 4))];
    s.at_dirty = true;
    let p = [0x5aa5_0001u32, 0x5aa5_0002, 0xa55a_0003, 0xa55a_0004];
    w(WORDS, p[0]);
    w(uncached(at), p[1]);
    w(LIST, WORDS);
    w(LIST + 4, uncached(at));
    try_cmd!(u, "read back", cmd(C_READ, [LIST, 2, 0, 0]));
    let (a0, a1) = (rd(LIST_OUT), rd(LIST_OUT + 4));
    try_cmd!(u, "write", cmd(C_WRITE, [WORDS + 4, p[2], 0, 0]));
    try_cmd!(u, "write", cmd(C_WRITE, [uncached(at + 4), p[3], 0, 0]));
    let (b0, b1) = (rd(WORDS + 4), rd(uncached(at + 4)));
    u.s("first core writes, second reads: ").x(WORDS & 0x1fff_ffff).s(if a0 == p[0] { " same" } else { " DIFFERENT" });
    u.s(", ").x(at).s(if a1 == p[1] { " same" } else { " DIFFERENT" }).ln();
    u.s("second core writes, first reads: ").x((WORDS + 4) & 0x1fff_ffff).s(if b0 == p[2] { " same" } else { " DIFFERENT" });
    u.s(", ").x(at + 4).s(if b1 == p[3] { " same" } else { " DIFFERENT" }).ln();
    0
}

fn exc_line(u: &mut P, name: &str, want_code: u32, want_epc: u32, want_vec: u32) -> bool {
    let n = r(0);
    let e = last_entry();
    let code = (e[1] >> 2) & 31;
    let ok = n == 1 && code == want_code && e[2] == want_epc && e[0] == want_vec;
    u.s("  ").pad(name, 22).s("taken ").dec(n);
    if n > 0 {
        u.s(", ").s(vector_name(e[0])).s(", ").s(trap::exc_name(code)).s(" Cause ").x(e[1]).s(" EPC ").x(e[2]);
        u.s(if e[2] == want_epc { " (=)" } else { " (expected " });
        if e[2] != want_epc {
            u.x(want_epc).s(")");
        }
        u.s(" BadVAddr ").x(e[3]).s(" Status ").x(e[4]);
    }
    u.s(if ok { "  ok" } else { "  UNEXPECTED" }).ln();
    ok
}

fn exc_round(u: &mut P, general: u32, utlb: u32, all: bool) -> Result<u32, Fail> {
    let mut bad = 0;
    cmd(C_EXC, [X_BREAK, 0, 0, 0])?;
    bad += !exc_line(u, "break", 9, addr(x_break_at), general) as u32;
    if all {
        cmd(C_EXC, [X_SYSCALL, 0, 0, 0])?;
        bad += !exc_line(u, "syscall", 8, addr(x_syscall_at), general) as u32;
    }
    cmd(C_EXC, [X_ADEL, WORDS, 0, 0])?;
    bad += !exc_line(u, "misaligned load", 4, addr(x_adel_at), general) as u32;
    if r(11) != WORDS + 1 {
        u.s("    BadVAddr expected ").x(WORDS + 1).ln();
    }
    if all {
        cmd(C_EXC, [X_RI, 0, 0, 0])?;
        bad += !exc_line(u, "mul (reserved)", 10, addr(x_ri_at), general) as u32;
        cmd(C_EXC, [X_CPU, 0, 0, 0])?;
        bad += !exc_line(u, "cfc1 (coprocessor 1)", 11, addr(x_cpu_at), general) as u32;
    }
    cmd(C_EXC, [X_TLBL, 0x7ff0_0000, 0, 0])?;
    bad += !exc_line(u, "load at 0x7ff00000", 2, addr(x_load_at), utlb) as u32;
    Ok(bad)
}

fn step_exc(u: &mut P, ram: bool) -> u32 {
    try_cmd!(u, "TLB flush", cmd(C_TLB, [T_FLUSH, 0, 0, 0]));
    u.s("Status.BEV set: vectors in the reset vector window").ln();
    let mut bad = match exc_round(u, V_BEV_GEN, V_BEV_UTLB, true) {
        Ok(b) => b,
        Err(f) => return fail(u, "exception test", f),
    };
    try_cmd!(u, "break with IEc", cmd(C_EXC, [X_BREAK_IE, 0, 0, 0]));
    let e = last_entry();
    u.s("  KU/IE stack: Status before 0x..01, in the handler ").x(e[4]).s(", after rfe ").x(r(1));
    let ok = e[4] & 0x3f == 0x04 && r(1) & 0x3f == 0x01;
    u.s(if ok { "  ok (IEc pushed to IEp, popped back)" } else { "  UNEXPECTED" }).ln();
    bad += !ok as u32;
    if ram {
        try_cmd!(u, "BEV", cmd(C_BEV, [0, 0, 0, 0]));
        u.s("Status.BEV clear (").x(r(0)).s("): vectors in RAM at 0x80000000").ln();
        match exc_round(u, V_RAM_GEN, V_RAM_UTLB, false) {
            Ok(b) => bad += b,
            Err(f) => return fail(u, "exception test, RAM vectors", f),
        }
        try_cmd!(u, "BEV", cmd(C_BEV, [1, 0, 0, 0]));
    }
    u.s("exceptions: ").dec(bad).s(" unexpected result(s)").ln();
    0
}

const LO_G: u32 = 1 << 8;
const LO_V: u32 = 1 << 9;
const LO_N: u32 = 1 << 11;

fn step_tlb(u: &mut P) -> u32 {
    try_cmd!(u, "scan", cmd(C_TLB, [T_SCAN, 0, 0, 0]));
    u.s("TLB of the second core after reset: ").dec(r(0)).s(" entries not zero");
    if r(0) > 0 {
        u.s(", first: ").dec(r(1)).s(" = ").x(r(2)).s(" ").x(r(3));
    }
    u.ln();
    try_cmd!(u, "flush", cmd(C_TLB, [T_FLUSH, 0, 0, 0]));
    for i in 0..4 {
        w(uncached(PAGE_A) + 4 * i, 0xaaaa_0000 | i);
        w(uncached(PAGE_B) + 4 * i, 0xbbbb_0000 | i);
    }
    // The first core borrows its entry 63 for a page no other entry maps.
    let (s_index, s_hi, s_lo, s_ctx) = (index(), entryhi(), entrylo(), context());
    let s63_hi = unsafe { tlb_read(63) };
    let s63_lo = entrylo();
    let va0 = 0x7e00_0000;
    let va1 = 0x7f00_0000;
    let mut free = true;
    for va in [va0, va1, 0x7f40_0000] {
        let p = unsafe { tlb_probe(va) };
        free &= p & 0x8000_0000 != 0;
    }
    if !free {
        u.s("the first core already maps one of the test pages: nothing done").ln();
        set_entryhi(s_hi);
        return 0;
    }
    let lo0 = PAGE_A | LO_N | LO_V | LO_G;
    unsafe { tlb_write(63, va0, lo0) };
    u.s("first core: entry 63 = ").x(va0).s(" -> ").x(PAGE_A).ln();

    let lo1 = PAGE_B | LO_N | LO_V | LO_G;
    let mut bad = 0;
    try_cmd!(u, "write", cmd(C_TLB, [T_WRITE, 63, va1, lo1]));
    try_cmd!(u, "read", cmd(C_TLB, [T_READ, 63, 0, 0]));
    let ok = r(0) == va1 && r(1) == lo1;
    bad += !ok as u32;
    u.s("second core: entry 63 written ").x(va1).s(" ").x(lo1).s(", read back ").x(r(0)).s(" ").x(r(1));
    u.s(if ok { "  ok" } else { "  DIFFERENT" }).ln();
    try_cmd!(u, "probe", cmd(C_TLB, [T_PROBE, va1, 0, 0]));
    let ok = r(0) == 63 << 8;
    bad += !ok as u32;
    u.s("  tlbp ").x(va1).s(": Index ").x(r(0)).s(if ok { "  ok" } else { "  UNEXPECTED" }).ln();
    try_cmd!(u, "load", cmd(C_TLB, [T_LOAD, va1 + 4, 0, 0]));
    let ok = r(0) == 0 && r(1) == 0xbbbb_0001;
    bad += !ok as u32;
    u.s("  load ").x(va1 + 4).s(": ").x(r(1)).s(if ok { "  ok (page B)" } else { "  UNEXPECTED" });
    if r(0) != 0 {
        u.s(" exception ").s(trap::exc_name((r(9) >> 2) & 31));
    }
    u.ln();
    try_cmd!(u, "load", cmd(C_TLB, [T_LOAD, va0, 0, 0]));
    let ok = r(0) == 1 && (r(9) >> 2) & 31 == 2 && r(8) == V_BEV_UTLB;
    bad += !ok as u32;
    u.s("  load ").x(va0).s(" (mapped by the first core only): ");
    if r(0) == 0 {
        u.s("read ").x(r(1)).s("  UNEXPECTED: the TLBs are shared?").ln();
    } else {
        u.s(trap::exc_name((r(9) >> 2) & 31)).s(" through ").s(vector_name(r(8))).s(" BadVAddr ").x(r(11));
        u.s(if ok { "  ok (separate TLBs)" } else { "  UNEXPECTED" }).ln();
    }
    try_cmd!(u, "store", cmd(C_TLB, [T_STORE, va1, 0x1234_5678, 0]));
    let ok = r(0) == 1 && (r(9) >> 2) & 31 == 1;
    bad += !ok as u32;
    u.s("  store through a page without D: ");
    if r(0) == 0 {
        u.s("no exception").s("  UNEXPECTED").ln();
    } else {
        u.s(trap::exc_name((r(9) >> 2) & 31)).s(" through ").s(vector_name(r(8))).s(if ok { "  ok" } else { "  UNEXPECTED" }).ln();
    }
    // ASID: a non-global entry for ASID 5.
    let va2 = 0x7f40_0000;
    try_cmd!(u, "write", cmd(C_TLB, [T_WRITE, 62, va2 | (5 << 6), PAGE_A | LO_N | LO_V]));
    try_cmd!(u, "asid", cmd(C_TLB, [T_ASID, 6 << 6, 0, 0]));
    try_cmd!(u, "load", cmd(C_TLB, [T_LOAD, va2, 0, 0]));
    let miss = r(0);
    try_cmd!(u, "asid", cmd(C_TLB, [T_ASID, 5 << 6, 0, 0]));
    try_cmd!(u, "load", cmd(C_TLB, [T_LOAD, va2, 0, 0]));
    let (hit, v) = (r(0), r(1));
    try_cmd!(u, "asid", cmd(C_TLB, [T_ASID, 0, 0, 0]));
    let ok = miss == 1 && hit == 0 && v == 0xaaaa_0000;
    bad += !ok as u32;
    u.s("  ASID (EntryHi bits 11:6): entry for ASID 5, ");
    u.s(if miss == 1 { "missed with ASID 6" } else { "HIT with ASID 6" }).s(", ");
    u.s(if hit == 0 { "hit with ASID 5" } else { "MISSED with ASID 5" }).s(if ok { "  ok" } else { "  UNEXPECTED" }).ln();
    try_cmd!(u, "context", cmd(C_TLB, [T_CONTEXT, 0x0080_0000, 0, 0]));
    u.s("  Context: wrote 00800000, read ").x(r(0)).s(", restored ").x(r(1)).ln();

    // The first core: its entry 63 untouched, the page of the second unknown.
    let hi = unsafe { tlb_read(63) };
    let lo = entrylo();
    let p = unsafe { tlb_probe(va1) };
    let ok = hi == va0 && lo == lo0 && p & 0x8000_0000 != 0;
    bad += !ok as u32;
    u.s("first core: entry 63 still ").x(hi).s(" ").x(lo).s(", tlbp ").x(va1).s(" Index ").x(p);
    u.s(if ok { "  ok" } else { "  UNEXPECTED" }).ln();
    // Bits 7:5 of EntryLo: the cache attribute (coherent, write-through or
    // mergeable, write-allocate) of the Taroko cores built as a coherent
    // cluster. Written with N clear; the pages are not accessed.
    u.s("EntryLo 7:5:").ln();
    for attr in [0x20u32, 0x40, 0x80, 0xa0, 0xe0] {
        unsafe { tlb_write(63, va0, PAGE_A | LO_V | LO_G | attr) };
        let _ = unsafe { tlb_read(63) };
        let l0 = entrylo();
        try_cmd!(u, "write", cmd(C_TLB, [T_WRITE, 63, va1, PAGE_B | LO_V | LO_G | attr]));
        try_cmd!(u, "read", cmd(C_TLB, [T_READ, 63, 0, 0]));
        u.s("  ").hexn(attr, 2).s(" ").x(l0).s(" ").x(r(1)).ln();
    }
    unsafe { tlb_write(63, s63_hi, s63_lo) };
    set_index(s_index);
    set_entryhi(s_hi);
    set_entrylo(s_lo);
    set_context(s_ctx);
    let back = unsafe { tlb_read(63) } == s63_hi && entrylo() == s63_lo;
    set_index(s_index);
    set_entryhi(s_hi);
    set_entrylo(s_lo);
    u.s("first core: entry 63 and registers restored").s(if back { "" } else { " BUT ENTRY 63 READS BACK DIFFERENT" }).ln();
    u.s("TLB: ").dec(bad).s(" unexpected result(s)").ln();
    if back { 0 } else { RC_RESTORE }
}

const LO_D: u32 = 1 << 10;

/// The cache tests again, through a page both cores map with bits 7:5 of
/// EntryLo set to `attr` (on clustered Taroko cores: coherent, write-through
/// or mergeable, write-allocate).
fn step_cohere(u: &mut P, attr: u32, n: u32) -> u32 {
    let (s_index, s_hi, s_lo) = (index(), entryhi(), entrylo());
    let s63_hi = unsafe { tlb_read(63) };
    let s63_lo = entrylo();
    if unsafe { tlb_probe(COH_VA) } & 0x8000_0000 == 0 {
        u.s("in use").ln();
        set_entryhi(s_hi);
        return 0;
    }
    for i in 0..0x400 {
        w(uncached(COH_PHYS) + 4 * i, 0);
    }
    let lo = COH_PHYS | LO_D | LO_V | LO_G | attr;
    unsafe { tlb_write(63, COH_VA, lo) };
    let _ = unsafe { tlb_read(63) };
    let lo_back = entrylo();
    let rc = cohere_tests(u, lo, lo_back, n);
    // Lines back to memory on both cores, entries taken away.
    for i in 0..4 {
        unsafe { cache_wbinv_d(COH_VA + 0x40 * i) };
    }
    if rc == 0 {
        for i in 0..4 {
            let _ = cmd(C_CACHE, [K_WBINV_D, COH_VA + 0x40 * i, 0, 0]);
        }
        let _ = cmd(C_TLB, [T_FLUSH, 0, 0, 0]);
    }
    unsafe { tlb_write(63, s63_hi, s63_lo) };
    set_index(s_index);
    set_entryhi(s_hi);
    set_entrylo(s_lo);
    let back = unsafe { tlb_read(63) } == s63_hi && entrylo() == s63_lo;
    set_index(s_index);
    set_entryhi(s_hi);
    set_entrylo(s_lo);
    u.s("first core: entry 63 and registers restored").s(if back { "" } else { " BUT ENTRY 63 READS BACK DIFFERENT" }).ln();
    if rc != 0 { rc } else if back { 0 } else { RC_RESTORE }
}

/// Output, terse for the size of the slot (values written: 0x11111111 in
/// memory, then 0x22222222 or 0x33333333 through a cache):
/// `1. <second reads, holding the line> <second reads after the first stores 0x22222222> <memory>`;
/// `2. <second reads a line the first holds dirty with 0x33333333> <memory>`;
/// `3. <first reads, holding the line, after the second stores 0x33333333> <memory>`;
/// `4. <n> <first sees> <second sees> <memory after the second writes back>
/// <after the first> <failed sc, first> <failed sc, second>`: coherent ll/sc
/// leaves 2n everywhere.
fn cohere_tests(u: &mut P, lo: u32, lo_back: u32, n: u32) -> u32 {
    try_cmd!(u, "flush", cmd(C_TLB, [T_FLUSH, 0, 0, 0]));
    try_cmd!(u, "write", cmd(C_TLB, [T_WRITE, 63, COH_VA, lo]));
    try_cmd!(u, "read", cmd(C_TLB, [T_READ, 63, 0, 0]));
    u.s("EntryLo ").x(lo).s(" read ").x(lo_back).s(" ").x(r(1)).ln();
    let l = |i: u32| COH_VA + 0x40 * i;
    let m = |i: u32| uncached(COH_PHYS + 0x40 * i);
    let (a, b, c) = (0x1111_1111u32, 0x2222_2222u32, 0x3333_3333u32);

    // (1) The second core holds a line; the first stores to it through its
    // own cached mapping of the page.
    w(m(0), a);
    unsafe { cache_inv_d(l(0)) };
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_D, l(0), 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_LOAD, l(0), 0, 0]));
    let r0 = r(0);
    let _ = unsafe { mload(l(0)) };
    unsafe { mstore(l(0), b) };
    try_cmd!(u, "c", cmd(C_CACHE, [K_LOAD, l(0), 0, 0]));
    let r1 = r(0);
    u.s("1. ").x(r0).s(" ").x(r1).s(" ").x(rd(m(0))).ln();

    // (2) A dirty line of the first core, read by the second cached.
    w(m(1), a);
    unsafe { cache_inv_d(l(1)) };
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_D, l(1), 0, 0]));
    let _ = unsafe { mload(l(1)) };
    unsafe { mstore(l(1), c) };
    try_cmd!(u, "c", cmd(C_CACHE, [K_LOAD, l(1), 0, 0]));
    let r2 = r(0);
    u.s("2. ").x(r2).s(" ").x(rd(m(1))).ln();

    // (3) The reverse: the first holds the line, the second stores cached.
    w(m(2), a);
    unsafe { cache_inv_d(l(2)) };
    let _ = unsafe { mload(l(2)) };
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_D, l(2), 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_STORE, l(2), c, 0]));
    let v = unsafe { mload(l(2)) };
    u.s("3. ").x(v).s(" ").x(rd(m(2))).ln();

    // (4) ll/sc on a word of the page, cached on both cores.
    let k = l(3);
    w(m(3), 0);
    unsafe { cache_inv_d(k) };
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_D, k, 0, 0]));
    let lp = cached(llsc_loop as usize as u32);
    for i in 0..4 {
        unsafe { cache_inv_i(lp + 32 * i) };
    }
    let lpf: unsafe extern "C" fn(u32, u32) -> u32 = unsafe { core::mem::transmute(lp as usize) };
    mbw(MB_FLAG, 0);
    mbw(MB_FLAG + 1, 0);
    issue(C_LLSC, [k, n, 0, 0]);
    if !wait_ticks(100 * TICKS_PER_MS, || mbr(MB_FLAG + 1) == 1) {
        try_cmd!(u, "llsc", wait_ack(200));
    }
    mbw(MB_FLAG, 1);
    let f0 = unsafe { lpf(k, n) };
    try_cmd!(u, "llsc", wait_ack(5000));
    let f1 = r(0);
    try_cmd!(u, "view", cmd(C_CACHE, [K_LOAD, k, 0, 0]));
    let v1 = r(0);
    let v0 = unsafe { mload(k) };
    try_cmd!(u, "write back", cmd(C_CACHE, [K_WBINV_D, k, 0, 0]));
    let m1 = rd(m(3));
    unsafe { cache_wbinv_d(k) };
    let m0 = rd(m(3));
    u.s("4. ").dec(n).s(" ").dec(v0).s(" ").dec(v1).s(" ").dec(m1).s(" ").dec(m0).s(" ").dec(f0).s(" ").dec(f1).ln();
    0
}

fn step_timer(u: &mut P, ram: bool) -> u32 {
    u.s("Count of both cores:").ln();
    try_cmd!(u, "count", count_sync(u));
    try_cmd!(u, "hello", cmd(C_HELLO, [0; 4]));
    u.s("second core: Compare ").x(r(4)).s(" Cause ").x(r(2)).s(" TAROKO_INT ").x(rd(TAROKO_INT)).ln();
    let ms = TICKS_PER_MS;
    try_cmd!(u, "arm", cmd(C_TIMER, [TM_ARM, 2 * ms, 0, 0]));
    u.s("Compare set 2 ms ahead: Cause ").x(r(0)).s(" -> ").x(r(1)).s(", TAROKO_INT ").x(rd(TAROKO_INT)).ln();
    delay_ms(4);
    let ti = rd(TAROKO_INT);
    try_cmd!(u, "snap", cmd(C_SNAP, [0; 4]));
    u.s("4 ms later: Cause ").x(r(0)).s(", TAROKO_INT ").x(ti).ln();
    try_cmd!(u, "ack", cmd(C_TIMER, [TM_ACK, 0, 0, 0]));
    u.s("Compare written again: Cause ").x(r(0)).s(" -> ").x(r(1)).s(", TAROKO_INT ").x(rd(TAROKO_INT)).ln();
    let rounds: &[bool] = if ram { &[true, false] } else { &[true] };
    for &bev in rounds {
        if !bev {
            try_cmd!(u, "BEV", cmd(C_BEV, [0, 0, 0, 0]));
        }
        u.s(if bev { "timer interrupt, Status.BEV set:" } else { "timer interrupt, Status.BEV clear (RAM vectors):" }).ln();
        for op in [TM_IRQ, TM_WAIT] {
            try_cmd!(u, "timer", cmd(C_TIMER, [op, ms, 0, 0]));
            let e = last_entry();
            u.s(if op == TM_IRQ { "  spinning: " } else { "  in wait:  " });
            if r(0) == 0 {
                u.s("no interrupt in 10 ms; Cause ").x(r(4)).ln();
                continue;
            }
            u.s(vector_name(e[0])).s(" Cause ").x(e[1]).s(" Status ").x(e[4]).s(", entry ");
            u.dec(e[6].wrapping_sub(r(1))).s(" ticks after Compare");
            if op == TM_WAIT {
                u.s(", wait returned ").dec(r(2).wrapping_sub(r(1))).s(" ticks after");
            }
            u.s("; Cause after clearing ").x(r(5)).ln();
        }
        if !bev {
            try_cmd!(u, "BEV", cmd(C_BEV, [1, 0, 0, 0]));
        }
    }
    let c0 = count();
    try_cmd!(u, "set count", cmd(C_SETCOUNT, [0x4000_0000, 0, 0, 0]));
    let c1 = count();
    u.s("second core wrote Count 40000000: read ").x(r(0)).s(" before, ").x(r(1)).s(" after; first core went ");
    u.x(c0).s(" -> ").x(c1).ln();
    try_cmd!(u, "count", count_sync(u));
    0
}

// Interrupts between the cores.

const OBS: [(u32, &str); 11] = [
    (IPC0_STAT, "mailbox CPU 1 status"),
    (IPC1_STAT, "mailbox CPU 2 status"),
    (IPC_SOFT0, "CPU_IPC_SOFT_INTERRUPT_0"),
    (IPC_SOFT1, "CPU_IPC_SOFT_INTERRUPT_1"),
    (SYSTEM_INT0, "SYSTEM_INTERRUPT_0"),
    (SYSTEM_INT1, "SYSTEM_INTERRUPT_1"),
    (SW_INT0, "SW_INTERRUPT_0"),
    (SW_INT1, "SW_INTERRUPT_1"),
    (TAROKO_INT, "TAROKO_INT"),
    (SW_EXT0, "SW_INTERRUPT_EXT_0"),
    (SW_EXT1, "SW_INTERRUPT_EXT_1"),
];

fn snap() -> [u32; 11] {
    let mut v = [0; 11];
    for (i, (a, _)) in OBS.iter().enumerate() {
        v[i] = rd(*a);
    }
    v
}

fn print_diff(u: &mut P, before: &[u32; 11], after: &[u32; 11]) -> bool {
    let mut any = false;
    for (i, (a, name)) in OBS.iter().enumerate() {
        if before[i] != after[i] {
            any = true;
            u.s("    ").pad(name, 26).x(*a & 0x1fff_ffff).s("  ").hex(before[i]).s(" -> ").hex(after[i]).ln();
        }
    }
    if !any {
        u.s("    no register of the list changed").ln();
    }
    any
}

struct Mech {
    name: &'static str,
    to1: (u32, u32),
    to0: (u32, u32),
    /// Written with 0 to withdraw the request, if the source is a level.
    level: bool,
}

const MECHS: [Mech; 3] = [
    Mech { name: "mailbox doorbell", to1: (IPC0_BELL, IPC_TO_CORE1), to0: (IPC1_BELL, IPC_TO_CORE0), level: false },
    Mech { name: "SW_INTERRUPT_0/1", to1: (SW_INT1, 1), to0: (SW_INT0, 1), level: true },
    Mech { name: "SW_INTERRUPT_EXT_0/1", to1: (SW_EXT1, 1), to0: (SW_EXT0, 1), level: true },
];

/// Withdraws the requests of `m` and acknowledges every status bit that a
/// request set (only those: bits set before are left alone).
fn clear(m: &Mech, base: &[u32; 11]) -> Result<(), Fail> {
    if m.level {
        w(m.to1.0, 0);
        w(m.to0.0, 0);
    }
    let now = snap();
    // Mailbox status words, then the aggregators: write back the new bits.
    for (i, (a, _)) in OBS.iter().enumerate() {
        let new = now[i] & !base[i];
        if new == 0 {
            continue;
        }
        match *a {
            IPC1_STAT | IPC_SOFT1 | SYSTEM_INT1 => cmd(C_RING, [*a, new, 0, 0])?,
            IPC0_STAT | IPC_SOFT0 | SYSTEM_INT0 => w(*a, new),
            _ => {}
        }
    }
    Ok(())
}

fn first_change(before: &[u32; 11], after: &[u32; 11], regs: &[u32]) -> Option<(u32, u32)> {
    for (i, (a, _)) in OBS.iter().enumerate() {
        if regs.contains(a) {
            let mut d = (before[i] ^ after[i]) & after[i];
            if *a == TAROKO_INT {
                d &= if regs.contains(&IPC1_STAT) { 0x7fff_0000 } else { 0x0000_7fff };
            }
            if d != 0 {
                return Some((*a, d));
            }
        }
    }
    None
}

fn ipi_mech(u: &mut P, m: &Mech, route: bool) -> Result<(), Fail> {
    u.s(m.name).s(":").ln();
    save_reg(IPC0_EN);
    save_reg(IPC1_EN);
    save_reg(IPC_SOFT_EN0);
    save_reg(IPC_SOFT_EN1);
    if m.level {
        // Doorbells are not saved: writing one back would ring it.
        save_reg(m.to1.0);
        save_reg(m.to0.0);
    }
    w(IPC0_EN, IPC_ENABLE);
    w(IPC1_EN, IPC_ENABLE);
    if route {
        w(IPC_SOFT_EN0, 0xf);
        w(IPC_SOFT_EN1, 0xf);
    }
    // First core to second core: the second waits with every line enabled.
    let base = snap();
    let (c0, e0) = (cause(), unsafe { lx_ecause() });
    mbw(MB_FLAG + 1, 0);
    issue(C_IRQ_WAIT, [0x7c00, 0x00ff_0000, 5 * TICKS_PER_MS, 0]);
    if !wait_ticks(100 * TICKS_PER_MS, || mbr(MB_FLAG + 1) == 1) {
        wait_ack(200)?;
    }
    w(m.to1.0, m.to1.1);
    let after = snap();
    wait_ack(200)?;
    u.s("  first core -> second core (").x(m.to1.0 & 0x1fff_ffff).s(" = ").x(m.to1.1).s("):").ln();
    print_diff(u, &base, &after);
    let e = last_entry();
    u.s("    second core: Cause ").x(r(2)).s(" -> ").x(r(4)).s(", ECAUSE ").x(r(3)).s(" -> ").x(r(5)).ln();
    if r(0) > 0 {
        u.s("    INTERRUPT TAKEN: ").s(vector_name(e[0])).s(" (").x(e[0]).s(") Cause ").x(e[1]).s(" ECAUSE ").x(e[5]);
        u.s(" Status ").x(e[4]).ln();
    } else {
        u.s("    no interrupt taken in 5 ms (IM2..IM6 and the eight vectored lines enabled)").ln();
    }
    let into1 = first_change(&base, &after, &[IPC1_STAT, IPC_SOFT1, SYSTEM_INT1, TAROKO_INT]);
    clear(m, &base)?;
    let left = snap();
    if left != base {
        u.s("    after clearing:").ln();
        print_diff(u, &base, &left);
    }

    // Second core to first core: the first polls.
    let base = snap();
    cmd(C_RING, [m.to0.0, m.to0.1, 0, 0])?;
    let mut after = snap();
    let mut c1 = (cause(), unsafe { lx_ecause() });
    wait_ticks(TICKS_PER_MS, || {
        after = snap();
        c1 = (cause(), unsafe { lx_ecause() });
        after != base || c1 != (c0, e0)
    });
    u.s("  second core -> first core (").x(m.to0.0 & 0x1fff_ffff).s(" = ").x(m.to0.1).s("):").ln();
    print_diff(u, &base, &after);
    u.s("    first core: Cause ").x(c0).s(" -> ").x(c1.0).s(", ECAUSE ").x(e0).s(" -> ").x(c1.1).ln();
    let into0 = first_change(&base, &after, &[IPC0_STAT, IPC_SOFT0, SYSTEM_INT0, TAROKO_INT]);
    clear(m, &base)?;

    // Round trips, polled on both sides.
    if let (Some((r1, m1)), Some((r0, m0))) = (into1, into0) {
        const TURNS: u32 = 8;
        mbw(MB_FLAG + 1, 0);
        mbw(MB_FLAG + 2, 0);
        mbw(MB_FLAG + 3, TURNS);
        let base = snap();
        issue(C_ECHO, [r1, m1, m.to0.0, m.to0.1]);
        if !wait_ticks(100 * TICKS_PER_MS, || mbr(MB_FLAG + 1) == 1) {
            wait_ack(200)?;
        }
        let (mut lo, mut hi, mut sum, mut got) = (u32::MAX, 0u32, 0u64, 0u32);
        for turn in 1..=TURNS {
            let t0 = count();
            w(m.to1.0, m.to1.1);
            let seen = wait_ticks(10 * TICKS_PER_MS, || rd(r0) & m0 != 0);
            let dt = count().wrapping_sub(t0);
            if seen {
                lo = lo.min(dt);
                hi = hi.max(dt);
                sum += dt as u64;
                got += 1;
            }
            if m.level {
                w(m.to1.0, 0);
                w(m.to0.0, 0);
            }
            for a in [r0, r1, IPC0_STAT, IPC1_STAT] {
                let v = rd(a);
                if v != 0 && matches!(a, IPC0_STAT | IPC1_STAT | IPC_SOFT0 | IPC_SOFT1 | SYSTEM_INT0 | SYSTEM_INT1) {
                    let i = OBS.iter().position(|o| o.0 == a).unwrap_or(0);
                    let new = v & !base[i];
                    if new != 0 {
                        w(a, new);
                    }
                }
            }
            mbw(MB_FLAG + 2, turn);
        }
        wait_ack(500)?;
        u.s("  round trip (").x(r1 & 0x1fff_ffff).s(" polled by the second core, ").x(r0 & 0x1fff_ffff);
        u.s(" by the first): ").dec(got).s(" of ").dec(TURNS);
        if got > 0 {
            u.s(", ").dec(lo).s(" to ").dec(hi).s(" ticks, mean ").dec((sum / got as u64) as u32).s(" (");
            u.dec((lo as u64 * 1_000_000_000 / HZ as u64) as u32).s(" ns at best)");
        }
        u.ln();
        clear(m, &base)?;
    } else {
        u.s("  round trip skipped: no pending bit seen on ").s(if into1.is_none() { "the second core" } else { "the first core" }).ln();
    }
    restore_regs();
    Ok(())
}

fn step_ipi(u: &mut P, route: bool) -> u32 {
    u.s(if route { "soft-interrupt aggregators of both cores enabled (0xf)" } else { "aggregator enables left as found" }).ln();
    for m in MECHS.iter() {
        if let Err(f) = ipi_mech(u, m, route) {
            return fail(u, m.name, f);
        }
    }
    0
}

fn step_perirq(u: &mut P) -> u32 {
    st().per = true;
    for a in [PER_SWI, PER_ICTL0 + 4, PER_ICTL1 + 4] {
        save_reg(a);
    }
    let regs = [PER_ICTL0, PER_ICTL0 + 4, PER_ICTL1, PER_ICTL1 + 4, PER_SWI, SYSTEM_INT0, SYSTEM_INT1, TAROKO_INT];
    let names = ["PER status 0", "PER mask 0", "PER status 1", "PER mask 1", "PER software", "SYSTEM_INTERRUPT_0", "SYSTEM_INTERRUPT_1", "TAROKO_INT"];
    let read = || {
        let mut v = [0u32; 8];
        for (i, a) in regs.iter().enumerate() {
            v[i] = rd(*a);
        }
        v
    };
    let show = |u: &mut P, a: &[u32; 8], b: &[u32; 8]| {
        for i in 0..8 {
            if a[i] != b[i] {
                u.s("    ").pad(names[i], 22).hex(a[i]).s(" -> ").hex(b[i]).ln();
            }
        }
    };
    let base = read();
    let (c0, e0) = (cause(), unsafe { lx_ecause() });
    w(PER_SWI, rd(PER_SWI) | 1);
    let raised = read();
    u.s("PER software interrupt bit 0 set, both masks as found:").ln();
    show(u, &base, &raised);
    u.s("    first core: Cause ").x(c0).s(" -> ").x(cause()).s(", ECAUSE ").x(e0).s(" -> ").x(unsafe { lx_ecause() }).ln();
    if let Err(f) = cmd(C_SNAP, [0; 4]) {
        return fail(u, "snap", f);
    }
    u.s("    second core: Cause ").x(r(0)).s(", ECAUSE ").x(r(1)).ln();
    let bit = {
        let b = (raised[2] & !base[2]) | (raised[0] & !base[0]);
        if b != 0 { b & b.wrapping_neg() } else { 1 }
    };
    // Mask of the second core only.
    w(PER_ICTL1 + 4, base[3] | bit);
    mbw(MB_FLAG + 1, 0);
    if let Err(f) = cmd(C_IRQ_WAIT, [0x7c00, 0x00ff_0000, 5 * TICKS_PER_MS, 0]) {
        return fail(u, "wait", f);
    }
    let e = last_entry();
    u.s("mask bit ").x(bit).s(" set for the second core only: first core Cause ").x(cause()).s(", second core ");
    if r(0) > 0 {
        u.s("INTERRUPT TAKEN: ").s(vector_name(e[0])).s(" Cause ").x(e[1]).s(" ECAUSE ").x(e[5]).ln();
    } else {
        u.s("no interrupt (Cause ").x(r(4)).s(", ECAUSE ").x(r(5)).s(")").ln();
    }
    w(PER_ICTL1 + 4, base[3]);
    // Mask of the first core only.
    w(PER_ICTL0 + 4, base[1] | bit);
    let c = cause();
    let e = unsafe { lx_ecause() };
    if let Err(f) = cmd(C_SNAP, [0; 4]) {
        return fail(u, "snap", f);
    }
    u.s("mask bit set for the first core only: first core Cause ").x(c).s(" ECAUSE ").x(e);
    u.s(", second core Cause ").x(r(0)).s(" ECAUSE ").x(r(1)).ln();
    w(PER_ICTL0 + 4, base[1]);
    w(PER_SWI, base[4]);
    let now = read();
    for i in [0usize, 2] {
        let new = now[i] & !base[i];
        if new != 0 {
            w(regs[i], new);
        }
    }
    let end = read();
    u.s("withdrawn and acknowledged:").ln();
    show(u, &base, &end);
    0
}

/// Failed `sc` after which `llsc_loop` gives up.
const LLSC_GIVE_UP: u32 = 0x10_0000;

fn step_llsc(u: &mut P, n: u32) -> u32 {
    let uw = WORDS + 0x100;
    let k = LINES + 0x200;
    // Run the loop cached on both cores (fresh lines in the first core).
    let lp = cached(llsc_loop as usize as u32);
    for i in 0..4 {
        unsafe { cache_inv_i(lp + 32 * i) };
    }
    let lpf: unsafe extern "C" fn(u32, u32) -> u32 = unsafe { core::mem::transmute(lp as usize) };
    for (name, a) in [("uncached word", uw), ("cached word", k)] {
        w(uncached(a), 0);
        if a == k {
            unsafe { cache_inv_d(k) };
            try_cmd!(u, "invalidate", cmd(C_CACHE, [K_INV_D, k, 0, 0]));
        }
        mbw(MB_FLAG, 0);
        mbw(MB_FLAG + 1, 0);
        issue(C_LLSC, [a, n, 0, 0]);
        if !wait_ticks(100 * TICKS_PER_MS, || mbr(MB_FLAG + 1) == 1) {
            try_cmd!(u, "llsc", wait_ack(200));
        }
        mbw(MB_FLAG, 1);
        let t0 = count();
        let f0 = unsafe { lpf(a, n) };
        let t1 = count();
        try_cmd!(u, "llsc", wait_ack(5000));
        let (f1, ticks1) = (r(0), r(1));
        u.s(name).s(" ").x(a).s(": ").dec(n).s(" increments on each core").ln();
        if f0 >= LLSC_GIVE_UP || f1 >= LLSC_GIVE_UP {
            u.s("  GAVE UP after 1048576 failed sc (first core ").dec(f0).s(", second ").dec(f1).s(")").ln();
        }
        if a == uw {
            let total = rd(uw);
            u.s("  total ").dec(total).s(if total == 2 * n { " = exact" } else { " LOST UPDATES" }).s("; failed sc: first ");
            u.dec(f0).s(", second ").dec(f1).s("; ticks: first ").dec(t1.wrapping_sub(t0)).s(", second ").dec(ticks1).ln();
        } else {
            try_cmd!(u, "view", cmd(C_CACHE, [K_LOAD, k, 0, 0]));
            let v1 = r(0);
            let v0 = rd(k);
            try_cmd!(u, "write back", cmd(C_CACHE, [K_WBINV_D, k, 0, 0]));
            let m1 = rd(uncached(k));
            unsafe { cache_wbinv_d(k) };
            let m0 = rd(uncached(k));
            u.s("  first core sees ").dec(v0).s(", second ").dec(v1).s("; memory after the second writes back ").dec(m1);
            u.s(", after the first ").dec(m0).s("; failed sc: first ").dec(f0).s(", second ").dec(f1).ln();
            u.s(if v0 == 2 * n || v1 == 2 * n || m0 == 2 * n { "  exact somewhere" } else { "  no copy holds the exact total" }).ln();
        }
    }

    // What breaks a link held by the first core.
    u.s("link of the first core on ").x(uw).s(", sc result (1 = stored):").ln();
    let cases: [(&str, u32); 6] = [
        ("nothing in between", 0),
        ("a command to the second core", 1),
        ("the second core reads the word", 2),
        ("the second core writes the word", 3),
        ("the second core writes the next word", 4),
        ("the second core does ll/sc on it", 5),
    ];
    for (name, c) in cases {
        w(uw, 100);
        w(uw + 4, 0);
        let v = unsafe { ll_load(uw) };
        let res = match c {
            0 => Ok(()),
            1 => cmd(C_COUNT, [0; 4]),
            2 => cmd(C_CACHE, [K_LOAD, uw, 0, 0]),
            3 => cmd(C_WRITE, [uw, 200, 0, 0]),
            4 => cmd(C_WRITE, [uw + 4, 7, 0, 0]),
            _ => cmd(C_LL, [uw, 0, 0, 0]).and_then(|_| cmd(C_SC, [uw, 300, 0, 0])),
        };
        let ok = unsafe { sc_store(uw, v + 1) };
        try_cmd!(u, name, res);
        u.s("  ").pad(name, 40).dec(ok).s(", word now ").dec(rd(uw)).ln();
    }
    // A link of the second core, broken by the first.
    w(uw, 100);
    try_cmd!(u, "ll", cmd(C_LL, [uw, 0, 0, 0]));
    w(uw, 400);
    try_cmd!(u, "sc", cmd(C_SC, [uw, 101, 0, 0]));
    u.s("  ").pad("second core's link, first core writes", 40).dec(r(0)).s(", word now ").dec(rd(uw)).ln();
    // Cached word: link of the first core, the second writes memory.
    w(uncached(k), 100);
    unsafe { cache_inv_d(k) };
    let v = unsafe { ll_load(k) };
    try_cmd!(u, "write", cmd(C_WRITE, [uncached(k), 200, 0, 0]));
    let ok = unsafe { sc_store(k, v + 1) };
    unsafe { cache_wbinv_d(k) };
    u.s("  ").pad("cached word, the second writes memory", 40).dec(ok).s(", memory now ").dec(rd(uncached(k))).ln();
    0
}

fn step_sem(u: &mut P, s: u32, n: u32) -> u32 {
    let a = SEM + 4 * s;
    u.s("semaphore ").dec(s).s(" at ").x(a & 0x1fff_ffff).s(" (a read is an attempt to take it)").ln();
    let v1 = rd(a);
    if v1 == 0 {
        u.s("  first read by the first core: 0. Not free, or not a semaphore as assumed: nothing more done").ln();
        return RC_SEM;
    }
    let v2 = rd(a);
    try_cmd!(u, "sem", cmd(C_SEM, [s, 0, 0, 0]));
    let v3 = r(0);
    w(a, SEM_RELEASE);
    try_cmd!(u, "sem", cmd(C_SEM, [s, 0, 0, 0]));
    let v4 = r(0);
    let v5 = rd(a);
    try_cmd!(u, "sem", cmd(C_SEM, [s, 1, 0, 0]));
    let v6 = rd(a);
    w(a, SEM_RELEASE);
    let v7 = rd(a);
    w(a, SEM_RELEASE);
    u.s("  first takes: ").x(v1).s("; first again: ").x(v2).s("; second tries: ").x(v3).ln();
    u.s("  first releases; second takes: ").x(v4).s("; first tries: ").x(v5).ln();
    u.s("  second releases; first takes: ").x(v6).s("; released, first takes again: ").x(v7).s("; released").ln();
    let excl = v3 == 0 && v4 != 0 && v5 == 0 && v6 != 0;
    u.s(if excl { "  one owner at a time, release by writing ffffffff: as assumed" } else { "  NOT as assumed" }).ln();
    if !excl {
        return 0;
    }
    let word = WORDS + 0x200;
    w(word, 0);
    mbw(MB_FLAG, 0);
    mbw(MB_FLAG + 1, 0);
    issue(C_SEMLOOP, [s, n, word, 0]);
    if !wait_ticks(100 * TICKS_PER_MS, || mbr(MB_FLAG + 1) == 1) {
        try_cmd!(u, "semloop", wait_ack(200));
    }
    mbw(MB_FLAG, 1);
    let t0 = count();
    let mut spins = 0u32;
    let mut worst = 0u32;
    let mut stuck = false;
    for _ in 0..n {
        let mut k = 0u32;
        while rd(a) == 0 {
            k += 1;
            if k > 1_000_000 {
                stuck = true;
                break;
            }
        }
        if stuck {
            break;
        }
        spins += k;
        worst = worst.max(k);
        w(word, rd(word) + 1);
        w(a, SEM_RELEASE);
    }
    let t1 = count();
    try_cmd!(u, "semloop", wait_ack(5000));
    let total = rd(word);
    u.s("contention: ").dec(n).s(" increments on each core under the semaphore: total ").dec(total);
    u.s(if total == 2 * n { " = exact" } else { " WRONG" }).ln();
    u.s("  failed attempts: first ").dec(spins).s(" (longest ").dec(worst).s("), second ").dec(r(0)).s(" (longest ");
    u.dec(r(1)).s("); ticks: first ").dec(t1.wrapping_sub(t0)).s(", second ").dec(r(2)).ln();
    if stuck {
        u.s("  the first core gave up waiting for the semaphore").ln();
    }
    if rd(a) != 0 {
        w(a, SEM_RELEASE);
    }
    0
}

fn step_cache(u: &mut P) -> u32 {
    let l = |i: u32| LINES + 0x40 * i;
    for i in 0..4 {
        unsafe { cache_inv_d(l(i)) };
    }
    let (a, b, c) = (0x1111_1111u32, 0x2222_2222u32, 0x3333_3333u32);

    // (1) A line the second core holds, rewritten in memory by the first.
    w(uncached(l(0)), a);
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_D, l(0), 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_LOAD, l(0), 0, 0]));
    let r0 = r(0);
    w(uncached(l(0)), b);
    try_cmd!(u, "c", cmd(C_CACHE, [K_LOAD, l(0), 0, 0]));
    let r1 = r(0);
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_D, l(0), 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_LOAD, l(0), 0, 0]));
    let r2 = r(0);
    u.s("1. second core reads a line cached (").x(r0).s("), first writes memory ").x(b).s(": second reads ").x(r1);
    u.s(if r1 == a { " (stale: no snooping)" } else if r1 == b { " (fresh)" } else { " (?)" });
    u.s("; after Hit_Invalidate_D ").x(r2).ln();

    // (2) A store of the second core through its data cache.
    w(uncached(l(1)), a);
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_D, l(1), 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_LOAD, l(1), 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_STORE, l(1), c, 0]));
    let m1 = rd(uncached(l(1)));
    try_cmd!(u, "c", cmd(C_CACHE, [K_WBINV_D, l(1), 0, 0]));
    let m2 = rd(uncached(l(1)));
    u.s("2. second core stores ").x(c).s(" cached: memory ").x(m1);
    u.s(if m1 == a { " (write-back)" } else if m1 == c { " (write-through)" } else { " (?)" });
    u.s("; after Hit_Writeback_Inv_D ").x(m2).ln();

    // (3) Store without a prior load, then the whole-cache write back of CCTL.
    w(uncached(l(2)), a);
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_D, l(2), 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_STORE, l(2), c, 0]));
    let m1 = rd(uncached(l(2)));
    try_cmd!(u, "c", cmd(C_CACHE, [K_CCTL_WBINV_D, l(2), 0, 0]));
    let m2 = rd(uncached(l(2)));
    u.s("3. second core stores ").x(c).s(" to a line it does not hold: memory ").x(m1);
    u.s("; after CCTL 0x200 (CCTL now ").x(r(1)).s(") ").x(m2).ln();

    // (4) The first core's data cache, read by the second uncached.
    w(uncached(l(3)), a);
    let _ = rd(l(3));
    w(l(3), c);
    w(LIST, uncached(l(3)));
    try_cmd!(u, "c", cmd(C_READ, [LIST, 1, 0, 0]));
    let s1 = rd(LIST_OUT);
    unsafe { cache_wbinv_d(l(3)) };
    try_cmd!(u, "c", cmd(C_READ, [LIST, 1, 0, 0]));
    let s2 = rd(LIST_OUT);
    u.s("4. first core stores ").x(c).s(" cached: second reads memory ").x(s1);
    u.s(if s1 == a { " (write-back)" } else if s1 == c { " (write-through)" } else { " (?)" });
    u.s("; after Hit_Writeback_Inv_D on the first ").x(s2).ln();

    // (5) Code written by the first core, run cached by the second.
    let code = CODE;
    let put = |v: u32| {
        w(uncached(code), 0x03e0_0008); // jr $31
        w(uncached(code + 4), 0x2402_0000 | v); // addiu $2, $0, v
    };
    put(1);
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_I, code, 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_CALL, code, 0, 0]));
    let x1 = r(0);
    put(2);
    try_cmd!(u, "c", cmd(C_CACHE, [K_CALL, code, 0, 0]));
    let x2 = r(0);
    try_cmd!(u, "c", cmd(C_CACHE, [K_INV_I, code, 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_CALL, code, 0, 0]));
    let x3 = r(0);
    put(3);
    try_cmd!(u, "c", cmd(C_CACHE, [K_CALL, code, 0, 0]));
    let x4 = r(0);
    try_cmd!(u, "c", cmd(C_CACHE, [K_CCTL_INV_I, code, 0, 0]));
    try_cmd!(u, "c", cmd(C_CACHE, [K_CALL, code, 0, 0]));
    let x5 = r(0);
    u.s("5. code rewritten by the first core, run cached by the second: ").dec(x1).s(", rewritten 2: ").dec(x2);
    u.s(", after Hit_Invalidate_I ").dec(x3).s("; rewritten 3: ").dec(x4).s(", after CCTL 0x2 ").dec(x5).ln();
    0
}

// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Regs,
    Boot,
    View,
    Exc,
    Tlb,
    Timer,
    Cache,
    Cohere,
    Llsc,
    Sem,
    Ipi,
    Perirq,
}

struct Opts {
    step: Step,
    ddr: bool,
    ram: bool,
    route: bool,
    at: u32,
    sem: u32,
    n: u32,
    ace: Option<[u32; 3]>,
    cca: u32,
}

/// `attr=`, `aru=`, `awu=` (hex): attributes, read user word, write user
/// word of the windows; any of them sets the windows, the others are 0.
fn ace_word(o: &mut Opts, i: usize, v: &[u8]) -> Option<()> {
    let v = parse_hex_u32(v)?;
    let bad = if i == 0 { v & 0xf000_0088 } else { v & !0x3fff };
    if bad != 0 {
        return None;
    }
    o.ace.get_or_insert([0; 3])[i] = v;
    Some(())
}

fn parse_dec(s: &[u8]) -> Option<u32> {
    if s.is_empty() || s.len() > 9 {
        return None;
    }
    let mut v = 0u32;
    for &c in s {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u32;
    }
    Some(v)
}

fn parse(args: &Args) -> Option<Opts> {
    let step = match args.get(0)? {
        b"regs" => Step::Regs,
        b"boot" => Step::Boot,
        b"view" => Step::View,
        b"exc" => Step::Exc,
        b"tlb" => Step::Tlb,
        b"timer" => Step::Timer,
        b"cache" => Step::Cache,
        b"cohere" => Step::Cohere,
        b"llsc" => Step::Llsc,
        b"sem" => Step::Sem,
        b"ipi" => Step::Ipi,
        b"perirq" => Step::Perirq,
        _ => return None,
    };
    let mut o = Opts { step, ddr: false, ram: false, route: false, at: AT_DEFAULT, sem: 8, n: 0, ace: None, cca: 0xa0 };
    let mut i = 1;
    while let Some(a) = args.get(i) {
        i += 1;
        match a {
            b"vec=ddr" => o.ddr = true,
            b"ram" => o.ram = true,
            b"route" => o.route = true,
            _ => {
                let eq = a.iter().position(|&c| c == b'=')?;
                let (k, v) = (&a[..eq], &a[eq + 1..]);
                match k {
                    b"at" => {
                        let v = parse_hex_u32(v)?;
                        let p = if mmio::is_dram(v) { v & 0x0fff_ffff } else { v };
                        if !(AT_MIN..AT_MAX).contains(&p) || p & 7 != 0 {
                            return None;
                        }
                        o.at = p;
                    }
                    b"sem" => {
                        o.sem = parse_dec(v)?;
                        if o.sem == 0 || o.sem >= SEM_COUNT {
                            return None;
                        }
                    }
                    b"cca" => {
                        o.cca = parse_hex_u32(v)?;
                        if o.cca & !0xe0 != 0 {
                            return None;
                        }
                    }
                    b"attr" => ace_word(&mut o, 0, v)?,
                    b"aru" => ace_word(&mut o, 1, v)?,
                    b"awu" => ace_word(&mut o, 2, v)?,
                    b"n" => {
                        o.n = parse_dec(v)?;
                        if o.n == 0 || o.n > 1_000_000 {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
        }
    }
    Some(o)
}

/// Trampolines of the RAM vectors: the runtime's, with the vector identifier
/// in k1 (`addiu k1, $0, id` in the delay slot), towards the dispatcher.
fn install_vectors() {
    trap::install();
    for (off, id) in [(0x000u32, V_RAM_UTLB), (0x080, V_RAM_GEN), (0x100, 5), (0x180, 6)] {
        let words = [0x3c1a_a000, 0x8f5a_01f0, 0, 0x0340_0008, 0x241b_0000 | id];
        for (i, v) in words.iter().enumerate() {
            mmio::dram_write32(0xa000_0000 + off + 4 * i as u32, *v);
        }
    }
    mmio::dram_write32(0xa000_01f0, addr(smp_dispatch));
    for i in 0..16 {
        unsafe { cache_inv_i(0x8000_0000 + 32 * i) };
    }
}

fn main(args: Args) -> u32 {
    let mut u = P;
    let Some(o) = parse(&args) else {
        u.ln().s("usage: go <addr> regs|boot|view|exc|tlb|timer|cache|cohere|llsc|sem|ipi|perirq").ln();
        u.s("  [vec=ddr] [ram] [route] [at=<hex>] [sem=<1..47>] [n=<count>] [attr=<hex>] [aru=<hex>] [awu=<hex>] [cca=<e0 mask>]").ln();
        return RC_ARGS;
    };
    u.ln().s("smpprobe: ");
    u.bytes(args.get(0).unwrap_or(b""));
    u.s(", first core PRId ").x(prid()).s(", Status ").x(status()).ln();
    install_vectors();
    st().at = o.at;
    st().ace = o.ace;
    let rc = if o.step == Step::Regs {
        step_regs(&mut u)
    } else {
        match start_core1(&mut u, o.ddr) {
            Err(rc) => rc,
            Ok(()) => match o.step {
                Step::Boot => step_boot(&mut u),
                Step::View => step_view(&mut u),
                Step::Exc => step_exc(&mut u, o.ram),
                Step::Tlb => step_tlb(&mut u),
                Step::Timer => step_timer(&mut u, o.ram),
                Step::Cache => step_cache(&mut u),
                Step::Cohere => step_cohere(&mut u, o.cca, if o.n == 0 { 20_000 } else { o.n }),
                Step::Llsc => step_llsc(&mut u, if o.n == 0 { 20_000 } else { o.n }),
                Step::Sem => step_sem(&mut u, o.sem, if o.n == 0 { 5_000 } else { o.n }),
                Step::Ipi => step_ipi(&mut u, o.route),
                Step::Perirq => step_perirq(&mut u),
                Step::Regs => 0,
            },
        }
    };
    let restored = stop_core1(&mut u);
    let rc = if rc == 0 && !restored { RC_RESTORE } else { rc };
    u.s("smpprobe: done, rc ").x(rc).ln();
    uart::flush();
    rc
}

#[unsafe(no_mangle)]
fn sfu_bare_main(args: Args) -> u32 {
    main(args)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    P.s("\r\npanic: second core put back in reset, returning to U-Boot").ln();
    stop_core1(&mut P);
    rt::abort(0xdead_beef)
}
