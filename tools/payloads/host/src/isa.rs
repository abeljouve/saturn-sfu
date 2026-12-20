//! MIPS32 little-endian decoder aware of the Lexra extensions, instruction
//! histograms, and the instruction-set and store checks of the payloads.
//!
//! Own decoder rather than a disassembler library: general-purpose
//! disassemblers decode the Lexra Radiax words (major opcode 0x1f) as
//! MIPS32r2 SPECIAL3 instructions.

use std::collections::BTreeMap;

/// Instruction-set class of a mnemonic: the oldest architecture level that
/// defines it, or the vendor extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Mips1,
    Mips2,
    Mips4,
    Mips32,
    Mips32r2,
    Cop0,
    Lexra,
    Fpu,
    Unknown,
}

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Class::Mips1 => "MIPS I",
            Class::Mips2 => "MIPS II",
            Class::Mips4 => "MIPS IV/32",
            Class::Mips32 => "MIPS32",
            Class::Mips32r2 => "MIPS32r2",
            Class::Cop0 => "CP0",
            Class::Lexra => "Lexra",
            Class::Fpu => "FPU",
            Class::Unknown => "unknown",
        }
    }
}

/// Kind of memory access, for the store census and the simulator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mem {
    None,
    Load(u8),
    Store(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Insn {
    pub mnemonic: &'static str,
    pub class: Class,
    pub mem: Mem,
    /// Branch or jump: the next instruction is a delay slot.
    pub branch: bool,
}

const fn i(mnemonic: &'static str, class: Class) -> Insn {
    Insn { mnemonic, class, mem: Mem::None, branch: false }
}
const fn b(mnemonic: &'static str, class: Class) -> Insn {
    Insn { mnemonic, class, mem: Mem::None, branch: true }
}
const fn ld(mnemonic: &'static str, class: Class, size: u8) -> Insn {
    Insn { mnemonic, class, mem: Mem::Load(size), branch: false }
}
const fn st(mnemonic: &'static str, class: Class, size: u8) -> Insn {
    Insn { mnemonic, class, mem: Mem::Store(size), branch: false }
}

use Class::*;

/// Decodes one instruction word.
pub fn decode(w: u32) -> Insn {
    let op = w >> 26;
    let rs = (w >> 21) & 31;
    let rt = (w >> 16) & 31;
    let sa = (w >> 6) & 31;
    let fnc = w & 63;
    if w == 0 {
        return i("nop", Mips1);
    }
    match op {
        0 => match fnc {
            0x00 => i(if w == 0x0000_00c0 { "ehb" } else { "sll" }, Mips1),
            0x01 => i("movci", Fpu),
            0x02 if rs == 1 => i("rotr", Mips32r2),
            0x02 => i("srl", Mips1),
            0x03 => i("sra", Mips1),
            0x04 => i("sllv", Mips1),
            0x06 if sa == 1 => i("rotrv", Mips32r2),
            0x06 => i("srlv", Mips1),
            0x07 => i("srav", Mips1),
            0x08 if (w >> 10) & 1 == 1 => b("jr.hb", Mips32r2),
            0x08 => b("jr", Mips1),
            0x09 if (w >> 10) & 1 == 1 => b("jalr.hb", Mips32r2),
            0x09 => b("jalr", Mips1),
            0x0a => i("movz", Mips4),
            0x0b => i("movn", Mips4),
            0x0c => i("syscall", Mips1),
            0x0d => i("break", Mips1),
            0x0f => i("sync", Mips2),
            0x10 => i("mfhi", Mips1),
            0x11 => i("mthi", Mips1),
            0x12 => i("mflo", Mips1),
            0x13 => i("mtlo", Mips1),
            0x18 => i("mult", Mips1),
            0x19 => i("multu", Mips1),
            0x1a => i("div", Mips1),
            0x1b => i("divu", Mips1),
            0x20 => i("add", Mips1),
            0x21 => i("addu", Mips1),
            0x22 => i("sub", Mips1),
            0x23 => i("subu", Mips1),
            0x24 => i("and", Mips1),
            0x25 => i("or", Mips1),
            0x26 => i("xor", Mips1),
            0x27 => i("nor", Mips1),
            0x2a => i("slt", Mips1),
            0x2b => i("sltu", Mips1),
            0x30 => i("tge", Mips2),
            0x31 => i("tgeu", Mips2),
            0x32 => i("tlt", Mips2),
            0x33 => i("tltu", Mips2),
            0x34 => i("teq", Mips2),
            0x36 => i("tne", Mips2),
            _ => i("special?", Unknown),
        },
        1 => match rt {
            0x00 => b("bltz", Mips1),
            0x01 => b("bgez", Mips1),
            0x02 => b("bltzl", Mips2),
            0x03 => b("bgezl", Mips2),
            0x08 => i("tgei", Mips2),
            0x09 => i("tgeiu", Mips2),
            0x0a => i("tlti", Mips2),
            0x0b => i("tltiu", Mips2),
            0x0c => i("teqi", Mips2),
            0x0e => i("tnei", Mips2),
            0x10 => b("bltzal", Mips1),
            0x11 => b("bgezal", Mips1),
            0x12 => b("bltzall", Mips2),
            0x13 => b("bgezall", Mips2),
            0x1f => i("synci", Mips32r2),
            _ => i("regimm?", Unknown),
        },
        2 => b("j", Mips1),
        3 => b("jal", Mips1),
        4 => b(if rs == 0 && rt == 0 { "b" } else { "beq" }, Mips1),
        5 => b("bne", Mips1),
        6 => b("blez", Mips1),
        7 => b("bgtz", Mips1),
        8 => i("addi", Mips1),
        9 => i("addiu", Mips1),
        0x0a => i("slti", Mips1),
        0x0b => i("sltiu", Mips1),
        0x0c => i("andi", Mips1),
        0x0d => i("ori", Mips1),
        0x0e => i("xori", Mips1),
        0x0f => i("lui", Mips1),
        0x10 => match rs {
            0 if fnc & 7 == 0 => i("mfc0", Cop0),
            0 => i("mfc0.sel", Cop0),
            4 if fnc & 7 == 0 => i("mtc0", Cop0),
            4 => i("mtc0.sel", Cop0),
            3 => i("mflxc0", Lexra),
            7 => i("mtlxc0", Lexra),
            0x0b => i(if (w >> 5) & 1 == 0 { "di" } else { "ei" }, Mips32r2),
            0x10..=0x1f => match fnc {
                0x01 => i("tlbr", Cop0),
                0x02 => i("tlbwi", Cop0),
                0x06 => i("tlbwr", Cop0),
                0x08 => i("tlbp", Cop0),
                0x10 => i("rfe", Cop0),
                0x18 => i("eret", Mips32),
                0x1f => i("deret", Mips32),
                0x20 => i("wait", Mips32),
                0x38 => i("sleep", Lexra),
                _ => i("cop0?", Unknown),
            },
            _ => i("cop0?", Unknown),
        },
        0x11 => i("cop1", Fpu),
        0x12 => i("cop2", Unknown),
        0x13 => i("cop1x", Fpu),
        0x14 => b("beql", Mips2),
        0x15 => b("bnel", Mips2),
        0x16 => b("blezl", Mips2),
        0x17 => b("bgtzl", Mips2),
        0x1c => match fnc {
            0x00 => i("madd", Mips32),
            0x01 => i("maddu", Mips32),
            0x02 => i("mul", Mips32),
            0x04 => i("msub", Mips32),
            0x05 => i("msubu", Mips32),
            0x20 => i("clz", Mips32),
            0x21 => i("clo", Mips32),
            0x3f => i("sdbbp", Mips32),
            _ => i("special2?", Unknown),
        },
        0x1d => b("jalx", Mips32),
        // SPECIAL3 for MIPS32r2; the Radiax extension of Lexra cores
        // reuses this major opcode.
        0x1f => match fnc {
            0x00 => i("ext", Mips32r2),
            0x04 => i("ins", Mips32r2),
            0x20 => match sa {
                0x02 => i("wsbh", Mips32r2),
                0x10 => i("seb", Mips32r2),
                0x18 => i("seh", Mips32r2),
                _ => i("bshfl?", Unknown),
            },
            0x3b => i("rdhwr", Mips32r2),
            0x0e => i("radiax.cls", Lexra),
            0x0f => i("radiax.absr", Lexra),
            0x28 => i("radiax.min", Lexra),
            0x29 => i("radiax.max", Lexra),
            _ => i("op1f?", Unknown),
        },
        0x20 => ld("lb", Mips1, 1),
        0x21 => ld("lh", Mips1, 2),
        0x22 => ld("lwl", Mips1, 4),
        0x23 => ld("lw", Mips1, 4),
        0x24 => ld("lbu", Mips1, 1),
        0x25 => ld("lhu", Mips1, 2),
        0x26 => ld("lwr", Mips1, 4),
        0x28 => st("sb", Mips1, 1),
        0x29 => st("sh", Mips1, 2),
        0x2a => st("swl", Mips1, 4),
        0x2b => st("sw", Mips1, 4),
        0x2e => st("swr", Mips1, 4),
        0x2f => i("cache", Mips32),
        0x30 => ld("ll", Mips2, 4),
        0x31 => i("lwc1", Fpu),
        0x33 => i("pref", Mips4),
        0x35 => i("ldc1", Fpu),
        0x38 => st("sc", Mips2, 4),
        0x39 => i("swc1", Fpu),
        0x3d => i("sdc1", Fpu),
        _ => i("op?", Unknown),
    }
}

/// Instructions the payload harness may use: present in the vendor
/// firmware (boot loaders, kernel and user space all use them).
pub fn harness_allowed(insn: &Insn) -> bool {
    match insn.class {
        Mips1 => true,
        Mips4 => matches!(insn.mnemonic, "movn" | "movz"),
        Cop0 => matches!(insn.mnemonic, "mfc0" | "mtc0"),
        _ => false,
    }
}

/// A minimal ELF32 little-endian reader: section names, addresses, bytes.
pub struct Section {
    pub name: String,
    pub addr: u32,
    pub data: Vec<u8>,
    pub exec: bool,
}

pub fn elf_sections(elf: &[u8]) -> Result<Vec<Section>, String> {
    let u16_at = |o: usize| -> Result<u16, String> {
        elf.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or("truncated ELF".to_string())
    };
    let u32_at = |o: usize| -> Result<u32, String> {
        elf.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or("truncated ELF".to_string())
    };
    if elf.get(0..4) != Some(b"\x7fELF") || elf[4] != 1 || elf[5] != 1 {
        return Err("not a 32-bit little-endian ELF file".into());
    }
    if u16_at(18)? != 8 {
        return Err("not a MIPS ELF file".into());
    }
    let shoff = u32_at(32)? as usize;
    let shentsize = u16_at(46)? as usize;
    let shnum = u16_at(48)? as usize;
    let shstrndx = u16_at(50)? as usize;
    let sh = |k: usize, f: usize| u32_at(shoff + k * shentsize + f);
    let stroff = sh(shstrndx, 16)? as usize;
    let mut out = Vec::new();
    for k in 0..shnum {
        let name_off = sh(k, 0)? as usize;
        let typ = sh(k, 4)?;
        let flags = sh(k, 8)?;
        let addr = sh(k, 12)?;
        let off = sh(k, 16)? as usize;
        let size = sh(k, 20)? as usize;
        let name_bytes = &elf[stroff + name_off..];
        let end = name_bytes.iter().position(|&c| c == 0).unwrap_or(0);
        let name = String::from_utf8_lossy(&name_bytes[..end]).into_owned();
        let data = if typ == 8 { Vec::new() } else { elf.get(off..off + size).ok_or("truncated section")?.to_vec() };
        out.push(Section { name, addr, data, exec: flags & 4 != 0 });
    }
    Ok(out)
}

/// Mnemonic counts of one code section.
#[derive(Default)]
pub struct Histogram {
    pub counts: BTreeMap<(Class, &'static str), u64>,
    pub words: u64,
}

impl Histogram {
    pub fn add(&mut self, w: u32) {
        let d = decode(w);
        *self.counts.entry((d.class, d.mnemonic)).or_default() += 1;
        self.words += 1;
    }

    pub fn of(data: &[u8]) -> Histogram {
        let mut h = Histogram::default();
        for c in data.chunks_exact(4) {
            h.add(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        }
        h
    }

    pub fn render(&self, title: &str) -> String {
        let mut s = format!("{title}: {} words\n", self.words);
        let mut by_class: BTreeMap<Class, u64> = BTreeMap::new();
        for ((c, _), n) in &self.counts {
            *by_class.entry(*c).or_default() += n;
        }
        for (c, n) in &by_class {
            s += &format!("  {:<10} {n}\n", c.name());
        }
        for ((c, m), n) in &self.counts {
            s += &format!("    {:<10} {:<14} {n}\n", c.name(), m);
        }
        s
    }
}

/// Result of the static store census of one code section.
#[derive(Default, Debug)]
pub struct Census {
    /// Constant addresses stored to (`lui` base + offset), with the store.
    pub const_stores: Vec<(u32, u32, &'static str)>,
    /// Stores whose base register is not a tracked constant (stack, data,
    /// and the checked write helpers).
    pub dynamic_stores: u64,
    /// Every 32-bit constant formed by `lui` + `addiu`/`ori`, or used as a
    /// load or store base, in the I/O ranges (KSEG1 above the RAM).
    pub io_constants: Vec<(u32, u32)>,
}

fn sext16(v: u32) -> u32 {
    v as u16 as i16 as i32 as u32
}

/// Tracks `lui` constants through straight-line code (forgotten at every
/// branch target is not known, so at every branch and jump) and records the
/// constant addresses of stores and the I/O constants formed.
///
/// Limits, by construction: this is static. It bounds the constant targets
/// an image can store to; it does not see addresses computed at run time
/// (those go through the checked helpers of `bare::mmio`, or are stack and
/// data accesses), and it does not prove a store happens.
pub fn census(addr: u32, data: &[u8]) -> Census {
    let mut c = Census::default();
    let mut known: [Option<u32>; 32] = [None; 32];
    known[0] = Some(0);
    let io = |v: u32| (0xb000_0000..=0xbfff_ffff).contains(&v);
    let mut slot = false;
    for (k, ch) in data.chunks_exact(4).enumerate() {
        let w = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
        let pc = addr + 4 * k as u32;
        let d = decode(w);
        let op = w >> 26;
        let rs = ((w >> 21) & 31) as usize;
        let rt = ((w >> 16) & 31) as usize;
        let imm = w & 0xffff;
        match d.mem {
            Mem::Store(_) => match known[rs] {
                Some(base) => c.const_stores.push((pc, base.wrapping_add(sext16(imm)), d.mnemonic)),
                None => c.dynamic_stores += 1,
            },
            Mem::Load(_) => {
                if let Some(base) = known[rs] {
                    let a = base.wrapping_add(sext16(imm));
                    if io(a) {
                        c.io_constants.push((pc, a));
                    }
                }
            }
            Mem::None => {}
        }
        // Destination register of this instruction, and its new value.
        let mut dest: Option<(usize, Option<u32>)> = None;
        match op {
            0x0f => dest = Some((rt, Some(imm << 16))),
            0x09 => dest = Some((rt, known[rs].map(|v| v.wrapping_add(sext16(imm))))),
            0x0d => dest = Some((rt, known[rs].map(|v| v | imm))),
            0x08 | 0x0a..=0x0c | 0x0e => dest = Some((rt, None)),
            0x20..=0x26 | 0x30 | 0x38 => dest = Some((rt, None)),
            0x00 => dest = Some((((w >> 11) & 31) as usize, None)),
            0x10 if rs == 0 || rs == 3 => dest = Some((rt, None)),
            0x1c | 0x1f => dest = Some((((w >> 11) & 31) as usize, None)),
            0x03 => dest = Some((31, None)),
            _ => {}
        }
        if let Some((r, v)) = dest {
            if r != 0 {
                if let (Some(v), true) = (v, op == 0x09 || op == 0x0d) {
                    if io(v) {
                        c.io_constants.push((pc, v));
                    }
                }
                known[r] = v;
            }
        }
        // Forget everything after a branch's delay slot: the next
        // instruction may be reached from elsewhere.
        if slot {
            known = [None; 32];
            known[0] = Some(0);
        }
        slot = d.branch;
    }
    c
}

/// Address ranges no payload may store to by constant address: the flash
/// controllers, the OTP controller and the eFuse block. Physical ranges,
/// compared after masking the segment bits.
pub const FORBIDDEN_STORE: [(u32, u32, &str); 4] = [
    (0x1222_0000, 0x1222_4000, "flash controllers"),
    (0x1222_4098, 0x1222_40d8, "SPI controller"),
    (0x1a00_0000, 0x1a00_1000, "OTP"),
    (0x1c10_0190, 0x1c10_01a4, "eFuse"),
];

/// Constant store targets a payload may use: UART0 TX_DATA, CFG,
/// RX_SAMPLE; GPIO bank 0 CFG and OUT (physical).
pub const ALLOWED_IO_STORE: [u32; 5] = [0x1222_4158, 0x1222_4148, 0x1222_4150, 0x1222_4280, 0x1222_4284];

/// Further constant store targets of one image, physical ranges. `smpprobe`
/// starts the second core: its exception dispatcher sets the two reset bits of
/// the second core in GLOBAL+0x28 when the first core faults, and the reset
/// stub of the second core writes its report in the reset vector window of
/// that core, which entry 7 of its translation unit sends to the on-chip SRAM
/// or to scratch DRAM.
pub const ALLOWED_IO_STORE_BY_IMAGE: [(&str, u32, u32); 2] =
    [("smpprobe", 0x1c10_0028, 0x1c10_002c), ("smpprobe", 0x1fc0_0400, 0x1fc0_0414)];

/// Whether `image` may store to the physical address `p` by constant address.
pub fn io_store_allowed(image: &str, p: u32) -> bool {
    ALLOWED_IO_STORE.contains(&p)
        || ALLOWED_IO_STORE_BY_IMAGE.iter().any(|&(name, from, to)| name == image && (from..to).contains(&p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_known_words() {
        assert_eq!(decode(0x7085_1002).mnemonic, "mul");
        assert_eq!(decode(0x7c04_100f).mnemonic, "radiax.absr");
        assert_eq!(decode(0x4062_4000).mnemonic, "mflxc0");
        assert_eq!(decode(0x4200_0010).mnemonic, "rfe");
        assert_eq!(decode(0x0000_000f).mnemonic, "sync");
        assert_eq!(decode(0x7c03_e83b).mnemonic, "rdhwr");
        assert_eq!(decode(0x0085_100b).mnemonic, "movn");
        assert_eq!(decode(0x5004_0002).mnemonic, "beql");
        assert_eq!(decode(0x3c1a_a000).mnemonic, "lui");
        assert!(harness_allowed(&decode(0x4009_6000))); // mfc0 t1, Status
        assert!(!harness_allowed(&decode(0x0000_000f)));
    }

    #[test]
    fn census_tracks_lui_bases() {
        // lui t0,0xb222 ; sw t1,0x4158(t0) ; lui t1,0xba00 ; lw v0,0x800(t1) ; sw a0,0(sp)
        let words: [u32; 5] = [0x3c08_b222, 0xad09_4158, 0x3c09_ba00, 0x8d22_0800, 0xafa4_0000];
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let c = census(0x1000, &bytes);
        assert_eq!(c.const_stores, vec![(0x1004, 0xb222_4158, "sw")]);
        assert_eq!(c.dynamic_stores, 1);
        assert!(c.io_constants.iter().any(|&(_, a)| a == 0xba00_0800));
    }
}
