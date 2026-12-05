//! Instruction probes, shared by the bare-metal `isaprobe` and the user-space
//! `sfu-probe isa`.
//!
//! Each probe is a frameless leaf function in the `.isaprobe` section. It
//! takes up to four arguments in `a0`..`a3`, executes the instruction under
//! test and returns a value in `v0`. It never touches `ra` before the
//! instruction under test (or saves it in `t1` when it must), so that a
//! fault handler can resume at `ra` as if the probe had returned. The
//! instructions under test are the only words of the program allowed outside
//! the instruction set of the vendor firmware; they all live in `.isaprobe`,
//! which the instruction-set check excludes by name.
//!
//! Most probes use `.word` for the instruction under test, so that the
//! assembler cannot rewrite it (some assemblers add a `sync` before `ll`).

use core::arch::global_asm;

macro_rules! probes {
    ($($name:ident: $body:literal;)*) => {
        global_asm!(
            ".pushsection .isaprobe,\"ax\",@progbits",
            ".set push",
            ".set noreorder",
            ".set noat",
            ".set nomacro",
            $(
                ".balign 8",
                concat!(".globl ", stringify!($name)),
                concat!(".type ", stringify!($name), ",@function"),
                concat!(stringify!($name), ":"),
                $body,
                "jr $31",
                "nop",
                concat!(".size ", stringify!($name), ", .-", stringify!($name)),
            )*
            ".set pop",
            ".popsection",
        );
        unsafe extern "C" {
            $(pub fn $name(a0: u32, a1: u32, a2: u32, a3: u32) -> u32;)*
        }
    };
}

probes! {
    // MIPS32 SPECIAL2. The RLX table of binutils has mad/madu/msub, not mul/clz.
    p_mul: ".word 0x70851002";                    // mul v0, a0, a1
    p_clz: ".word 0x70821020";                    // clz v0, a0
    p_clo: ".word 0x70821021";                    // clo v0, a0
    p_madd: "mtlo $6\nmthi $0\nnop\nnop\n.word 0x70850000\nnop\nnop\nmflo $2";   // madd a0, a1
    p_maddu: "mtlo $6\nmthi $0\nnop\nnop\n.word 0x70850001\nnop\nnop\nmflo $2";  // maddu a0, a1
    p_msub: "mtlo $6\nmthi $0\nnop\nnop\n.word 0x70850004\nnop\nnop\nmflo $2";   // msub a0, a1
    p_msubu: "mtlo $6\nmthi $0\nnop\nnop\n.word 0x70850005\nnop\nnop\nmflo $2";  // msubu a0, a1
    // MIPS IV / MIPS32 conditional moves.
    p_movn: "addiu $2, $0, 1\n.word 0x0085100b";  // movn v0, a0, a1
    p_movz: "addiu $2, $0, 1\n.word 0x0086100a";  // movz v0, a0, a2
    // MIPS II. a0 = address of a word holding 41.
    p_llsc: ".word 0xc0880000\nnop\naddiu $8, $8, 1\n.word 0xe0880000\nnop\naddu $2, $8, $0";  // ll t0 ; sc t0
    p_sync: ".word 0x0000000f\naddiu $2, $0, 1";  // sync
    p_teq: ".word 0x00000034\naddiu $2, $0, 1";   // teq zero, zero
    p_tne: ".word 0x00000036\naddiu $2, $0, 1";   // tne zero, zero
    p_teqi: ".word 0x040c0000\naddiu $2, $0, 1";  // teqi zero, 0
    // Branch likely not taken: the delay slot is annulled, result 0x10.
    p_beql_nt: "addiu $2, $0, 0\n.word 0x50040002\naddiu $2, $2, 1\naddiu $2, $2, 0x10";  // beql zero, a0, +2
    // Branch likely taken: the delay slot executes, result 1.
    p_bnel_t: "addiu $2, $0, 0\n.word 0x54040002\naddiu $2, $2, 1\naddiu $2, $2, 0x10";   // bnel zero, a0, +2
    p_pref: ".word 0xcc800000\naddiu $2, $0, 1";  // pref 0, 0(a0)
    // MIPS I unaligned pair. a0 = byte buffer; reads bytes 1..4.
    p_lwlr: "lwr $2, 1($4)\nlwl $2, 4($4)\nnop";
    // MIPS32r2.
    p_ext: ".word 0x7c823900";                    // ext v0, a0, 4, 8
    p_ins: "addu $2, $5, $0\n.word 0x7c027a04";   // ins v0, zero, 8, 8
    p_wsbh: ".word 0x7c0410a0";                   // wsbh v0, a0
    p_seb: ".word 0x7c041420";                    // seb v0, a0
    p_seh: ".word 0x7c041620";                    // seh v0, a0
    p_rotr: ".word 0x00241202";                   // rotr v0, a0, 8
    p_rotrv: "addiu $9, $0, 8\n.word 0x01241046"; // rotrv v0, a0, t1
    p_synci: ".word 0x049f0000\naddiu $2, $0, 1"; // synci 0(a0)
    p_jrhb: "addu $9, $31, $0\n.word 0x01200408\naddiu $2, $0, 1";  // jr.hb t1
    p_di: ".word 0x41626000\nnop";                // di v0
    // rdhwr into v1, then copied to v0. $29 = UserLocal, $2 = CC, $0 = CPUNum.
    p_rdhwr29: ".word 0x7c03e83b\naddu $2, $3, $0";
    p_rdhwr2: ".word 0x7c03103b\naddu $2, $3, $0";
    p_rdhwr0: ".word 0x7c03003b\naddu $2, $3, $0";
    // Lexra coprocessor 0 extension: mflxc0 v0, $8 (thread pointer register).
    p_mflxc0_8: ".word 0x40624000\nnop";
    // Lexra Radiax arithmetic: absr v0,a0 ; cls v0,a0 ; min/max v0,a0,a1.
    p_absr: ".word 0x7c04100f\nnop";
    p_cls: ".word 0x7c04100e\nnop";
    p_min: ".word 0x7c851028\nnop";
    p_max: ".word 0x7c851029\nnop";
    // FPU: cfc1 v0, $0 (FIR).
    p_cfc1: ".word 0x44420000\nnop\nnop";
    // Load interlock: the next instruction reads the loaded register.
    // Interlocked: 0x2222 (loaded value). No interlock: 0x1111.
    p_ldil: "lui $8, 0\nori $8, $8, 0x1111\nlw $8, 0($4)\naddu $2, $8, $0";
    // HI/LO hazard: mflo right before mult. Expect the old LO (a2 * a3).
    p_hilo: "mult $6, $7\nnop\nnop\nmflo $9\nnop\nnop\nmflo $2\nmult $4, $5\nnop\nnop";
    // MIPS16: call a MIPS16 routine (li v0,0x55 ; jr ra ; nop) at an odd address.
    p_mips16: "addu $9, $31, $0\nlui $8, %hi(m16_body)\naddiu $8, $8, %lo(m16_body)\nori $8, $8, 1\njalr $8\nnop\naddu $31, $9, $0";
    // Bare metal only: software exceptions, as a check of the trap path.
    p_break: ".word 0x0000000d\naddiu $2, $0, 1";    // break
    p_syscall: ".word 0x0000000c\naddiu $2, $0, 1";  // syscall
    // Bare metal only: R3000 `rfe` pops the KU/IE stack of Status.
    // Status low bits set to 0b110000 (KUo, IEo): after rfe, expect 0b111100
    // (KUp and IEp take KUo and IEo), while the current mode stays kernel
    // with interrupts off. Returns the six low bits after. The caller
    // restores Status.
    p_rfe: "mfc0 $8, $12\nnop\naddiu $9, $0, -64\nand $8, $8, $9\nori $8, $8, 0x30\nmtc0 $8, $12\nnop\nnop\n.word 0x42000010\nnop\nnop\nmfc0 $2, $12\nnop\nandi $2, $2, 0x3f";
    // Bare metal only: cache Hit_Invalidate_I (op 0x10) on the line at a0.
    // Never a data-cache invalidate, which could drop dirty data.
    p_cache_hii: ".word 0xbc900000\naddiu $2, $0, 1";
    // Loops for timing, a0 iterations.
    p_nop_loop: "1: nop\naddiu $4, $4, -1\nbne $4, $0, 1b\nnop\naddiu $2, $0, 1";
    p_rdhwr29_loop: "1: .word 0x7c03e83b\naddiu $4, $4, -1\nbne $4, $0, 1b\nnop\naddu $2, $3, $0";
    p_mflxc0_8_loop: "1: .word 0x40634000\naddiu $4, $4, -1\nbne $4, $0, 1b\nnop\naddu $2, $3, $0";
}

global_asm!(
    ".pushsection .isaprobe,\"ax\",@progbits",
    ".balign 8",
    "m16_body: .hword 0x6a55, 0xe820, 0x6500, 0x6500",
    ".popsection",
);

/// How the argument `a0` of a probe is chosen.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Arg {
    Value(u32),
    /// Address of a word holding 41 (ll/sc) or 0x2222 (load interlock).
    Word,
    /// Address of the byte buffer `10 11 22 33 44 55 66 77`.
    Bytes,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    Value(u32),
    /// Any value; reported.
    Any,
    /// The correct behaviour is this exception (ExcCode): 13 Tr for the
    /// conditional traps, 9 Bp for break, 8 Sys for syscall.
    Trap(u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Where {
    Both,
    /// Only in kernel mode, from the bare-metal payload.
    Bare,
    /// Only in user space: in kernel mode, `rdhwr $29` decodes on a Radiax
    /// core as a store through `$zero`, which would go through whatever the
    /// TLB holds at reset.
    User,
}

#[derive(Clone, Copy)]
pub struct Probe {
    pub name: &'static str,
    pub isa: &'static str,
    pub f: unsafe extern "C" fn(u32, u32, u32, u32) -> u32,
    pub a0: Arg,
    pub a1: u32,
    pub a2: u32,
    pub a3: u32,
    pub expect: Expect,
    pub mode: Where,
}

const fn p(
    name: &'static str,
    isa: &'static str,
    f: unsafe extern "C" fn(u32, u32, u32, u32) -> u32,
    a0: Arg,
    a1: u32,
    a2: u32,
    a3: u32,
    expect: Expect,
    mode: Where,
) -> Probe {
    Probe { name, isa, f, a0, a1, a2, a3, expect, mode }
}

use Arg::{Bytes, Value as V, Word};
use Expect::{Any, Trap, Value as E};
use Where::{Bare, Both, User};

/// The probes, in the order they run. MIPS16 is last: a core that executes
/// a mode switch it does not support could leave the program lost.
pub static PROBES: [Probe; 46] = [
    p("break", "MIPS I", p_break, V(0), 0, 0, 0, Trap(9), Bare),
    p("syscall", "MIPS I", p_syscall, V(0), 0, 0, 0, Trap(8), Bare),
    p("rfe", "R3000", p_rfe, V(0), 0, 0, 0, E(0x3c), Bare),
    p("lwl/lwr", "MIPS I", p_lwlr, Bytes, 0, 0, 0, E(0x4433_2211), Both),
    p("load interlock", "hazard", p_ldil, Word, 0, 0, 0, E(0x2222), Both),
    p("hi/lo interlock", "hazard", p_hilo, V(7), 11, 3, 5, E(15), Both),
    p("movn", "MIPS IV", p_movn, V(0x55), 1, 0, 0, E(0x55), Both),
    p("movz", "MIPS IV", p_movz, V(0x55), 1, 0, 0, E(0x55), Both),
    p("ll/sc", "MIPS II", p_llsc, Word, 0, 0, 0, E(1), Both),
    p("sync", "MIPS II", p_sync, V(0), 0, 0, 0, E(1), Both),
    p("teq 0,0", "MIPS II", p_teq, V(0), 0, 0, 0, Trap(13), Both),
    p("tne 0,0", "MIPS II", p_tne, V(0), 0, 0, 0, E(1), Both),
    p("teqi 0,0", "MIPS II", p_teqi, V(0), 0, 0, 0, Trap(13), Both),
    p("beql (not taken)", "MIPS II", p_beql_nt, V(1), 0, 0, 0, E(0x10), Both),
    p("bnel (taken)", "MIPS II", p_bnel_t, V(1), 0, 0, 0, E(1), Both),
    p("cache 0x10", "MIPS III", p_cache_hii, Word, 0, 0, 0, E(1), Bare),
    p("pref", "MIPS IV", p_pref, Word, 0, 0, 0, E(1), Both),
    p("mul", "MIPS32", p_mul, V(7), 6, 0, 0, E(42), Both),
    p("clz", "MIPS32", p_clz, V(0x0001_0000), 0, 0, 0, E(15), Both),
    p("clo", "MIPS32", p_clo, V(0xffff_0000), 0, 0, 0, E(16), Both),
    p("madd", "MIPS32/RLX mad", p_madd, V(7), 6, 100, 0, E(142), Both),
    p("maddu", "MIPS32/RLX madu", p_maddu, V(7), 6, 100, 0, E(142), Both),
    p("msub", "MIPS32/RLX msub", p_msub, V(7), 6, 100, 0, E(58), Both),
    p("msubu", "MIPS32", p_msubu, V(7), 6, 100, 0, E(58), Both),
    p("ext", "MIPS32r2", p_ext, V(0x1234_5678), 0, 0, 0, E(0x67), Both),
    p("ins", "MIPS32r2", p_ins, V(0), 0xffff_ffff, 0, 0, E(0xffff_00ff), Both),
    p("wsbh", "MIPS32r2", p_wsbh, V(0x1122_3344), 0, 0, 0, E(0x2211_4433), Both),
    p("seb", "MIPS32r2", p_seb, V(0x80), 0, 0, 0, E(0xffff_ff80), Both),
    p("seh", "MIPS32r2", p_seh, V(0x8000), 0, 0, 0, E(0xffff_8000), Both),
    p("rotr", "MIPS32r2", p_rotr, V(0x1234_5678), 0, 0, 0, E(0x7812_3456), Both),
    p("rotrv", "MIPS32r2", p_rotrv, V(0x1234_5678), 0, 0, 0, E(0x7812_3456), Both),
    p("synci", "MIPS32r2", p_synci, Word, 0, 0, 0, E(1), Both),
    p("jr.hb", "MIPS32r2", p_jrhb, V(0), 0, 0, 0, E(1), Both),
    p("di", "MIPS32r2", p_di, V(0), 0, 0, 0, Any, Bare),
    p("rdhwr $29 TLS", "MIPS32r2", p_rdhwr29, V(0), 0, 0, 0, E(0x1234_5670), User),
    p("rdhwr $2 CC", "MIPS32r2", p_rdhwr2, V(0), 0, 0, 0, Any, User),
    p("rdhwr $0 CPUNum", "MIPS32r2", p_rdhwr0, V(0), 0, 0, 0, E(0), User),
    p("mflxc0 $8 (user)", "Lexra", p_mflxc0_8, V(0), 0, 0, 0, E(0x1234_5670), User),
    p("mflxc0 $8", "Lexra", p_mflxc0_8, V(0), 0, 0, 0, Any, Bare),
    p("absr", "Radiax", p_absr, V(0xffff_fffb), 0, 0, 0, E(5), Both),
    p("cls", "Radiax", p_cls, V(0x00ff_ffff), 0, 0, 0, Any, Both),
    p("min", "Radiax", p_min, V(3), 0xffff_fffc, 0, 0, E(0xffff_fffc), Both),
    p("max", "Radiax", p_max, V(3), 0xffff_fffc, 0, 0, E(3), Both),
    p("cfc1 $0 FIR", "FPU", p_cfc1, V(0), 0, 0, 0, Any, Both),
    p("nop loop x1000", "MIPS I", p_nop_loop, V(1000), 0, 0, 0, E(1), Both),
    p("MIPS16 jalr", "MIPS16", p_mips16, V(0), 0, 0, 0, E(0x55), Both),
];

/// Verdict of one probe.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// Executed, value not checked.
    OkAny,
    /// Trapped where the instruction should have executed: not implemented.
    No,
    /// Executed with another result than the architectural one.
    Wrong,
    /// Should have trapped and did not.
    NoTrap,
}

impl Verdict {
    pub fn text(self) -> &'static str {
        match self {
            Verdict::Ok => "OK",
            Verdict::OkAny => "OK?",
            Verdict::No => "NO",
            Verdict::Wrong => "WRONG RESULT",
            Verdict::NoTrap => "NO TRAP",
        }
    }
}

/// `trap`: the ExcCode of the exception taken (bare metal), or the
/// exception code matching the signal received (user space: 13 for SIGTRAP,
/// 10 for SIGILL, ...).
pub fn verdict(expect: Expect, trap: Option<u32>, value: u32) -> Verdict {
    match (expect, trap) {
        (Expect::Trap(c), Some(t)) if c == t => Verdict::Ok,
        (Expect::Trap(_), Some(_)) => Verdict::No,
        (Expect::Trap(_), None) => Verdict::NoTrap,
        (_, Some(_)) => Verdict::No,
        (Expect::Any, None) => Verdict::OkAny,
        (Expect::Value(v), None) if v == value => Verdict::Ok,
        (Expect::Value(_), None) => Verdict::Wrong,
    }
}

/// Byte buffer for [`Arg::Bytes`].
#[repr(C, align(8))]
pub struct ByteBuf(pub [u8; 8]);
pub const BYTE_BUF: ByteBuf = ByteBuf([0x10, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77]);

/// Value placed in the word of [`Arg::Word`] before each probe.
pub fn word_init(p: &Probe) -> u32 {
    if p.f as *const () as usize == p_ldil as *const () as usize { 0x2222 } else { 41 }
}
