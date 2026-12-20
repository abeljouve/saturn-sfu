//! `memwin`: physical memory above 0x20000000, read through one TLB entry.
//!
//! ```text
//! loadx a2000000                     (the slot of hello)
//! go a2000000                        read only: 0x20000000-0x3fffffff every 16 MiB
//! go a2000000 to=7fffffff            the same, up to 0x7fffffff
//! go a2000000 write                  the scan, then the two write tests
//! go a2000000 write at=7000000       write tests on another DDR word
//! ```
//!
//! The DDR (256 MiB, physical 0 to 0x0fffffff) is reached through KSEG0 and
//! KSEG1. Physical addresses from 0x20000000 up are only reachable through
//! the TLB. The program borrows one TLB entry (index 63) and maps one 4 KiB
//! page at a time at a user-segment address that no other entry uses, as a
//! global, valid, uncached page (EntryLo N, V, G), without the dirty bit
//! except for the single page written by the alias test. Every read through
//! that page runs under the trap handler of `bare::trap`: a read that faults
//! is reported with Cause, EPC and BadVAddr, and the program goes on.
//!
//! TLB layout assumed (R3000, as the vendor kernel and the R3000 code of
//! Linux use it): Index bits 13:8; EntryHi VPN 31:12, ASID 11:6; EntryLo PFN
//! 31:12, N 11, D 10, V 9, G 8. A self-test checks it first: the page of
//! this program, read through the TLB, must give the words read through
//! KSEG1. If it does not, nothing else is read.
//!
//! Steps:
//!
//! 1. Exception model (R3000 expected), save of Index, EntryHi, EntryLo,
//!    Context, EPC and of the TLB entry used; a user-segment page number no
//!    other entry holds (two matching entries would shut the TLB down).
//! 2. Scan: for each point `from + k * step + off` up to `to`, `words`
//!    consecutive words read through the TLB, compared with the DDR words at
//!    the same address modulo 256 MiB, read through KSEG1. When they differ,
//!    the DDR words at that address with one or two address bits flipped
//!    (bits 2 to 27) are searched for the same words. A summary groups the
//!    points by result.
//! 3. With `write`, alias test on the DDR word `at` (default 0x06000000):
//!    if the alias `0x20000000 + at` reads the same word as KSEG1, a pattern
//!    written through KSEG1 is read through the alias, then a pattern written
//!    through the alias is read through KSEG1. The word is restored through
//!    the alias and through KSEG1.
//! 4. With `write`, high window test: two patterns written in turn at `at`
//!    through KSEG1, and the words of the window `high` (default 0x30000000)
//!    at `high + (at xor m)` read before and after each, for m = 0, every
//!    single bit from 2 to 27, and the masks found by the scan. The words of
//!    the window are only read. The DDR word is restored.
//! 5. The TLB entry, Index, EntryHi, EntryLo, Context and EPC are written
//!    back, the entry read back and compared; the RAM vectors and Status are
//!    restored by the trap module.
//!
//! Options, values in hexadecimal without prefix (`words` in decimal):
//! `from=` (default 20000000, at least 20000000), `to=` (inclusive, default
//! 3fffffff, at most 7fffffff), `step=` (default 1000000), `off=` (added to
//! each point, default 0), `words=` (1 to 8, default 4), `write`, `at=`
//! (physical, or its KSEG0/KSEG1 address; 2200000 to dffffff), `high=`
//! (default 30000000), `nohigh` (skips the high window test).
//!
//! Default `at`: 0x06000000 lies above the load areas the bench uses
//! (0x00010000 for a kernel, 0x01000000 to 0x050fffff for staging buffers),
//! above the payload slots and scratch RAM (0x02000000 to 0x021fffff), and
//! far below the relocated U-Boot, its stack, heap and buffers (from about
//! 0x0eb00000 up). `at` is refused below 0x02200000 (vectors, early stack,
//! kernel area, boot loader hand-off words, payloads) and from 0x0e000000.
//!
//! Return code: 0 when done; 0xdead0300 bad arguments; 0xdead0301 the TLB
//! cannot be used as assumed (nothing beyond the self-test was read);
//! 0xdead0302 interrupted from the console (Ctrl-C or `q`, between points);
//! 0xdead0303 a write test could not restore its word.
//!
//! Writes: the DDR word `at`, only with `write` (saved and restored);
//! one TLB entry, Index, EntryHi, EntryLo, Context and EPC (restored); the
//! saved RAM exception vectors and Status (restored). BadVAddr and the
//! exception code of Cause keep the values of the last exception taken.

#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

use core::arch::{asm, global_asm};

use sfu_onboard::bare::{
    Args, cp0, mmio,
    trap::{self, Trap},
    uart::{self, Uart},
};
use sfu_onboard::out::Out;
use sfu_payload_common::parse_hex_u32;

const DDR_SIZE: u32 = 0x1000_0000;
const KSEG1: u32 = 0xa000_0000;
/// First window above the peripherals: the DDR alias written by the alias test.
const ALIAS: u32 = 0x2000_0000;
const LO_G: u32 = 1 << 8;
const LO_V: u32 = 1 << 9;
const LO_D: u32 = 1 << 10;
const LO_N: u32 = 1 << 11;
const TLB_ENTRIES: u32 = 64;
/// TLB entry borrowed by the program.
const SLOT: u32 = 63;
/// User-segment pages tried in turn for the mapping.
const VA_CHOICES: [u32; 4] = [0x7f00_0000, 0x7e00_0000, 0x7d00_0000, 0x0040_0000];
const AT_DEFAULT: u32 = 0x0600_0000;
const AT_MIN: u32 = 0x0220_0000;
const AT_MAX: u32 = 0x0e00_0000;
const MAX_POINTS: u32 = 4096;
const MAX_WORDS: usize = 8;
const MAX_MATCHES: usize = 4;
const MAX_SPANS: usize = 24;
const MAX_CANDIDATES: usize = 32;
const STATUS_TS: u32 = 1 << 21;

const RC_ARGS: u32 = 0xdead_0300;
const RC_TLB: u32 = 0xdead_0301;
const RC_INTERRUPTED: u32 = 0xdead_0302;
const RC_NOT_RESTORED: u32 = 0xdead_0303;

// TLB access, under test like the other coprocessor 0 operations beyond
// mfc0/mtc0: memwin_tlbr(i) reads entry i into EntryHi and EntryLo and
// returns EntryHi; memwin_tlbwi(i, hi, lo) writes entry i.
global_asm!(
    ".pushsection .isaprobe,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl memwin_tlbr",
    "memwin_tlbr:",
    "sll $8, $4, 8",
    "mtc0 $8, $0",
    "nop",
    "nop",
    ".word 0x42000001", // tlbr
    "nop",
    "nop",
    "mfc0 $2, $10",
    "nop",
    "jr $31",
    "nop",
    ".globl memwin_tlbwi",
    "memwin_tlbwi:",
    "sll $8, $4, 8",
    "mtc0 $8, $0",
    "nop",
    "mtc0 $5, $10",
    "nop",
    "mtc0 $6, $2",
    "nop",
    "nop",
    ".word 0x42000002", // tlbwi
    "nop",
    "nop",
    "addu $2, $0, $0",
    "jr $31",
    "nop",
    ".set pop",
    ".popsection",
);

// Store of a1 at a0, as a probe: the only store through the TLB window.
global_asm!(
    ".pushsection .text.memwin,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl memwin_sw",
    "memwin_sw:",
    "sw $5, 0($4)",
    "nop",
    "addu $2, $0, $0",
    "jr $31",
    "nop",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    fn memwin_tlbr(i: u32, a1: u32, a2: u32, a3: u32) -> u32;
    fn memwin_tlbwi(i: u32, hi: u32, lo: u32, a3: u32) -> u32;
    fn memwin_sw(addr: u32, v: u32, a2: u32, a3: u32) -> u32;
    fn _start();
}

macro_rules! cp0_reg {
    ($get:ident, $set:ident, $r:literal) => {
        fn $get() -> u32 {
            let v: u32;
            unsafe {
                asm!(".set push", ".set noreorder", ".set noat", concat!("mfc0 {0}, $", $r), "nop", ".set pop",
                     out(reg) v, options(nomem, nostack))
            };
            v
        }

        fn $set(v: u32) {
            unsafe {
                asm!(".set push", ".set noreorder", ".set noat", concat!("mtc0 {0}, $", $r), "nop", "nop", ".set pop",
                     in(reg) v, options(nostack))
            };
        }
    };
}

cp0_reg!(index, set_index, "0");
cp0_reg!(entrylo, set_entrylo, "2");
cp0_reg!(context, set_context, "4");
cp0_reg!(entryhi, set_entryhi, "10");
cp0_reg!(epc, set_epc, "14");

struct Opts {
    write: bool,
    high_test: bool,
    from: u32,
    to: u32,
    step: u32,
    off: u32,
    words: u32,
    at: u32,
    high: u32,
}

fn parse(args: &Args) -> Option<Opts> {
    let mut o = Opts {
        write: false,
        high_test: true,
        from: 0x2000_0000,
        to: 0x3fff_ffff,
        step: 0x0100_0000,
        off: 0,
        words: 4,
        at: AT_DEFAULT,
        high: 0x3000_0000,
    };
    let mut i = 0;
    while let Some(a) = args.get(i) {
        i += 1;
        if a == b"write" {
            o.write = true;
            continue;
        }
        if a == b"nohigh" {
            o.high_test = false;
            continue;
        }
        let eq = a.iter().position(|&c| c == b'=')?;
        let (key, val) = (&a[..eq], &a[eq + 1..]);
        if key == b"words" {
            if val.len() != 1 || !(b'1'..=b'8').contains(&val[0]) {
                return None;
            }
            o.words = (val[0] - b'0') as u32;
            continue;
        }
        let v = parse_hex_u32(val)?;
        match key {
            b"from" => o.from = v,
            b"to" => o.to = v,
            b"step" => o.step = v,
            b"off" => o.off = v,
            b"at" => o.at = if mmio::is_dram(v) { v & (DDR_SIZE - 1) } else { v },
            b"high" => o.high = v,
            _ => return None,
        }
    }
    let ok = o.from >= 0x2000_0000
        && o.to < 0x8000_0000
        && o.from <= o.to
        && o.step >= 4
        && o.step & 3 == 0
        && o.off & 3 == 0
        && o.off < o.step
        && o.from & 3 == 0
        && (o.to - o.from) / o.step < MAX_POINTS
        && (AT_MIN..AT_MAX).contains(&o.at)
        && o.at & 3 == 0
        && (0x2000_0000..0x8000_0000).contains(&o.high)
        && o.high & (DDR_SIZE - 1) == 0;
    if ok { Some(o) } else { None }
}

fn usage(u: &mut Uart) -> u32 {
    u.s("usage: go <load address> [from=<hex>] [to=<hex>] [step=<hex>] [off=<hex>] [words=<1-8>]").ln();
    u.s("       [write [at=<hex>] [high=<hex>] [nohigh]]").ln();
    u.s("  from >= 20000000, to <= 7fffffff, at most 4096 points, step and off multiples of 4, off < step,").ln();
    u.s("  at: DDR word from 2200000 to dffffff, high: multiple of 10000000 from 20000000").ln();
    RC_ARGS
}

/// DDR word at physical `pa` modulo 256 MiB, through KSEG1.
fn ddr(pa: u32) -> u32 {
    mmio::read32(KSEG1 | (pa & (DDR_SIZE - 1)))
}

fn fault(u: &mut Uart, t: &Trap) {
    u.s("fault ").s(trap::exc_name(t.exc_code())).s(" cause=").hex(t.cause).s(" epc=").hex(t.epc);
    u.s(" badvaddr=").hex(t.badvaddr);
}

/// The borrowed TLB entry and the page it maps.
struct Win {
    va: u32,
    page: u32,
    rw: bool,
    mapped: bool,
}

impl Win {
    fn map(&mut self, page: u32, rw: bool) -> Result<(), Trap> {
        if self.mapped && self.page == page && self.rw == rw {
            return Ok(());
        }
        self.mapped = false;
        let lo = page | LO_N | LO_V | LO_G | if rw { LO_D } else { 0 };
        trap::probe(memwin_tlbwi, [SLOT, self.va, lo, 0])?;
        self.page = page;
        self.rw = rw;
        self.mapped = true;
        Ok(())
    }

    /// Word at physical `pa`, through a read-only mapping.
    fn read32(&mut self, pa: u32) -> Result<u32, Trap> {
        self.map(pa & !0xfff, false)?;
        trap::read32(self.va | (pa & 0xfff))
    }

    /// Stores `v` at physical `pa` through the window. Only the first DDR
    /// alias is accepted; the page is mapped read-only again afterwards.
    fn alias_write32(&mut self, pa: u32, v: u32) -> Result<(), Option<Trap>> {
        if !(ALIAS..ALIAS + DDR_SIZE).contains(&pa) || pa & 3 != 0 {
            return Err(None);
        }
        self.map(pa & !0xfff, true).map_err(Some)?;
        let r = trap::probe(memwin_sw, [self.va | (pa & 0xfff), v, 0, 0]);
        let back = self.map(pa & !0xfff, false);
        r.map_err(Some)?;
        back.map_err(Some)
    }
}

struct Cp0Saved {
    index: u32,
    entryhi: u32,
    entrylo: u32,
    context: u32,
    epc: u32,
    entry: (u32, u32),
}

/// Reads entry `i`; EntryHi and EntryLo are overwritten.
fn tlb_read(i: u32) -> Result<(u32, u32), Trap> {
    let hi = trap::probe(memwin_tlbr, [i, 0, 0, 0])?;
    Ok((hi, entrylo()))
}

fn restore(u: &mut Uart, s: &Cp0Saved) -> bool {
    let w = trap::probe(memwin_tlbwi, [SLOT, s.entry.0, s.entry.1, 0]);
    let back = tlb_read(SLOT);
    set_index(s.index);
    set_entryhi(s.entryhi);
    set_entrylo(s.entrylo);
    set_context(s.context);
    set_epc(s.epc);
    let ok = w.is_ok() && matches!(back, Ok(e) if e == s.entry);
    u.s("TLB entry ").dec(SLOT).s(" written back (").hex(s.entry.0).s(" ").hex(s.entry.1).s("): ");
    u.s(if ok { "read back equal" } else { "READ BACK DIFFERENT" }).ln();
    u.s("Index, EntryHi, EntryLo, Context and EPC written back").ln();
    ok
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// The words of the DDR at the same address modulo 256 MiB.
    Same,
    /// The words of the DDR at that address xor this mask, and no other mask.
    Xor(u32),
    /// Other words.
    Other,
    /// The read raised this exception code.
    Fault(u32),
}

#[derive(Clone, Copy)]
struct Span {
    first: u32,
    last: u32,
    n: u32,
    class: Class,
}

struct Spans {
    list: [Span; MAX_SPANS],
    n: usize,
    dropped: u32,
}

impl Spans {
    fn add(&mut self, at: u32, class: Class) {
        if self.n > 0 && self.list[self.n - 1].class == class {
            let s = &mut self.list[self.n - 1];
            s.last = at;
            s.n += 1;
        } else if self.n < MAX_SPANS {
            self.list[self.n] = Span { first: at, last: at, n: 1, class };
            self.n += 1;
        } else {
            self.dropped += 1;
        }
    }
}

/// Masks of one or two address bits (2 to 27) under which the DDR holds
/// `w` at `pa`; at most MAX_MATCHES, and whether more exist.
fn search(pa: u32, w: &[u32], out: &mut [u32; MAX_MATCHES]) -> (usize, bool) {
    let mut n = 0;
    let mut more = false;
    let mut test = |m: u32, n: &mut usize, more: &mut bool| {
        let hit = w.iter().enumerate().all(|(k, &v)| ddr((pa + 4 * k as u32) ^ m) == v);
        if hit {
            if *n < MAX_MATCHES {
                out[*n] = m;
                *n += 1;
            } else {
                *more = true;
            }
        }
    };
    for b in 2..28 {
        test(1 << b, &mut n, &mut more);
    }
    if n == 0 {
        for b1 in 2..28 {
            for b2 in b1 + 1..28 {
                test((1 << b1) | (1 << b2), &mut n, &mut more);
            }
        }
    }
    (n, more)
}

fn scan(u: &mut Uart, win: &mut Win, o: &Opts, spans: &mut Spans, masks: &mut [u32; MAX_MATCHES]) -> bool {
    u.ln().s("scan: physical address, words read through the TLB, then the DDR words at the same").ln();
    u.s("address modulo 256 MiB (KSEG1), and on a difference the DDR addresses that hold them").ln();
    let mut nmasks = 0;
    let mut p = o.from;
    loop {
        let a = p.wrapping_add(o.off);
        u.s("  ").hex(a).s(" ");
        uart::flush();
        let mut w = [0u32; MAX_WORDS];
        let mut bad = None;
        for k in 0..o.words as usize {
            match win.read32(a.wrapping_add(4 * k as u32)) {
                Ok(v) => {
                    w[k] = v;
                    u.s(" ").hex(v);
                }
                Err(t) => {
                    bad = Some((k, t));
                    break;
                }
            }
        }
        cp0::set_status(trap::run_status());
        let words = &w[..o.words as usize];
        let class = if let Some((k, t)) = bad {
            u.s(" word ").dec(k as u32).s(": ");
            fault(u, &t);
            Class::Fault(t.exc_code())
        } else {
            let uniform = words.iter().all(|&v| v == words[0]);
            let same = words.iter().enumerate().all(|(k, &v)| ddr(a + 4 * k as u32) == v);
            if same {
                u.s("  = ddr ").hex(a & (DDR_SIZE - 1));
                if uniform {
                    u.s(" (uniform words)");
                }
                Class::Same
            } else {
                u.s("  != ddr ").hex(a & (DDR_SIZE - 1)).s(" (");
                for k in 0..words.len() {
                    if k > 0 {
                        u.s(" ");
                    }
                    u.hex(ddr(a + 4 * k as u32));
                }
                u.s(")");
                let mut found = [0u32; MAX_MATCHES];
                let (n, more) = search(a & (DDR_SIZE - 1), words, &mut found);
                if n == 0 {
                    u.s("; not at any 1- or 2-bit xor of the address");
                }
                for m in &found[..n] {
                    u.s("; = ddr ").hex((a & (DDR_SIZE - 1)) ^ m).s(" (xor ").hex(*m).s(")");
                }
                if more {
                    u.s("; more");
                }
                if uniform {
                    u.s(" (uniform words)");
                }
                if n == 1 && !more && !uniform {
                    let m = found[0];
                    if nmasks < MAX_MATCHES && !masks[..nmasks].contains(&m) {
                        masks[nmasks] = m;
                        nmasks += 1;
                    }
                    Class::Xor(m)
                } else {
                    Class::Other
                }
            }
        };
        u.ln();
        spans.add(a, class);
        if uart::interrupted() {
            u.s("interrupted").ln();
            return false;
        }
        if o.to - p < o.step {
            return true;
        }
        p += o.step;
    }
}

fn summary(u: &mut Uart, spans: &Spans, step: u32) {
    u.ln().s("summary (points every ").hex(step).s(")").ln();
    for s in &spans.list[..spans.n] {
        u.s("  ").hex(s.first).s("-").hex(s.last).s(" ").decw(s.n, 5).s(" point(s)  ");
        match s.class {
            Class::Same => u.s("same words as the DDR at the address modulo 256 MiB"),
            Class::Xor(m) => u.s("the DDR words at the address modulo 256 MiB xor ").hex(m),
            Class::Other => u.s("other words"),
            Class::Fault(c) => u.s("exception ").s(trap::exc_name(c)),
        };
        u.ln();
    }
    if spans.dropped > 0 {
        u.s("  ").dec(spans.dropped).s(" more point(s) not summarised").ln();
    }
}

fn verdict(u: &mut Uart, what: &str, reader: &str, got: Result<u32, Trap>, want: u32) {
    u.s("  ").s(what).s(" ").hex(want).s(", ").s(reader).s(" ");
    match got {
        Ok(v) => {
            u.s("reads ").hex(v).s(if v == want { ": same memory" } else { ": DIFFERENT" });
        }
        Err(t) => fault(u, &t),
    }
    u.ln();
}

/// Alias test on the DDR word `at`. Returns false if the word could not be
/// restored.
fn alias_test(u: &mut Uart, win: &mut Win, at: u32) -> bool {
    let k1 = KSEG1 | at;
    let al = ALIAS + at;
    u.ln().s("alias test: DDR word ").hex(at).s(" through KSEG1 (").hex(k1).s(") and through the TLB (").hex(al).s(")").ln();
    let orig = mmio::read32(k1);
    let first = win.read32(al);
    u.s("  KSEG1 reads ").hex(orig).s(", alias ");
    match first {
        Ok(v) => {
            u.s("reads ").hex(v);
        }
        Err(t) => fault(u, &t),
    }
    u.ln();
    if !matches!(first, Ok(v) if v == orig) {
        u.s("  the alias does not read the same word: nothing written").ln();
        return true;
    }
    let a = orig ^ 0x5a5a_a5a5;
    mmio::dram_write32(k1, a);
    let ra = win.read32(al);
    verdict(u, "KSEG1 write", "alias", ra, a);
    let b = orig ^ 0xa5a5_5a5a;
    match win.alias_write32(al, b) {
        Ok(()) => verdict(u, "alias write", "KSEG1", Ok(mmio::read32(k1)), b),
        Err(e) => {
            u.s("  alias write ").hex(b).s(": ");
            match e {
                Some(t) => fault(u, &t),
                None => {
                    u.s("refused");
                }
            };
            u.ln();
        }
    }
    // Back through the alias first, so that a cached copy, if the TLB
    // mapping were cached after all, holds the original word too.
    let via_alias = win.alias_write32(al, orig).is_ok();
    mmio::dram_write32(k1, orig);
    let back = mmio::read32(k1);
    let back_alias = win.read32(al);
    u.s("  restored ").hex(orig).s(if via_alias { " through the alias and KSEG1" } else { " through KSEG1" });
    u.s(": KSEG1 reads ").hex(back).s(", alias ");
    match back_alias {
        Ok(v) => {
            u.s("reads ").hex(v);
        }
        Err(t) => fault(u, &t),
    }
    u.ln();
    cp0::set_status(trap::run_status());
    back == orig
}

/// High window test. Returns false if the DDR word could not be restored.
fn high_test(u: &mut Uart, win: &mut Win, o: &Opts, found: &[u32]) -> bool {
    let at = o.at;
    let k1 = KSEG1 | at;
    let mut masks = [0u32; MAX_CANDIDATES];
    let mut n = 1;
    for b in 2..28 {
        masks[n] = 1 << b;
        n += 1;
    }
    for &m in found {
        if n < MAX_CANDIDATES && !masks[..n].contains(&m) {
            masks[n] = m;
            n += 1;
        }
    }
    u.ln().s("high window test: two patterns written in turn at DDR ").hex(at).s(" through KSEG1;").ln();
    u.s("words of the window read at ").hex(o.high).s(" + (").hex(at).s(" xor m), ").dec(n as u32);
    u.s(" values of m, before and after each pattern").ln();
    let orig = mmio::read32(k1);
    let (pa, pb) = (orig ^ 0x0f0f_f0f0, orig ^ 0xf0f0_0f0f);
    let mut before = [Ok(0u32); MAX_CANDIDATES];
    let mut after_a = [Ok(0u32); MAX_CANDIDATES];
    let mut after_b = [Ok(0u32); MAX_CANDIDATES];
    let addr = |m: u32| o.high + (at ^ m);
    for i in 0..n {
        before[i] = win.read32(addr(masks[i]));
    }
    mmio::dram_write32(k1, pa);
    for i in 0..n {
        after_a[i] = win.read32(addr(masks[i]));
    }
    mmio::dram_write32(k1, pb);
    for i in 0..n {
        after_b[i] = win.read32(addr(masks[i]));
    }
    mmio::dram_write32(k1, orig);
    let back = mmio::read32(k1);
    cp0::set_status(trap::run_status());
    u.s("  patterns ").hex(pa).s(" and ").hex(pb).s(", DDR word ").hex(orig).ln();
    let mut hits = 0;
    let mut quiet = 0;
    for i in 0..n {
        let a = addr(masks[i]);
        match (before[i], after_a[i], after_b[i]) {
            (Ok(x), Ok(y), Ok(z)) => {
                if y == pa && z == pb {
                    hits += 1;
                    u.s("  ").hex(a).s("  ").hex(x).s(" ").hex(y).s(" ").hex(z);
                    u.s("  follows the patterns: DDR ").hex(at).s(" is read here (xor ").hex(masks[i]).s(")").ln();
                } else if x != y || y != z {
                    u.s("  ").hex(a).s("  ").hex(x).s(" ").hex(y).s(" ").hex(z).s("  changes, not as the patterns").ln();
                } else {
                    quiet += 1;
                }
            }
            (r0, r1, r2) => {
                u.s("  ").hex(a).s("  ");
                let t = [r0, r1, r2].into_iter().find_map(|r| r.err()).unwrap();
                fault(u, &t);
                u.ln();
            }
        }
    }
    u.s("  ").dec(quiet).s(" candidate(s) unchanged by the patterns").ln();
    if hits == 0 {
        u.s("  DDR ").hex(at).s(" is not read at any candidate address of the window").ln();
    }
    u.s("  restored ").hex(orig).s(": KSEG1 reads ").hex(back).ln();
    back == orig
}

fn main(args: Args) -> u32 {
    let mut u = Uart;
    u.ln().s("memwin: physical memory from 0x20000000, through one TLB entry").ln();
    let Some(o) = parse(&args) else {
        return usage(&mut u);
    };
    u.s("range ").hex(o.from).s("-").hex(o.to).s(", step ").hex(o.step).s(", offset ").hex(o.off);
    u.s(", ").dec(o.words).s(" word(s) per point").ln();
    if o.write {
        u.s("write tests on DDR word ").hex(o.at).s(", high window ").hex(o.high);
        if !o.high_test {
            u.s(" (skipped)");
        }
        u.ln();
    } else {
        u.s("read only").ln();
    }

    // Before any exception: EPC and the TLB registers as U-Boot left them.
    let mut saved = Cp0Saved { index: index(), entryhi: entryhi(), entrylo: entrylo(), context: context(), epc: epc(), entry: (0, 0) };
    trap::install();
    let model = trap::probe(sfu_onboard::isa::p_break, [0; 4]);
    cp0::set_status(trap::run_status());
    match model {
        Err(t) if t.status & 2 == 0 => {}
        _ => {
            u.s("not the R3000 exception model: TLB layout unknown, nothing done").ln();
            set_epc(saved.epc);
            trap::uninstall();
            return RC_TLB;
        }
    }

    let mut vpns = [0u32; TLB_ENTRIES as usize];
    for i in 0..TLB_ENTRIES {
        match tlb_read(i) {
            Ok(e) => {
                vpns[i as usize] = e.0 >> 12;
                if i == SLOT {
                    saved.entry = e;
                }
            }
            Err(t) => {
                u.s("tlbr of entry ").dec(i).s(" raised ").s(trap::exc_name(t.exc_code())).s(": nothing done").ln();
                set_index(saved.index);
                set_entryhi(saved.entryhi);
                set_entrylo(saved.entrylo);
                set_context(saved.context);
                set_epc(saved.epc);
                trap::uninstall();
                return RC_TLB;
            }
        }
    }
    set_entryhi(saved.entryhi);
    set_entrylo(saved.entrylo);
    let va = VA_CHOICES
        .iter()
        .copied()
        .find(|&v| (0..TLB_ENTRIES as usize).all(|i| i == SLOT as usize || vpns[i] != v >> 12));
    u.s("Index ").hex(saved.index).s(", EntryHi ").hex(saved.entryhi).s(", EntryLo ").hex(saved.entrylo);
    u.s(", entry ").dec(SLOT).s(" ").hex(saved.entry.0).s(" ").hex(saved.entry.1).s(" saved").ln();
    let Some(va) = va else {
        u.s("every candidate page is held by another TLB entry: nothing done").ln();
        restore(&mut u, &saved);
        trap::uninstall();
        return RC_TLB;
    };
    let mut win = Win { va, page: 0, rw: false, mapped: false };

    // Self-test: the page of this program, through the TLB and through KSEG1.
    let own = (_start as *const () as usize as u32) & 0x1fff_f000;
    u.s("self-test: entry ").dec(SLOT).s(" maps ").hex(va).s(" to ").hex(own).s(" (EntryLo N V G): ");
    let mut ok = true;
    for k in 0..4 {
        match win.read32(own + 4 * k) {
            Ok(v) if v == mmio::read32(KSEG1 | (own + 4 * k)) => {}
            Ok(v) => {
                u.s("word ").dec(k).s(" reads ").hex(v).s(" instead of ").hex(mmio::read32(KSEG1 | (own + 4 * k))).s(" ");
                ok = false;
                break;
            }
            Err(t) => {
                fault(&mut u, &t);
                u.s(" ");
                ok = false;
                break;
            }
        }
    }
    cp0::set_status(trap::run_status());
    let mut rc = 0;
    if !ok {
        u.s("FAILED: the TLB layout assumed here does not hold, nothing else is read").ln();
        rc = RC_TLB;
    } else {
        u.s("same words as KSEG1").ln();
        let mut spans = Spans { list: [Span { first: 0, last: 0, n: 0, class: Class::Same }; MAX_SPANS], n: 0, dropped: 0 };
        let mut masks = [0u32; MAX_MATCHES];
        let done = scan(&mut u, &mut win, &o, &mut spans, &mut masks);
        summary(&mut u, &spans, o.step);
        if !done {
            rc = RC_INTERRUPTED;
        } else if o.write {
            let nm = masks.iter().position(|&m| m == 0).unwrap_or(MAX_MATCHES);
            if !alias_test(&mut u, &mut win, o.at) {
                rc = RC_NOT_RESTORED;
            }
            if rc == 0 && o.high_test && !high_test(&mut u, &mut win, &o, &masks[..nm]) {
                rc = RC_NOT_RESTORED;
            }
        }
    }

    u.ln();
    let tlb_ok = restore(&mut u, &saved);
    let ts = cp0::status() & STATUS_TS != 0 && trap::original_status() & STATUS_TS == 0;
    if ts {
        u.s("Status.TS is set: the TLB has shut down (two matching entries)").ln();
    }
    let traps = trap::count();
    trap::uninstall();
    u.s("done: ").dec(traps).s(" exceptions taken; vectors and Status restored").ln();
    if rc == 0 && (!tlb_ok || ts) { RC_TLB } else { rc }
}

sfu_onboard::bare_main!(main);
