//! Probe program of the second Taroko core.
//!
//! Loaded by the first core at physical 0x02000000 and entered by the boot stub at
//! 0xa0000000: the address translation unit of the second core shows that DRAM at its
//! physical 0. Code, stack and report are all reached through KSEG1, so nothing depends
//! on a cache until the cache phase is asked for. Status.BEV stays set: an exception
//! lands in the stub, which records it in the SRAM.
//!
//! The report is an array of 32-bit words at 0xa0080000 (first core: `md.l a2080000`).
//! Each published value is one aligned word, so a reader never sees half an update.
//! Word 11 is an input: the first core writes the flags there before it releases the core.

#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

use core::arch::global_asm;

const REPORT: *mut u32 = 0xa008_0000 as *mut u32;

const R_MAGIC: usize = 0;
const R_PHASE: usize = 1;
const R_PRID: usize = 2;
const R_STATUS: usize = 3;
const R_CAUSE: usize = 4;
const R_CCTL: usize = 5;
const R_CONFIG: usize = 6;
const R_COUNT0: usize = 7;
const R_ITER: usize = 8;
/// Count extended to 64 bits, shifted right by 8.
const R_TICKS: usize = 9;
const R_COUNT: usize = 10;
const R_FLAGS: usize = 11;
const R_LXC0: usize = 12; // 12..14: Lexra registers $3, $4, $10
const R_CCTL_AFTER: usize = 15;
const R_SPIN_UNCACHED: usize = 16;
const R_SPIN_CACHED: usize = 17;
const R_SP: usize = 18;
const R_DPROBE: usize = 20; // 20..27
const R_IPROBE: usize = 30; // 30..36

const FLAG_LEXRA: u32 = 1;
const FLAG_CACHE: u32 = 2;

const MAGIC: u32 = 0x5045_5031; // "PEP1"

/// Scratch for the data cache probe, 512 KiB into the window, cached view.
const DBUF_KSEG0: u32 = 0x8010_0000;
/// Scratch for the instruction cache probe: written uncached, run cached.
const IBUF_KSEG1: u32 = 0xa014_0000;
const IBUF_KSEG0: u32 = 0x8014_0000;
const LINE: u32 = 32;
const SPIN_TURNS: u32 = 100_000;
const PASSES: u32 = 4;

global_asm!(
    ".pushsection .text.entry,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl _start",
    "_start:",
    "lui $29, 0xa010",            // stack: top of the first MiB of the window, uncached
    "addiu $29, $29, -32",
    "lui $9, %hi(__bss_start)",
    "addiu $9, $9, %lo(__bss_start)",
    "lui $10, %hi(__bss_end)",
    "addiu $10, $10, %lo(__bss_end)",
    "1: beq $9, $10, 2f",
    "nop",
    "sw $0, 0($9)",
    "b 1b",
    "addiu $9, $9, 4",
    "2: jal probe_main",
    "nop",
    "3: b 3b",
    "nop",
    ".set pop",
    ".popsection",
    ".pushsection .text.leaf,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    // Coprocessor 0 reads, one leaf function per register.
    ".globl cp0_prid",
    "cp0_prid: mfc0 $2, $15",
    "jr $31",
    "nop",
    ".globl cp0_status",
    "cp0_status: mfc0 $2, $12",
    "jr $31",
    "nop",
    ".globl cp0_cause",
    "cp0_cause: mfc0 $2, $13",
    "jr $31",
    "nop",
    ".globl cp0_cctl",
    "cp0_cctl: mfc0 $2, $20",
    "jr $31",
    "nop",
    ".globl cp0_config",
    "cp0_config: mfc0 $2, $16",
    "jr $31",
    "nop",
    ".globl cp0_count",
    "cp0_count: mfc0 $2, $9",
    "jr $31",
    "nop",
    ".globl get_sp",
    "get_sp: jr $31",
    "addu $2, $29, $0",
    // Lexra coprocessor 0 moves (mflxc0 $2, $n): COP0 with rs = 3.
    ".globl lxc0_3",
    "lxc0_3: .word 0x40621800",
    "jr $31",
    "nop",
    ".globl lxc0_4",
    "lxc0_4: .word 0x40622000",
    "jr $31",
    "nop",
    ".globl lxc0_10",
    "lxc0_10: .word 0x40625000",
    "jr $31",
    "nop",
    // void cctl_pulse(u32 bits): clears then sets the given operation bits of CCTL.
    // An operation of this register starts when its bit goes from 0 to 1.
    ".globl cctl_pulse",
    "cctl_pulse: mfc0 $8, $20",
    "nop",
    "or $9, $8, $4",
    "xor $9, $9, $4",
    "mtc0 $9, $20",
    "nop",
    "nop",
    "or $9, $9, $4",
    "mtc0 $9, $20",
    "nop",
    "nop",
    "jr $31",
    "nop",
    // u32 spin(u32 turns): Count ticks taken by a three-instruction loop.
    ".balign 32",
    ".globl spin",
    "spin: mfc0 $8, $9",
    "nop",
    "1: addiu $4, $4, -1",
    "bne $4, $0, 1b",
    "nop",
    "mfc0 $2, $9",
    "nop",
    "jr $31",
    "subu $2, $2, $8",
    // u32 dprobe(u32 base, u32 bytes, u32 passes): Count ticks to read one word per
    // 32-byte line of the range, `passes` times.
    ".balign 32",
    ".globl dprobe",
    "dprobe: mfc0 $8, $9",
    "nop",
    "1: addu $9, $4, $0",
    "addu $10, $4, $5",
    "2: lw $11, 0($9)",
    "addiu $9, $9, 32",
    "bne $9, $10, 2b",
    "nop",
    "addiu $6, $6, -1",
    "bne $6, $0, 1b",
    "nop",
    "mfc0 $2, $9",
    "nop",
    "jr $31",
    "subu $2, $2, $8",
    // u32 iprobe(u32 base, u32 passes): Count ticks to call the code at `base`
    // `passes` times. That code only uses `j`, `nop` and `jr $31`.
    ".balign 32",
    ".globl iprobe",
    "iprobe: addu $15, $31, $0",
    "mfc0 $8, $9",
    "nop",
    "1: jalr $4",
    "nop",
    "addiu $5, $5, -1",
    "bne $5, $0, 1b",
    "nop",
    "mfc0 $2, $9",
    "nop",
    "jr $15",
    "subu $2, $2, $8",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    fn cp0_prid() -> u32;
    fn cp0_status() -> u32;
    fn cp0_cause() -> u32;
    fn cp0_cctl() -> u32;
    fn cp0_config() -> u32;
    fn cp0_count() -> u32;
    fn get_sp() -> u32;
    fn lxc0_3() -> u32;
    fn lxc0_4() -> u32;
    fn lxc0_10() -> u32;
    fn cctl_pulse(bits: u32);
    fn spin(turns: u32) -> u32;
    fn dprobe(base: u32, bytes: u32, passes: u32) -> u32;
    fn iprobe(base: u32, passes: u32) -> u32;
}

fn put(index: usize, value: u32) {
    // SAFETY: the report area is DRAM of the window, outside the image and the stack.
    unsafe { REPORT.add(index).write_volatile(value) }
}

fn get(index: usize) -> u32 {
    unsafe { REPORT.add(index).read_volatile() }
}

/// The same function through KSEG0: fetched through the instruction cache.
fn cached<F: Copy>(f: F) -> F {
    // SAFETY: F is a function pointer type, 32 bits wide on this target.
    unsafe {
        let addr = core::mem::transmute_copy::<F, u32>(&f);
        let moved = (addr & 0x1fff_ffff) | 0x8000_0000;
        core::mem::transmute_copy::<u32, F>(&moved)
    }
}

fn cache_phase() {
    // Whole-cache invalidation: bit 1 for instructions, bit 0 for data (no write back:
    // nothing was ever written through the data cache).
    unsafe {
        cctl_pulse(2);
        cctl_pulse(1);
    }
    put(R_CCTL_AFTER, unsafe { cp0_cctl() });
    put(R_PHASE, 0x30);
    put(R_SPIN_UNCACHED, unsafe { spin(SPIN_TURNS) });
    put(R_PHASE, 0x31);
    let spin_cached = cached(spin as unsafe extern "C" fn(u32) -> u32);
    put(R_SPIN_CACHED, unsafe { spin_cached(SPIN_TURNS) });
    put(R_PHASE, 0x32);

    // Data cache: 4 KiB to 256 KiB, one warm-up pass then four timed ones.
    let dprobe_cached = cached(dprobe as unsafe extern "C" fn(u32, u32, u32) -> u32);
    let mut i = 0;
    while i < 7 {
        let bytes = 4096u32 << i;
        unsafe {
            cctl_pulse(1);
            dprobe_cached(DBUF_KSEG0, bytes, 1);
            put(R_DPROBE + i, dprobe_cached(DBUF_KSEG0, bytes, PASSES));
        }
        i += 1;
    }
    put(R_PHASE, 0x33);

    // Instruction cache: a chain of `j next line ; nop`, one per 32-byte line, ended by
    // `jr $31 ; nop`. Written through KSEG1, run through KSEG0.
    let iprobe_cached = cached(iprobe as unsafe extern "C" fn(u32, u32) -> u32);
    let mut i = 0;
    while i < 7 {
        let bytes = 4096u32 << i;
        let lines = bytes / LINE;
        let mut n = 0;
        while n < lines {
            let at = (IBUF_KSEG1 + n * LINE) as *mut u32;
            let next = IBUF_KSEG0 + (n + 1) * LINE;
            let first = if n + 1 == lines { 0x03e0_0008 } else { 0x0800_0000 | ((next & 0x0fff_ffff) >> 2) };
            unsafe {
                at.write_volatile(first);
                at.add(1).write_volatile(0);
            }
            n += 1;
        }
        unsafe {
            cctl_pulse(2);
            iprobe_cached(IBUF_KSEG0, 1);
            put(R_IPROBE + i, iprobe_cached(IBUF_KSEG0, PASSES));
        }
        i += 1;
    }
    put(R_PHASE, 0x34);
}

#[unsafe(no_mangle)]
extern "C" fn probe_main() -> ! {
    let flags = get(R_FLAGS);
    put(R_MAGIC, MAGIC);
    put(R_PHASE, 0x10);
    unsafe {
        put(R_PRID, cp0_prid());
        put(R_STATUS, cp0_status());
        put(R_CAUSE, cp0_cause());
        put(R_COUNT0, cp0_count());
        put(R_SP, get_sp());
        put(R_PHASE, 0x11);
        put(R_CCTL, cp0_cctl());
        put(R_PHASE, 0x12);
        put(R_CONFIG, cp0_config());
    }
    put(R_PHASE, 0x20);
    if flags & FLAG_LEXRA != 0 {
        unsafe {
            put(R_LXC0, lxc0_3());
            put(R_PHASE, 0x21);
            put(R_LXC0 + 1, lxc0_4());
            put(R_PHASE, 0x22);
            put(R_LXC0 + 2, lxc0_10());
        }
        put(R_PHASE, 0x23);
    }
    if flags & FLAG_CACHE != 0 {
        cache_phase();
    }
    put(R_PHASE, 0x40);

    let mut iter: u32 = 0;
    let mut last = unsafe { cp0_count() };
    let mut high: u32 = 0;
    loop {
        let now = unsafe { cp0_count() };
        if now < last {
            high = high.wrapping_add(1);
        }
        last = now;
        iter = iter.wrapping_add(1);
        put(R_ITER, iter);
        put(R_TICKS, (high << 24) | (now >> 8));
        put(R_COUNT, now);
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    put(R_PHASE, 0xdead);
    loop {}
}
