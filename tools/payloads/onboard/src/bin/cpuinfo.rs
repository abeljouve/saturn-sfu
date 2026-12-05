//! `cpuinfo`: identity of the CPU and of the SoC, measured.
//!
//! ```text
//! loadx a2010000
//! go a2010000            everything below
//! go a2010000 quick      registers only, no timing and no TLB probe
//! ```
//!
//! 1. Coprocessor 0 registers 0 to 31 (select 0), Config select 1 to 3,
//!    EBase, and the 32 Lexra coprocessor 0 registers (`mflxc0`), each read
//!    under the trap handler: a register the core does not have shows the
//!    exception it raised.
//! 2. Exception model (EXL set on entry or not).
//! 3. Rate of Count, measured against the UART character time; ticks of a
//!    three-instruction loop run from the cache, which tells whether Count
//!    runs at the CPU clock.
//! 4. TLB size: entries written with invalid (V = 0) tags through
//!    Index = i << 8 (R3000 layout) until the index wraps; every entry is
//!    restored afterwards. Skipped on the MIPS32 exception model.
//! 5. Data-cache size and line size, instruction-cache size, from access
//!    times (Count ticks) over growing footprints. The code that is timed is
//!    generated in scratch RAM with fixed contents (see `bare::SCRATCH`), so
//!    no cache maintenance instruction is used.
//! 6. The readable SoC registers of `regs/` and a few memory landmarks (boot
//!    ROM, OTP, boot SRAM), each read under the trap handler.
//!
//! Writes: scratch RAM, the saved RAM exception vectors, Status (restored),
//! TLB entries (restored), EntryHi and Index (restored). Nothing else.

#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

use core::arch::global_asm;

use sfu_onboard::bare::{
    Args, SCRATCH_CODE, SCRATCH_DWALK, SCRATCH_DWALK_SIZE, SCRATCH_IBLOCK, cp0, mmio, trap, uart::{self, Uart},
    uncached,
};
use sfu_onboard::out::Out;
use sfu_onboard::regs::REGS;

// Register reads, one 16-byte slot each, reached through a computed jump
// (`jr`, so `ra` still points to the caller): slots 0..31 = mfc0 $n,
// 32..34 = Config sel 1..3, 35 = EBase (15 sel 1), 36..67 = mflxc0 $n.
// TLB access: tlb_read(i) returns EntryHi of entry i and leaves EntryLo in
// the word at a1; tlb_write(i, hi, lo).
global_asm!(
    ".pushsection .isaprobe,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".balign 16",
    ".globl cp0_read",
    "cp0_read:",
    "lui $8, %hi(cp0_slots)",
    "addiu $8, $8, %lo(cp0_slots)",
    "sll $9, $4, 4",
    "addu $8, $8, $9",
    "jr $8",
    "nop",
    ".balign 16",
    "cp0_slots:",
    ".irp r,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31",
    ".word 0x40020000 | (\\r << 11)",
    "nop",
    "jr $31",
    "nop",
    ".endr",
    ".irp s,1,2,3",
    ".word 0x40028000 | \\s",
    "nop",
    "jr $31",
    "nop",
    ".endr",
    ".word 0x40027801",
    "nop",
    "jr $31",
    "nop",
    ".irp r,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31",
    ".word 0x40620000 | (\\r << 11)",
    "nop",
    "jr $31",
    "nop",
    ".endr",
    ".globl tlb_read",
    "tlb_read:",
    "sll $8, $4, 8",
    "mtc0 $8, $0",
    "nop",
    "nop",
    ".word 0x42000001", // tlbr
    "nop",
    "nop",
    "mfc0 $8, $2",
    "nop",
    "sw $8, 0($5)",
    "mfc0 $2, $10",
    "nop",
    "jr $31",
    "nop",
    ".globl tlb_write",
    "tlb_write:",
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

unsafe extern "C" {
    fn cp0_read(slot: u32, a1: u32, a2: u32, a3: u32) -> u32;
    fn tlb_read(i: u32, lo_out: u32, a2: u32, a3: u32) -> u32;
    fn tlb_write(i: u32, hi: u32, lo: u32, a3: u32) -> u32;
}

const CP0_NAMES: [&str; 32] = [
    "Index", "Random", "EntryLo", "EntryLo1", "Context", "PageMask", "Wired", "HWREna", "BadVAddr", "Count",
    "EntryHi", "Compare", "Status", "Cause", "EPC", "PRId", "Config", "LLAddr", "WatchLo", "WatchHi", "CCTL", "-",
    "-", "Debug", "DEPC", "PerfCnt", "ErrCtl", "CacheErr", "TagLo", "TagHi", "ErrorEPC", "DESAVE",
];

fn lexra_name(r: u32) -> &'static str {
    match r {
        0 => "ESTATUS",
        1 => "ECAUSE",
        2 => "INTVEC",
        3 => "CVSTAG",
        4 => "BPCTL",
        5 => "WMPCTL",
        6 => "WMPSTATUS",
        7 => "WMPVADDR",
        8 => "TLPTR",
        19 => "WMPEXTRAMASK",
        20 => "CCTL",
        _ => "-",
    }
}

fn show_read(u: &mut Uart, r: Result<u32, trap::Trap>) {
    match r {
        Ok(v) => {
            u.x(v);
        }
        Err(t) => {
            u.s("trap ").s(trap::exc_name(t.exc_code()));
        }
    }
}

type Kernel = unsafe extern "C" fn(u32, u32, u32) -> u32;

/// D-walk kernel: a0 = start, a1 = end, a2 = stride; returns Count ticks.
const DWALK: [u32; 12] = [
    0x400a_4800, 0, 0x8c88_0000, 0x0086_2021, 0x0085_482b, 0x1520_fffc, 0, 0x4002_4800, 0, 0x004a_1023, 0x03e0_0008, 0,
];
/// Loop kernel: a0 iterations of `addiu ; bne ; nop`; returns Count ticks.
const LOOP: [u32; 10] = [0x400a_4800, 0, 0x2484_ffff, 0x1480_fffe, 0, 0x4002_4800, 0, 0x004a_1023, 0x03e0_0008, 0];
const IBLOCK_WORDS: u32 = 0x8000;

fn put_code(at: u32, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        mmio::dram_write32(uncached(at) + 4 * i as u32, *w);
    }
}

fn kernel(at: u32) -> Kernel {
    unsafe { core::mem::transmute::<usize, Kernel>(at as usize) }
}

fn main(args: Args) -> u32 {
    let mut u = Uart;
    let quick = args.get(0) == Some(b"quick");
    u.ln().s("cpuinfo").ln();
    trap::install();

    u.ln().s("coprocessor 0 (select 0), read under the trap handler").ln();
    for r in 0..32u32 {
        u.s("  $").decw(r, 2).s(" ").pad(CP0_NAMES[r as usize], 10);
        show_read(&mut u, trap::probe(cp0_read, [r, 0, 0, 0]));
        cp0::set_status(trap::run_status());
        u.ln();
    }
    for (slot, name) in [(32, "Config1"), (33, "Config2"), (34, "Config3"), (35, "EBase")] {
        u.s("  ").pad(name, 14);
        show_read(&mut u, trap::probe(cp0_read, [slot, 0, 0, 0]));
        u.ln();
    }
    u.s("Lexra coprocessor 0 (mflxc0)").ln();
    for r in 0..32u32 {
        u.s("  $").decw(r, 2).s(" ").pad(lexra_name(r), 13);
        show_read(&mut u, trap::probe(cp0_read, [36 + r, 0, 0, 0]));
        u.ln();
    }

    let exl = match trap::probe(sfu_onboard::isa::p_break, [0; 4]) {
        Err(t) => {
            let exl = t.status & 2 != 0;
            u.s("exception model: ").s(if exl { "MIPS32 (EXL set on entry)" } else { "R3000 (no EXL on entry)" });
            u.s(", break gave ").s(trap::exc_name(t.exc_code())).ln();
            exl
        }
        Ok(_) => {
            u.s("break did not trap").ln();
            true
        }
    };

    if !quick {
        timing(&mut u);
        if exl {
            u.s("TLB probe skipped: MIPS32 exception model, see Config1 bits 30..25").ln();
        } else {
            tlb(&mut u);
        }
        caches(&mut u);
    }
    soc(&mut u);
    trap::uninstall();
    u.ln().s("done; vectors, Status and TLB restored").ln();
    0
}

fn timing(u: &mut Uart) {
    u.ln().s("time base").ln();
    let c0 = cp0::count();
    for _ in 0..1000 {
        unsafe { core::arch::asm!("nop") };
    }
    let c1 = cp0::count();
    u.s("  Count ").s(if c1 != c0 { "runs" } else { "does not move" }).ln();
    u.s("  UART0 CFG ").x(uart::cfg()).s(", ").dec(uart::baud()).s(" baud with a 125 MHz peripheral clock").ln();
    u.s("  calibration, 128 characters: ");
    let hz = cp0::calibrate(128);
    u.ln();
    match hz {
        Some(hz) => {
            u.s("  Count rate ").dec(hz / 1000).s(" kHz (UART reference, +-1%)").ln();
        }
        None => {
            u.s("  Count rate not measured").ln();
        }
    }
    put_code(SCRATCH_CODE + 0x100, &LOOP);
    let k = kernel(SCRATCH_CODE + 0x100);
    let n = 100_000;
    unsafe { k(1000, 0, 0) };
    let t = unsafe { k(n, 0, 0) };
    u.s("  cached loop of 3 instructions: ").dec(t / n).s(".").dec((t % n) * 100 / n).s(" ticks per iteration");
    u.s(" (3 if Count runs at the CPU clock and the core issues one instruction per cycle)").ln();
    if let Some(hz) = hz {
        if t > 0 {
            let cpu = (hz as u64 * 3 * n as u64 / t as u64) as u32;
            u.s("  CPU clock if one instruction per cycle: ").dec(cpu / 1000).s(" kHz").ln();
        }
    }
}

fn tlb(u: &mut Uart) {
    u.ln().s("TLB (R3000 layout: Index bits 13..8, one EntryLo)").ln();
    let lo_word = sfu_onboard::bare::SCRATCH_RW + 0x100;
    let hi0 = trap::probe(cp0_read, [10, 0, 0, 0]);
    let idx0 = trap::probe(cp0_read, [0, 0, 0, 0]);
    let mut saved = [(0u32, 0u32); 64];
    for (i, s) in saved.iter_mut().enumerate() {
        match trap::probe(tlb_read, [i as u32, lo_word, 0, 0]) {
            Ok(hi) => *s = (hi, unsafe { (lo_word as *const u32).read_volatile() }),
            Err(t) => {
                u.s("  tlbr traps (").s(trap::exc_name(t.exc_code())).s("), probe skipped").ln();
                return;
            }
        }
    }
    let tag = |i: u32| 0x0010_0000 + (i << 12);
    let mut ok = true;
    for i in 0..128u32 {
        if trap::probe(tlb_write, [i, tag(i), 0, 0]).is_err() {
            ok = false;
            break;
        }
    }
    let first = trap::probe(tlb_read, [0, lo_word, 0, 0]);
    for (i, s) in saved.iter().enumerate() {
        let _ = trap::probe(tlb_write, [i as u32, s.0, s.1, 0]);
    }
    if let Ok(h) = hi0 {
        let _ = trap::probe(tlb_write_entryhi, [h, 0, 0, 0]);
    }
    let _ = idx0;
    if !ok {
        u.s("  tlbwi traps, probe abandoned (entries restored)").ln();
        return;
    }
    match first {
        Ok(h) if h & 0xffff_f000 >= tag(0) && h & 0xffff_f000 <= tag(127) => {
            let j = (h - tag(0)) >> 12;
            if j == 0 {
                u.s("  at least 128 entries (no wrap of the index)").ln();
            } else {
                u.s("  ").dec(128 - j).s(" entries (index wraps; entries restored)").ln();
            }
        }
        Ok(h) => {
            u.s("  unexpected EntryHi ").x(h).s(" read back; size unknown").ln();
        }
        Err(_) => {
            u.s("  read back failed").ln();
        }
    }
}

global_asm!(
    ".pushsection .isaprobe,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".globl tlb_write_entryhi",
    "tlb_write_entryhi:",
    "mtc0 $4, $10",
    "nop",
    "nop",
    "jr $31",
    "nop",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    fn tlb_write_entryhi(v: u32, a1: u32, a2: u32, a3: u32) -> u32;
}

/// Ticks per access of a walk, after two warming passes.
fn walk(k: Kernel, start: u32, size: u32, stride: u32) -> u32 {
    let end = start + size;
    unsafe {
        k(start, end, stride);
        k(start, end, stride);
        let t = k(start, end, stride);
        let n = size / stride;
        t * 10 / n.max(1)
    }
}

fn tenths(u: &mut Uart, v: u32) {
    u.decw(v / 10, 4).s(".").dec(v % 10);
}

fn caches(u: &mut Uart) {
    u.ln().s("caches, Count ticks per access (tenths)").ln();
    put_code(SCRATCH_CODE, &DWALK);
    let k = kernel(SCRATCH_CODE);

    u.s("  data, stride 32, footprint KiB:").ln();
    let mut base = 0;
    let mut dsize = 0;
    let mut kib = 4;
    while kib <= 512 {
        let t = walk(k, SCRATCH_DWALK, kib * 1024, 32);
        if base == 0 {
            base = t;
        }
        u.s("   ").decw(kib, 4).s(" KiB ");
        tenths(u, t);
        u.ln();
        if dsize == 0 && t > base + base / 2 {
            dsize = kib / 2;
        }
        kib *= 2;
    }
    let lines = SCRATCH_DWALK_SIZE / 1024;
    u.s("  data, ").dec(lines).s(" KiB footprint, stride bytes:").ln();
    let mut line = 0;
    let mut per = [0u32; 6];
    for (i, stride) in [4u32, 8, 16, 32, 64, 128].iter().enumerate() {
        let t = walk(k, SCRATCH_DWALK, SCRATCH_DWALK_SIZE & !0xfff, *stride);
        per[i] = t;
        u.s("   ").decw(*stride, 4).s(" B   ");
        tenths(u, t);
        u.ln();
    }
    let top = per[5];
    for (i, stride) in [4u32, 8, 16, 32, 64, 128].iter().enumerate() {
        // Only meaningful if the time per access grows with the stride.
        if line == 0 && top > per[0] + per[0] / 2 && per[i] * 10 >= top * 9 {
            line = *stride;
        }
    }

    // Instruction cache: a block of nops ending in `jr ra ; nop`, entered at
    // its end minus the footprint.
    for i in 0..IBLOCK_WORDS {
        mmio::dram_write32(uncached(SCRATCH_IBLOCK) + 4 * i, 0);
    }
    mmio::dram_write32(uncached(SCRATCH_IBLOCK) + 4 * IBLOCK_WORDS, 0x03e0_0008);
    mmio::dram_write32(uncached(SCRATCH_IBLOCK) + 4 * IBLOCK_WORDS + 4, 0);
    u.s("  instructions, footprint KiB, ticks per instruction:").ln();
    let end = SCRATCH_IBLOCK + 4 * IBLOCK_WORDS;
    let mut ibase = 0;
    let mut isize = 0;
    let mut kib = 4;
    while kib <= 128 {
        let f = kernel(end - kib * 1024);
        let n = kib * 256;
        unsafe {
            f(0, 0, 0);
            let t0 = cp0::count();
            f(0, 0, 0);
            let t = cp0::count().wrapping_sub(t0);
            let per = t * 10 / n;
            if ibase == 0 {
                ibase = per;
            }
            u.s("   ").decw(kib, 4).s(" KiB ");
            tenths(u, per);
            u.ln();
            if isize == 0 && per > ibase + ibase / 2 {
                isize = kib / 2;
            }
        }
        kib *= 2;
    }
    u.s("  estimates: data cache ");
    if dsize == 0 { u.s("no knee up to 512 KiB") } else { u.dec(dsize).s(" KiB") };
    u.s(", line ");
    if line == 0 { u.s("unknown") } else { u.dec(line).s(" B") };
    u.s(", instruction cache ");
    if isize == 0 { u.s("no knee up to 128 KiB") } else { u.dec(isize).s(" KiB") };
    u.ln();
}

fn soc(u: &mut Uart) {
    u.ln().s("SoC registers (regs/ca8271a), read under the trap handler").ln();
    for r in REGS.iter() {
        u.s("  ").pad(r.block, 15).pad(r.name, 12).x(r.addr).s("  ");
        show_read(u, trap::read32(r.addr));
        u.ln();
    }
    u.ln().s("memory landmarks").ln();
    for (name, a) in [
        ("boot ROM 0x1fc00000", 0xbfc0_0000u32),
        ("boot ROM end - 4", 0xbfc1_fffc),
        ("OTP 0x1a000030", 0xba00_0030),
        ("OTP 0x1a00008c", 0xba00_008c),
        ("boot SRAM 0x18055000", 0xb805_5000),
        ("BL2 OTP copy 0x1807fc30", 0xb807_fc30),
        ("chip revision 0x1205fffc", 0xb205_fffc),
    ] {
        u.s("  ").pad(name, 26);
        show_read(u, trap::read32(a));
        u.ln();
    }
}

sfu_onboard::bare_main!(main);
