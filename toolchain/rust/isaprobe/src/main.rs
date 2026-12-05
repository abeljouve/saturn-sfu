//! isaprobe: run candidate instructions one by one on a little-endian MIPS
//! Linux system and report, for each, whether the core executes it, traps
//! (SIGILL, SIGTRAP, SIGSEGV...) or executes it with other semantics.
//!
//! Every probe is a leaf function in the `.isaprobe` section: v0 = result,
//! return with `jr ra`. When a probe faults, the signal handler sets
//! v0 = 0xdead0000 | signal and resumes at ra, so the probe "returns" with
//! the fault recorded.
//!
//! On a Lexra Radiax core, `rdhwr v1,$29` has the encoding of the Radiax
//! store `swp.c0` through `$zero`: expect SIGSEGV rather than SIGILL there.
//!
//! The harness is ordinary Rust (std, static musl): it needs ll/sc, sync and
//! mflxc0 $8 (thread pointer) to work, which a freestanding MIPS I probe
//! written in C can establish first.

#![feature(asm_experimental_arch)]

use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

macro_rules! probe {
    ($name:ident, $body:expr) => {
        core::arch::global_asm!(concat!(
            ".section .isaprobe,\"ax\",@progbits\n",
            ".balign 8\n",
            ".globl ", stringify!($name), "\n",
            ".type ", stringify!($name), ",@function\n",
            ".ent ", stringify!($name), "\n",
            stringify!($name), ":\n",
            ".set push\n.set noreorder\n.set nomacro\n.set noat\n",
            $body,
            "\njr $31\nnop\n",
            ".set pop\n",
            ".end ", stringify!($name), "\n",
            ".size ", stringify!($name), ", .-", stringify!($name), "\n",
            ".previous\n"
        ));
        unsafe extern "C" {
            fn $name(a0: u32, a1: u32, a2: u32, a3: u32) -> u32;
        }
    };
}

// Arithmetic: MIPS32 SPECIAL2 (the RLX table has mad/madu/msub, not mul/clz).
probe!(p_mul, ".set mips32\nmul $2, $4, $5\n.set mips0");
probe!(p_clz, ".set mips32\nclz $2, $4\n.set mips0");
probe!(p_clo, ".set mips32\nclo $2, $4\n.set mips0");
probe!(p_madd, "mtlo $6\nmthi $0\nnop\nnop\n.set mips32\nmadd $4, $5\n.set mips0\nnop\nnop\nmflo $2");
probe!(p_maddu, "mtlo $6\nmthi $0\nnop\nnop\n.set mips32\nmaddu $4, $5\n.set mips0\nnop\nnop\nmflo $2");
probe!(p_msub, "mtlo $6\nmthi $0\nnop\nnop\n.set mips32\nmsub $4, $5\n.set mips0\nnop\nnop\nmflo $2");
probe!(p_msubu, "mtlo $6\nmthi $0\nnop\nnop\n.set mips32\nmsubu $4, $5\n.set mips0\nnop\nnop\nmflo $2");
// Conditional moves (MIPS IV / MIPS32).
probe!(p_movn, "li $2, 1\n.set mips32\nmovn $2, $4, $5\n.set mips0");
probe!(p_movz, "li $2, 1\n.set mips32\nmovz $2, $4, $6\n.set mips0");
// MIPS II. ll/sc as raw words. a0 = address of a word.
probe!(p_llsc, ".word 0xc0880000\nnop\naddiu $8, $8, 1\n.word 0xe0880000\nnop\nmove $2, $8");
probe!(p_sync, ".set mips2\nsync\n.set mips0\nli $2, 1");
probe!(p_teq, ".set mips2\nteq $0, $0\n.set mips0\nli $2, 1");
probe!(p_tne, ".set mips2\ntne $0, $0\n.set mips0\nli $2, 1");
probe!(p_teqi, ".set mips2\nteqi $0, 0\n.set mips0\nli $2, 1");
// Branch likely not taken: the delay slot must be annulled -> 0x10.
probe!(p_beql_nt, "li $2, 0\n.set mips2\nbeql $0, $4, 1f\naddiu $2, $2, 1\n.set mips0\naddiu $2, $2, 0x10\n1:");
// Branch likely taken: the delay slot executes -> 1.
probe!(p_bnel_t, "li $2, 0\n.set mips2\nbnel $0, $4, 1f\naddiu $2, $2, 1\n.set mips0\naddiu $2, $2, 0x10\n1:");
probe!(p_pref, ".set mips32\npref 0, 0($4)\n.set mips0\nli $2, 1");
// MIPS I unaligned pair. a0 = buffer; reads bytes 1..4.
probe!(p_lwlr, "lwr $2, 1($4)\nlwl $2, 4($4)\nnop");
// MIPS32r2.
probe!(p_ext, ".set mips32r2\next $2, $4, 4, 8\n.set mips0");
probe!(p_ins, "move $2, $5\n.set mips32r2\nins $2, $0, 8, 8\n.set mips0");
probe!(p_wsbh, ".set mips32r2\nwsbh $2, $4\n.set mips0");
probe!(p_seb, ".set mips32r2\nseb $2, $4\n.set mips0");
probe!(p_seh, ".set mips32r2\nseh $2, $4\n.set mips0");
probe!(p_rotr, ".set mips32r2\nrotr $2, $4, 8\n.set mips0");
probe!(p_rotrv, "li $9, 8\n.set mips32r2\nrotrv $2, $4, $9\n.set mips0");
probe!(p_synci, ".set mips32r2\nsynci 0($4)\n.set mips0\nli $2, 1");
probe!(p_jrhb, "move $9, $31\n.set mips32r2\njr.hb $9\nli $2, 1\n.set mips0");
// rdhwr: $29 = UserLocal (thread pointer), $2 = cycle counter, $0 = CPU number.
probe!(p_rdhwr29, ".word 0x7c03e83b\nmove $2, $3");
probe!(p_rdhwr2, ".word 0x7c03103b\nmove $2, $3");
probe!(p_rdhwr0, ".word 0x7c03003b\nmove $2, $3");
probe!(p_rdhwr29_loop, "1: .word 0x7c03e83b\naddiu $4, $4, -1\nbnez $4, 1b\nnop\nmove $2, $3");
probe!(p_nop_loop, "1: nop\naddiu $4, $4, -1\nbnez $4, 1b\nnop\nli $2, 1");
probe!(p_mflxc0_8_loop, "1: .word 0x40634000\naddiu $4, $4, -1\nbnez $4, 1b\nnop\nmove $2, $3");
// Lexra: mflxc0 v0, $8 (TLPTR, the thread pointer of the vendor C library).
probe!(p_mflxc0_8, ".word 0x40624000\nnop");
// Lexra Radiax (major opcode 0x1f): absr v0,a0 ; cls v0,a0 ; min/max v0,a0,a1.
probe!(p_absr, ".word 0x7c04100f\nnop");
probe!(p_cls, ".word 0x7c04100e\nnop");
probe!(p_min, ".word 0x7c851028\nnop");
probe!(p_max, ".word 0x7c851029\nnop");
// FPU: cfc1 v0, $0 (FIR).
probe!(p_cfc1, ".word 0x44420000\nnop\nnop");
// Load interlock: interlocked core 0x2222 (loaded value), MIPS I without interlock 0x1111.
probe!(p_ldil, "li $8, 0x1111\nlw $8, 0($4)\naddu $2, $8, $0");
// HI/LO hazard: mflo immediately followed by mult. Expect the old LO (a2*a3 = 15).
probe!(p_hilo, "mult $6, $7\nnop\nnop\nmflo $9\nnop\nnop\nmflo $2\nmult $4, $5\nnop\nnop");
// MIPS16: jump to "li v0,0x55 ; jr ra ; nop" through an odd address.
core::arch::global_asm!(
    ".section .isaprobe,\"ax\",@progbits\n.balign 8\nm16_body: .hword 0x6a55, 0xe820, 0x6500, 0x6500\n.previous\n"
);
probe!(p_mips16, "move $9, $31\nlui $8, %hi(m16_body)\naddiu $8, $8, %lo(m16_body)\nori $8, $8, 1\njalr $8\nnop\nmove $31, $9");

type ProbeFn = unsafe extern "C" fn(u32, u32, u32, u32) -> u32;

#[derive(Clone, Copy, PartialEq)]
enum Expect {
    Value(u32),
    Any,
    Trap,
    /// Same value as the mflxc0 $8 probe.
    SameAsTlptr,
}

#[derive(Clone, Copy, PartialEq)]
enum Arg {
    Imm,
    Scratch,
    LoadWord,
    Buffer,
}

struct Probe {
    name: &'static str,
    isa: &'static str,
    f: ProbeFn,
    args: [u32; 4],
    arg0: Arg,
    expect: Expect,
}

const fn p(name: &'static str, isa: &'static str, f: ProbeFn, args: [u32; 4], arg0: Arg, expect: Expect) -> Probe {
    Probe { name, isa, f, args, arg0, expect }
}

use Arg::*;
use Expect::*;

static PROBES: &[Probe] = &[
    p("mul", "MIPS32", p_mul, [7, 6, 0, 0], Imm, Value(42)),
    p("clz", "MIPS32", p_clz, [0x0001_0000, 0, 0, 0], Imm, Value(15)),
    p("clo", "MIPS32", p_clo, [0xffff_0000, 0, 0, 0], Imm, Value(16)),
    p("madd", "MIPS32/RLX mad", p_madd, [7, 6, 100, 0], Imm, Value(142)),
    p("maddu", "MIPS32/RLX madu", p_maddu, [7, 6, 100, 0], Imm, Value(142)),
    p("msub", "MIPS32/RLX msub", p_msub, [7, 6, 100, 0], Imm, Value(58)),
    p("msubu", "MIPS32", p_msubu, [7, 6, 100, 0], Imm, Value(58)),
    p("movn", "MIPS IV", p_movn, [0x55, 1, 0, 0], Imm, Value(0x55)),
    p("movz", "MIPS IV", p_movz, [0x55, 1, 0, 0], Imm, Value(0x55)),
    p("ll/sc", "MIPS II", p_llsc, [0; 4], Scratch, Value(1)),
    p("sync", "MIPS II", p_sync, [0; 4], Imm, Value(1)),
    p("teq 0,0", "MIPS II", p_teq, [0; 4], Imm, Trap),
    p("tne 0,0", "MIPS II", p_tne, [0; 4], Imm, Value(1)),
    p("teqi 0,0", "MIPS II", p_teqi, [0; 4], Imm, Trap),
    p("beql (n.t.)", "MIPS II", p_beql_nt, [1, 0, 0, 0], Imm, Value(0x10)),
    p("bnel (taken)", "MIPS II", p_bnel_t, [1, 0, 0, 0], Imm, Value(0x01)),
    p("pref", "MIPS IV", p_pref, [0; 4], Scratch, Value(1)),
    p("lwl/lwr", "MIPS I", p_lwlr, [0; 4], Buffer, Value(0x4433_2211)),
    p("ext", "MIPS32r2", p_ext, [0x1234_5678, 0, 0, 0], Imm, Value(0x67)),
    p("ins", "MIPS32r2", p_ins, [0, 0xffff_ffff, 0, 0], Imm, Value(0xffff_00ff)),
    p("wsbh", "MIPS32r2", p_wsbh, [0x1122_3344, 0, 0, 0], Imm, Value(0x2211_4433)),
    p("seb", "MIPS32r2", p_seb, [0x80, 0, 0, 0], Imm, Value(0xffff_ff80)),
    p("seh", "MIPS32r2", p_seh, [0x8000, 0, 0, 0], Imm, Value(0xffff_8000)),
    p("rotr", "MIPS32r2", p_rotr, [0x1234_5678, 0, 0, 0], Imm, Value(0x7812_3456)),
    p("rotrv", "MIPS32r2", p_rotrv, [0x1234_5678, 0, 0, 0], Imm, Value(0x7812_3456)),
    p("synci", "MIPS32r2", p_synci, [0; 4], Scratch, Value(1)),
    p("jr.hb", "MIPS32r2", p_jrhb, [0; 4], Imm, Value(1)),
    p("mflxc0 $8", "Lexra", p_mflxc0_8, [0; 4], Imm, Any),
    p("rdhwr $29", "MIPS32r2", p_rdhwr29, [0; 4], Imm, SameAsTlptr),
    p("rdhwr $2 CC", "MIPS32r2", p_rdhwr2, [0; 4], Imm, Any),
    p("rdhwr $0 CPU", "MIPS32r2", p_rdhwr0, [0; 4], Imm, Value(0)),
    p("absr", "Radiax", p_absr, [(-5i32) as u32, 0, 0, 0], Imm, Value(5)),
    p("cls", "Radiax", p_cls, [0x00ff_ffff, 0, 0, 0], Imm, Any),
    p("min", "Radiax", p_min, [3, (-4i32) as u32, 0, 0], Imm, Value((-4i32) as u32)),
    p("max", "Radiax", p_max, [3, (-4i32) as u32, 0, 0], Imm, Value(3)),
    p("cfc1 $0 FIR", "FPU", p_cfc1, [0; 4], Imm, Any),
    p("load interlock", "hazard", p_ldil, [0; 4], LoadWord, Value(0x2222)),
    p("hi/lo interlock", "hazard", p_hilo, [7, 11, 3, 5], Imm, Value(15)),
    // Last: on a core without MIPS16, qemu-user aborts here instead of raising SIGBUS.
    p("MIPS16 jalr", "MIPS16", p_mips16, [0; 4], Imm, Value(0x55)),
];

const SIGILL: u32 = 4;
const SIGTRAP: u32 = 5;
const SIGFPE: u32 = 8;
const SIGBUS: u32 = 10;
const SIGSEGV: u32 = 11;
const SIGSYS: u32 = 12;
const SA_SIGINFO: i32 = 0x0000_0008;
const SA_NODEFER: i32 = 0x4000_0000;

/// musl `struct sigaction` on MIPS.
#[repr(C)]
struct SigAction {
    handler: usize,
    mask: [u32; 32],
    flags: i32,
    restorer: usize,
}

/// Start of the o32 `ucontext_t`: the machine context is 8-byte aligned at 24.
#[repr(C)]
struct UContext {
    flags: u32,
    link: usize,
    ss_sp: usize,
    ss_size: usize,
    ss_flags: i32,
    regmask: u32,
    status: u32,
    pc: u64,
    gregs: [u64; 32],
}

unsafe extern "C" {
    fn sigaction(sig: i32, act: *const SigAction, old: *mut SigAction) -> i32;
}

static G_SIG: AtomicU32 = AtomicU32::new(0);

extern "C" fn on_fault(sig: i32, _info: *mut c_void, ctx: *mut c_void) {
    G_SIG.store(sig as u32, Ordering::Relaxed);
    let uc = ctx as *mut UContext;
    unsafe {
        (*uc).gregs[2] = (0xdead_0000u32 | sig as u32) as u64;
        (*uc).pc = (*uc).gregs[31];
    }
}

fn install() {
    for sig in [SIGILL, SIGTRAP, SIGFPE, SIGBUS, SIGSEGV, SIGSYS] {
        let sa = SigAction {
            handler: on_fault as usize,
            mask: [0; 32],
            flags: SA_SIGINFO | SA_NODEFER,
            restorer: 0,
        };
        unsafe { sigaction(sig as i32, &sa, std::ptr::null_mut()) };
    }
}

fn signame(s: u32) -> &'static str {
    match s {
        SIGILL => "SIGILL",
        SIGTRAP => "SIGTRAP",
        SIGFPE => "SIGFPE",
        SIGBUS => "SIGBUS",
        SIGSEGV => "SIGSEGV",
        SIGSYS => "SIGSYS",
        _ => "SIG?",
    }
}

fn timeit(out: &mut impl Write, label: &str, f: ProbeFn, n: u32) {
    G_SIG.store(0, Ordering::Relaxed);
    let t0 = Instant::now();
    let r = unsafe { f(n, 0, 0, 0) };
    let ns = t0.elapsed().as_nanos() as u64;
    let sig = G_SIG.load(Ordering::Relaxed);
    if sig != 0 {
        let _ = writeln!(out, "{label:<22}{}", signame(sig));
    } else {
        let _ = writeln!(out, "{label:<22}{} ns/iteration ({n} iterations, last value {r:#010x})", ns / n as u64);
    }
}

fn main() {
    let skip_mips16 = std::env::args().any(|a| a == "--no-mips16");
    install();
    let mut scratch: u32 = 41;
    let mut ldword: u32 = 0x2222;
    let buf: [u8; 8] = [0x10, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];
    let mut tlptr: Option<u32> = None;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let _ = writeln!(out, "isaprobe (Rust): instruction support on this CPU");
    let _ = writeln!(out, "instruction        ISA              result      value       expected    verdict");
    let mut count = 0;
    for pr in PROBES {
        if skip_mips16 && pr.isa == "MIPS16" {
            continue;
        }
        scratch = 41;
        ldword = 0x2222;
        let mut a = pr.args;
        a[0] = match pr.arg0 {
            Imm => a[0],
            Scratch => &mut scratch as *mut u32 as u32,
            LoadWord => &mut ldword as *mut u32 as u32,
            Buffer => buf.as_ptr() as u32,
        };
        G_SIG.store(0, Ordering::Relaxed);
        let r = unsafe { (pr.f)(std::hint::black_box(a[0]), a[1], a[2], a[3]) };
        let sig = G_SIG.load(Ordering::Relaxed);
        let result = if sig != 0 { signame(sig) } else { "executed" };
        let expected = match pr.expect {
            Value(v) => format!("{v:#010x}"),
            Any => "(any)".into(),
            Trap => "SIGTRAP".into(),
            SameAsTlptr => match tlptr {
                Some(v) => format!("{v:#010x}"),
                None => "(any)".into(),
            },
        };
        let verdict = match pr.expect {
            Trap if sig == SIGTRAP => "OK",
            Trap => "NO",
            _ if sig != 0 => "NO",
            Any => "OK?",
            SameAsTlptr if tlptr.is_none() => "OK?",
            SameAsTlptr if tlptr == Some(r) => "OK",
            Value(v) if v == r => "OK",
            _ => "WRONG RESULT",
        };
        if pr.name == "mflxc0 $8" && sig == 0 {
            tlptr = Some(r);
        }
        let mem = if pr.name == "ll/sc" && sig == 0 { format!(" (mem {scratch})") } else { String::new() };
        let _ = writeln!(out, "{:<19}{:<17}{:<12}{r:#010x}  {expected:<10}  {verdict}{mem}", pr.name, pr.isa, result);
        let _ = out.flush();
        count += 1;
    }
    let _ = writeln!(out, "\ntiming (trap + kernel emulation costs microseconds, hardware a few ns):");
    timeit(&mut out, "nop loop", p_nop_loop, 100_000);
    timeit(&mut out, "rdhwr $29 loop", p_rdhwr29_loop, 100_000);
    timeit(&mut out, "mflxc0 $8 loop", p_mflxc0_8_loop, 100_000);
    let _ = writeln!(out, "done, {count} probes");
}
