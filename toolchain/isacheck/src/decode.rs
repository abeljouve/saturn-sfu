//! Decoder for 32-bit little-endian MIPS words, Lexra aware.
//!
//! The decoder only names instructions and classifies them; operands are kept
//! where a profile needs them (coprocessor and hardware register numbers) and
//! for the hazard statistics (registers written and read).
//!
//! Major opcode 0x1f is shared by the MIPS32r2 SPECIAL3 group and the Lexra
//! Radiax extension. Disassemblers that only know MIPS32r2 report Radiax
//! words as SPECIAL3 instructions; here every 0x1f word that is not one of the
//! MIPS32r2 forms is reported as `radiax/fnXX`. `rdhwr` itself has the same
//! encoding as the Radiax store `swp.c0` with base register `$zero`.

use std::fmt;

/// Instruction set class, from the oldest ISA that defines the instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// MIPS I user instructions.
    Mips1,
    /// MIPS II: ll/sc, sync.
    Mips2,
    /// MIPS II branch likely.
    Mips2Likely,
    /// MIPS II conditional traps.
    Mips2Trap,
    /// MIPS IV subset kept in MIPS32: movn, movz, pref.
    Mips4_32,
    /// MIPS32 release 1: mul, madd, clz...
    Mips32r1,
    /// MIPS32 release 2: ext, ins, seb, rdhwr...
    Mips32r2,
    /// 64-bit only instructions.
    Mips64,
    /// Coprocessor 0 and other privileged instructions.
    Cp0,
    /// Lexra LX coprocessor 0 access (mflxc0, mtlxc0) and sleep.
    Lexra,
    /// Lexra Radiax DSP extension.
    Radiax,
    /// Floating point (COP1, COP1X, lwc1, ldc1...).
    Fpu,
    /// Coprocessor 2.
    Cop2,
    /// MIPS16 or microMIPS mode switch.
    Mips16,
    /// Not a known encoding: data, or an instruction of an unknown extension.
    Unknown,
}

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Class::Mips1 => "MIPS I",
            Class::Mips2 => "MIPS II",
            Class::Mips2Likely => "MIPS II likely",
            Class::Mips2Trap => "MIPS II trap",
            Class::Mips4_32 => "MIPS IV/32",
            Class::Mips32r1 => "MIPS32r1",
            Class::Mips32r2 => "MIPS32r2",
            Class::Mips64 => "MIPS64",
            Class::Cp0 => "CP0",
            Class::Lexra => "Lexra",
            Class::Radiax => "Radiax",
            Class::Fpu => "FPU",
            Class::Cop2 => "COP2",
            Class::Mips16 => "MIPS16",
            Class::Unknown => "unknown",
        }
    }
}

impl fmt::Display for Class {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A decoded word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insn {
    /// Mnemonic, for example `addiu`, `rdhwr`, `radiax/fn0f`.
    pub mnemonic: String,
    /// Mnemonic qualified by the register operand that matters to a profile:
    /// `rdhwr $29`, `mflxc0 $8`, `mfc0 $12,1`. Equal to `mnemonic` otherwise.
    pub key: String,
    pub class: Class,
}

const fn bits(w: u32, lo: u32, n: u32) -> u32 {
    (w >> lo) & ((1 << n) - 1)
}

fn plain(m: &str, class: Class) -> Insn {
    Insn {
        mnemonic: m.to_string(),
        key: m.to_string(),
        class,
    }
}

fn qualified(m: &str, key: String, class: Class) -> Insn {
    Insn {
        mnemonic: m.to_string(),
        key,
        class,
    }
}

fn special(w: u32) -> Insn {
    use Class::*;
    let rs = bits(w, 21, 5);
    let sa = bits(w, 6, 5);
    let fn_ = bits(w, 0, 6);
    if w == 0 {
        return plain("nop", Mips1);
    }
    match fn_ {
        0x00 => match w {
            0x0000_0040 => plain("ssnop", Mips1),
            0x0000_00c0 => plain("ehb", Mips1),
            _ => plain("sll", Mips1),
        },
        0x01 => plain("movci", Fpu),
        0x02 if rs == 1 => plain("rotr", Mips32r2),
        0x02 => plain("srl", Mips1),
        0x03 => plain("sra", Mips1),
        0x04 => plain("sllv", Mips1),
        0x06 if sa == 1 => plain("rotrv", Mips32r2),
        0x06 => plain("srlv", Mips1),
        0x07 => plain("srav", Mips1),
        0x08 if bits(w, 10, 1) == 1 => plain("jr.hb", Mips32r2),
        0x08 => plain("jr", Mips1),
        0x09 if bits(w, 10, 1) == 1 => plain("jalr.hb", Mips32r2),
        0x09 => plain("jalr", Mips1),
        0x0a => plain("movz", Mips4_32),
        0x0b => plain("movn", Mips4_32),
        0x0c => plain("syscall", Mips1),
        0x0d => plain("break", Mips1),
        0x0f => plain("sync", Mips2),
        0x10 => plain("mfhi", Mips1),
        0x11 => plain("mthi", Mips1),
        0x12 => plain("mflo", Mips1),
        0x13 => plain("mtlo", Mips1),
        0x14 | 0x16 | 0x17 | 0x1c..=0x1f | 0x2c..=0x2f | 0x38 | 0x3a..=0x3c | 0x3e | 0x3f => {
            plain(&format!("special/fn{fn_:02x}"), Mips64)
        }
        0x18 => plain("mult", Mips1),
        0x19 => plain("multu", Mips1),
        0x1a => plain("div", Mips1),
        0x1b => plain("divu", Mips1),
        0x20 => plain("add", Mips1),
        0x21 => plain("addu", Mips1),
        0x22 => plain("sub", Mips1),
        0x23 => plain("subu", Mips1),
        0x24 => plain("and", Mips1),
        0x25 => plain("or", Mips1),
        0x26 => plain("xor", Mips1),
        0x27 => plain("nor", Mips1),
        0x2a => plain("slt", Mips1),
        0x2b => plain("sltu", Mips1),
        0x30 => plain("tge", Mips2Trap),
        0x31 => plain("tgeu", Mips2Trap),
        0x32 => plain("tlt", Mips2Trap),
        0x33 => plain("tltu", Mips2Trap),
        0x34 => plain("teq", Mips2Trap),
        0x36 => plain("tne", Mips2Trap),
        _ => plain(&format!("special/fn{fn_:02x}"), Unknown),
    }
}

fn regimm(w: u32) -> Insn {
    use Class::*;
    let rs = bits(w, 21, 5);
    let rt = bits(w, 16, 5);
    match rt {
        0x00 => plain("bltz", Mips1),
        0x01 => plain("bgez", Mips1),
        0x02 => plain("bltzl", Mips2Likely),
        0x03 => plain("bgezl", Mips2Likely),
        0x08 => plain("tgei", Mips2Trap),
        0x09 => plain("tgeiu", Mips2Trap),
        0x0a => plain("tlti", Mips2Trap),
        0x0b => plain("tltiu", Mips2Trap),
        0x0c => plain("teqi", Mips2Trap),
        0x0e => plain("tnei", Mips2Trap),
        0x10 => plain("bltzal", Mips1),
        0x11 if rs == 0 => plain("bal", Mips1),
        0x11 => plain("bgezal", Mips1),
        0x12 => plain("bltzall", Mips2Likely),
        0x13 => plain("bgezall", Mips2Likely),
        0x17 => plain("sigrie", Unknown),
        0x1f => plain("synci", Mips32r2),
        _ => plain(&format!("regimm/rt{rt:02x}"), Unknown),
    }
}

fn cop0(w: u32) -> Insn {
    use Class::*;
    let rs = bits(w, 21, 5);
    let rd = bits(w, 11, 5);
    let sel = bits(w, 0, 3);
    let low11 = bits(w, 0, 11);
    match rs {
        0x00 | 0x04 => {
            let m = if rs == 0 { "mfc0" } else { "mtc0" };
            if sel == 0 {
                qualified(m, format!("{m} ${rd}"), Cp0)
            } else {
                // A select field only exists from MIPS32 on.
                qualified(m, format!("{m} ${rd},{sel}"), Mips32r1)
            }
        }
        0x03 if low11 == 0 => qualified("mflxc0", format!("mflxc0 ${rd}"), Lexra),
        0x07 if low11 == 0 => qualified("mtlxc0", format!("mtlxc0 ${rd}"), Lexra),
        0x0a => plain("rdpgpr", Mips32r2),
        0x0e => plain("wrpgpr", Mips32r2),
        0x0b if bits(w, 5, 1) == 0 => plain("di", Mips32r2),
        0x0b => plain("ei", Mips32r2),
        r if r & 0x10 != 0 => match bits(w, 0, 6) {
            0x01 => plain("tlbr", Cp0),
            0x02 => plain("tlbwi", Cp0),
            0x06 => plain("tlbwr", Cp0),
            0x08 => plain("tlbp", Cp0),
            0x10 => plain("rfe", Cp0),
            0x18 => plain("eret", Mips32r1),
            0x1f => plain("deret", Mips32r1),
            0x20 => plain("wait", Mips32r1),
            0x38 => plain("sleep", Lexra),
            f => plain(&format!("cop0/co{f:02x}"), Unknown),
        },
        _ => plain(&format!("cop0/rs{rs:02x}"), Unknown),
    }
}

fn special2(w: u32) -> Insn {
    use Class::*;
    match bits(w, 0, 6) {
        0x00 => plain("madd", Mips32r1),
        0x01 => plain("maddu", Mips32r1),
        0x02 => plain("mul", Mips32r1),
        0x04 => plain("msub", Mips32r1),
        0x05 => plain("msubu", Mips32r1),
        0x20 => plain("clz", Mips32r1),
        0x21 => plain("clo", Mips32r1),
        0x3f => plain("sdbbp", Mips32r1),
        f => plain(&format!("special2/fn{f:02x}"), Unknown),
    }
}

fn special3(w: u32) -> Insn {
    use Class::*;
    let rd = bits(w, 11, 5);
    let sa = bits(w, 6, 5);
    match bits(w, 0, 6) {
        0x00 => plain("ext", Mips32r2),
        0x04 => plain("ins", Mips32r2),
        0x20 => match sa {
            0x02 => plain("wsbh", Mips32r2),
            0x10 => plain("seb", Mips32r2),
            0x18 => plain("seh", Mips32r2),
            _ => plain(&format!("radiax/fn20.{sa:02x}"), Radiax),
        },
        0x3b => qualified("rdhwr", format!("rdhwr ${rd}"), Mips32r2),
        f => plain(&format!("radiax/fn{f:02x}"), Radiax),
    }
}

/// Decode one word.
pub fn decode(w: u32) -> Insn {
    use Class::*;
    let op = bits(w, 26, 6);
    match op {
        0x00 => special(w),
        0x01 => regimm(w),
        0x02 => plain("j", Mips1),
        0x03 => plain("jal", Mips1),
        0x04 => plain("beq", Mips1),
        0x05 => plain("bne", Mips1),
        0x06 => plain("blez", Mips1),
        0x07 => plain("bgtz", Mips1),
        0x08 => plain("addi", Mips1),
        0x09 => plain("addiu", Mips1),
        0x0a => plain("slti", Mips1),
        0x0b => plain("sltiu", Mips1),
        0x0c => plain("andi", Mips1),
        0x0d => plain("ori", Mips1),
        0x0e => plain("xori", Mips1),
        0x0f => plain("lui", Mips1),
        0x10 => cop0(w),
        0x11 => plain("cop1", Fpu),
        0x12 => plain("cop2", Cop2),
        0x13 => plain("cop1x", Fpu),
        0x14 => plain("beql", Mips2Likely),
        0x15 => plain("bnel", Mips2Likely),
        0x16 => plain("blezl", Mips2Likely),
        0x17 => plain("bgtzl", Mips2Likely),
        0x18 => plain("daddi", Mips64),
        0x19 => plain("daddiu", Mips64),
        0x1a => plain("ldl", Mips64),
        0x1b => plain("ldr", Mips64),
        0x1c => special2(w),
        0x1d => plain("jalx", Mips16),
        0x1e => plain("radiax/op1e", Radiax),
        0x1f => special3(w),
        0x20 => plain("lb", Mips1),
        0x21 => plain("lh", Mips1),
        0x22 => plain("lwl", Mips1),
        0x23 => plain("lw", Mips1),
        0x24 => plain("lbu", Mips1),
        0x25 => plain("lhu", Mips1),
        0x26 => plain("lwr", Mips1),
        0x27 => plain("lwu", Mips64),
        0x28 => plain("sb", Mips1),
        0x29 => plain("sh", Mips1),
        0x2a => plain("swl", Mips1),
        0x2b => plain("sw", Mips1),
        0x2c => plain("sdl", Mips64),
        0x2d => plain("sdr", Mips64),
        0x2e => plain("swr", Mips1),
        0x2f => plain("cache", Cp0),
        0x30 => plain("ll", Mips2),
        0x31 => plain("lwc1", Fpu),
        0x32 => plain("lwc2", Cop2),
        0x33 => plain("pref", Mips4_32),
        0x34 => plain("lld", Mips64),
        0x35 => plain("ldc1", Fpu),
        0x36 => plain("ldc2", Cop2),
        0x37 => plain("ld", Mips64),
        0x38 => plain("sc", Mips2),
        0x39 => plain("swc1", Fpu),
        0x3a => plain("swc2", Cop2),
        0x3c => plain("scd", Mips64),
        0x3d => plain("sdc1", Fpu),
        0x3e => plain("sdc2", Cop2),
        0x3f => plain("sd", Mips64),
        _ => plain(&format!("op{op:02x}"), Unknown),
    }
}

/// Rebuild an instruction from its histogram key.
pub fn decode_key(key: &str, class: Class) -> Insn {
    Insn {
        mnemonic: key.split(' ').next().unwrap_or(key).to_string(),
        key: key.to_string(),
        class,
    }
}

/// Destination register of a load, for the load-use statistic.
pub fn load_dest(w: u32) -> Option<u32> {
    match bits(w, 26, 6) {
        0x20..=0x26 | 0x30 => Some(bits(w, 16, 5)).filter(|&r| r != 0),
        _ => None,
    }
}

/// Registers read by an instruction (approximation, enough for statistics).
pub fn reads(w: u32, insn: &Insn) -> [u32; 2] {
    let op = bits(w, 26, 6);
    let rs = bits(w, 21, 5);
    let rt = bits(w, 16, 5);
    match insn.mnemonic.as_str() {
        "nop" | "ssnop" | "ehb" | "j" | "jal" | "lui" | "syscall" | "break" | "mfhi" | "mflo"
        | "sync" | "rfe" | "eret" | "wait" | "tlbp" | "tlbr" | "tlbwi" | "tlbwr" | "mfc0"
        | "mflxc0" | "bal" => [0, 0],
        "mtc0" | "mtlxc0" => [rt, 0],
        "lwl" | "lwr" => [rs, rt],
        "sll" | "srl" | "sra" | "rotr" => [rt, 0],
        "jr" | "jalr" | "mthi" | "mtlo" | "jr.hb" | "jalr.hb" => [rs, 0],
        _ => match op {
            0x20 | 0x21 | 0x23 | 0x24 | 0x25 | 0x30 | 0x2f | 0x33 | 0x31 | 0x35 => [rs, 0],
            0x28 | 0x29 | 0x2a | 0x2b | 0x2e | 0x38 => [rs, rt],
            0x01 | 0x06 | 0x07 | 0x08..=0x0e | 0x16 | 0x17 => [rs, 0],
            _ => [rs, rt],
        },
    }
}

/// Words between the delay slot of a `bal` and its target, for a short
/// forward `bal` (at most `MAX_BAL_DATA` words skipped).
///
/// Position-independent start-up code gets its own address with
/// `bal 1f ; <delay slot> ; .gpword ... ; 1:`, leaving data in `.text`. A real
/// call returns to the word after the delay slot, so the skipped words are
/// only treated as data when they do not decode as MIPS I instructions.
pub fn bal_skip(w: u32) -> Option<u32> {
    if bits(w, 26, 6) == 0x01 && bits(w, 16, 5) == 0x11 && bits(w, 21, 5) == 0 {
        let off = (w & 0xffff) as i16 as i32;
        if off > 1 && off - 1 <= MAX_BAL_DATA as i32 {
            return Some((off - 1) as u32);
        }
    }
    None
}

pub const MAX_BAL_DATA: u32 = 4;

/// Word that lld writes between input sections of executable output
/// sections on MIPS (`sigrie 1` in MIPS32r6, reserved before).
pub const LLD_TRAP_FILL: u32 = 0x0417_0001;

#[cfg(test)]
mod tests {
    use super::*;

    fn key(w: u32) -> (String, Class) {
        let i = decode(w);
        (i.key, i.class)
    }

    #[test]
    fn reference_words() {
        assert_eq!(key(0x7c03e83b), ("rdhwr $29".into(), Class::Mips32r2));
        assert_eq!(key(0x40634000), ("mflxc0 $8".into(), Class::Lexra));
        assert_eq!(key(0x40e2a000), ("mtlxc0 $20".into(), Class::Lexra));
        assert_eq!(key(0x7c05300f), ("radiax/fn0f".into(), Class::Radiax));
        assert_eq!(key(0xc0880000), ("ll".into(), Class::Mips2));
        assert_eq!(key(0xe0880000), ("sc".into(), Class::Mips2));
        assert_eq!(key(0x0000000f), ("sync".into(), Class::Mips2));
        assert_eq!(key(0x00000034), ("teq".into(), Class::Mips2Trap));
        assert_eq!(key(0x0085100b), ("movn".into(), Class::Mips4_32));
        assert_eq!(key(0x70851002), ("mul".into(), Class::Mips32r1));
        assert_eq!(key(0x7c041420), ("seb".into(), Class::Mips32r2));
        assert_eq!(key(0x50800001), ("beql".into(), Class::Mips2Likely));
        assert_eq!(key(0x00000000), ("nop".into(), Class::Mips1));
        assert_eq!(key(0x03e00008), ("jr".into(), Class::Mips1));
        assert_eq!(key(0x0000000d), ("break".into(), Class::Mips1));
        assert_eq!(key(0x40026000), ("mfc0 $12".into(), Class::Cp0));
        assert_eq!(key(0x40026001), ("mfc0 $12,1".into(), Class::Mips32r1));
        assert_eq!(key(0x42000010), ("rfe".into(), Class::Cp0));
        assert_eq!(key(0x44420000), ("cop1".into(), Class::Fpu));
        assert_eq!(key(0x00042202), ("srl".into(), Class::Mips1));
        assert_eq!(key(0x00242202), ("rotr".into(), Class::Mips32r2));
    }

    #[test]
    fn bal_over_data() {
        // bal 1f (offset 3) ; move fp,zero ; .gpword ; .gpword ; 1: ...
        assert_eq!(bal_skip(0x04110003), Some(2));
        assert_eq!(bal_skip(0x04110001), None);
        assert_eq!(bal_skip(0x04110100), None);
        // bgezal with a real register is not a bal
        assert_eq!(bal_skip(0x04910003), None);
    }
}
