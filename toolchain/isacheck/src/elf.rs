//! Minimal reader for 32-bit little-endian ELF files: executable sections and
//! the symbol table, nothing else.

use std::fmt;

#[derive(Debug)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub struct Section {
    pub name: String,
    pub addr: u32,
    pub offset: usize,
    pub size: usize,
}

pub struct Symbol {
    pub name: String,
    pub addr: u32,
    pub size: u32,
}

pub struct Elf {
    pub data: Vec<u8>,
    pub machine: u16,
    pub exec: Vec<Section>,
    /// Function and untyped symbols, sorted by address.
    pub symbols: Vec<Symbol>,
}

fn u16_at(d: &[u8], o: usize) -> Result<u16, Error> {
    d.get(o..o + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| Error(format!("truncated at {o:#x}")))
}

fn u32_at(d: &[u8], o: usize) -> Result<u32, Error> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| Error(format!("truncated at {o:#x}")))
}

fn cstr(d: &[u8], o: usize) -> String {
    let s = d.get(o..).unwrap_or(&[]);
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf8_lossy(&s[..end]).into_owned()
}

const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHF_EXECINSTR: u32 = 4;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
pub const EM_MIPS: u16 = 8;

impl Elf {
    pub fn parse(data: Vec<u8>) -> Result<Elf, Error> {
        if data.len() < 52 || &data[..4] != b"\x7fELF" {
            return Err(Error("not an ELF file".into()));
        }
        if data[4] != 1 || data[5] != 1 {
            return Err(Error("not a 32-bit little-endian ELF file".into()));
        }
        let machine = u16_at(&data, 18)?;
        let phoff = u32_at(&data, 28)? as usize;
        let shoff = u32_at(&data, 32)? as usize;
        let phentsize = u16_at(&data, 42)? as usize;
        let phnum = u16_at(&data, 44)? as usize;
        let shentsize = u16_at(&data, 46)? as usize;
        let shnum = u16_at(&data, 48)? as usize;
        let shstrndx = u16_at(&data, 50)? as usize;

        let mut exec = Vec::new();
        let mut symbols = Vec::new();
        if shoff != 0 && shnum != 0 {
            let sh = |i: usize, f: usize| u32_at(&data, shoff + i * shentsize + f);
            let stroff = sh(shstrndx, 16)? as usize;
            for i in 0..shnum {
                let (name, typ, flg) = (sh(i, 0)? as usize, sh(i, 4)?, sh(i, 8)?);
                let (addr, off, size) = (sh(i, 12)?, sh(i, 16)? as usize, sh(i, 20)? as usize);
                if typ == SHT_PROGBITS && flg & SHF_EXECINSTR != 0 && size != 0 {
                    if off + size > data.len() {
                        return Err(Error(format!("section {i} out of the file")));
                    }
                    exec.push(Section {
                        name: cstr(&data, stroff + name),
                        addr,
                        offset: off,
                        size,
                    });
                }
                if typ == SHT_SYMTAB {
                    let link = sh(i, 24)? as usize;
                    let strtab = sh(link, 16)? as usize;
                    let entsize = (sh(i, 36)? as usize).max(16);
                    for k in 0..size / entsize {
                        let e = off + k * entsize;
                        let info = *data.get(e + 12).unwrap_or(&0);
                        let shndx = u16_at(&data, e + 14)?;
                        // STT_NOTYPE (0) or STT_FUNC (2), defined.
                        if (info & 0xf == 0 || info & 0xf == 2) && shndx != 0 && shndx < 0xff00 {
                            let name = cstr(&data, strtab + u32_at(&data, e)? as usize);
                            if !name.is_empty() && !name.starts_with('$') && !name.starts_with(".L") {
                                symbols.push(Symbol {
                                    name,
                                    addr: u32_at(&data, e + 4)?,
                                    size: u32_at(&data, e + 8)?,
                                });
                            }
                        }
                    }
                }
            }
        }
        if exec.is_empty() && phoff != 0 {
            // No section headers: fall back to executable segments.
            for i in 0..phnum {
                let p = phoff + i * phentsize;
                if u32_at(&data, p)? == PT_LOAD && u32_at(&data, p + 24)? & PF_X != 0 {
                    let off = u32_at(&data, p + 4)? as usize;
                    let size = (u32_at(&data, p + 16)? as usize).min(data.len().saturating_sub(off));
                    exec.push(Section {
                        name: format!("segment{i}"),
                        addr: u32_at(&data, p + 8)?,
                        offset: off,
                        size,
                    });
                }
            }
        }
        symbols.sort_by_key(|s| (s.addr, std::cmp::Reverse(s.size)));
        Ok(Elf {
            data,
            machine,
            exec,
            symbols,
        })
    }

    pub fn words(&self, s: &Section) -> Vec<(u32, u32)> {
        let addr = s.addr;
        self.data[s.offset..s.offset + s.size / 4 * 4]
            .chunks_exact(4)
            .enumerate()
            .map(|(i, b)| {
                (
                    addr.wrapping_add(4 * i as u32),
                    u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                )
            })
            .collect()
    }

    /// `symbol+offset` for an address, when a symbol precedes it.
    pub fn describe(&self, addr: u32) -> String {
        let i = self.symbols.partition_point(|s| s.addr <= addr);
        match i.checked_sub(1).map(|i| &self.symbols[i]) {
            Some(s) if addr == s.addr => s.name.clone(),
            Some(s) => format!("{}+{:#x}", s.name, addr - s.addr),
            None => String::from("?"),
        }
    }
}
