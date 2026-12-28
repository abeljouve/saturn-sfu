//! Word-by-word scan of executable code: histogram, hazards, profile check.

use std::collections::BTreeMap;

use crate::decode::{self, Class};
use crate::elf::Elf;

/// Instruction sets accepted by `isacheck check`.
pub struct Profile {
    pub name: &'static str,
    pub summary: &'static str,
    classes: &'static [Class],
    allow: &'static [&'static str],
    deny: &'static [&'static str],
}

pub const PROFILES: &[Profile] = &[
    Profile {
        name: "user",
        summary: "Taroko user space: MIPS I, ll/sc, sync, movn/movz, madd/maddu/msub/msubu, mflxc0 $8 (TLS)",
        classes: &[Class::Mips1, Class::Mips2, Class::Mips4_32],
        allow: &["mflxc0 $8", "madd", "maddu", "msub", "msubu"],
        deny: &["pref"],
    },
    Profile {
        name: "user-rdhwr",
        summary: "as user, plus rdhwr $29 (TLS through kernel emulation)",
        classes: &[Class::Mips1, Class::Mips2, Class::Mips4_32],
        allow: &["mflxc0 $8", "rdhwr $29", "madd", "maddu", "msub", "msubu"],
        deny: &["pref"],
    },
    Profile {
        name: "kernel",
        summary: "as user, plus R3000-style CP0 (mfc0/mtc0 without select, tlb*, rfe), cache and the Lexra LX registers",
        classes: &[Class::Mips1, Class::Mips2, Class::Mips4_32, Class::Cp0, Class::Lexra],
        allow: &["madd", "maddu", "msub", "msubu"],
        deny: &["pref", "sleep"],
    },
    Profile {
        name: "mips1",
        summary: "MIPS I user instructions only",
        classes: &[Class::Mips1],
        allow: &[],
        deny: &[],
    },
];

impl Profile {
    pub fn find(name: &str) -> Option<&'static Profile> {
        PROFILES.iter().find(|p| p.name == name)
    }
}

/// Profile plus command line additions.
pub struct Rules {
    pub profile: &'static Profile,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

impl Rules {
    pub fn accepts(&self, insn: &decode::Insn) -> bool {
        let hit = |k: &str| k == insn.key || k == insn.mnemonic;
        if self.deny.iter().any(|k| hit(k)) {
            return false;
        }
        if self.allow.iter().any(|k| hit(k)) {
            return true;
        }
        if self.profile.deny.iter().any(|k| hit(k)) {
            return false;
        }
        if self.profile.allow.iter().any(|k| hit(k)) {
            return true;
        }
        self.profile.classes.contains(&insn.class)
    }
}

#[derive(Default)]
pub struct Entry {
    pub count: u64,
    pub class: Option<Class>,
    pub examples: Vec<u32>,
}

#[derive(Default)]
pub struct Stats {
    pub words: u64,
    pub data_words: u64,
    pub by_key: BTreeMap<String, Entry>,
    pub loads: u64,
    pub load_use: u64,
    pub hilo: u64,
}

pub const MAX_EXAMPLES: usize = 5;

impl Stats {
    /// Scan every executable section of `elf`, except `skip`.
    pub fn scan_elf(&mut self, elf: &Elf, skip: &[String]) {
        for s in &elf.exec {
            if skip.iter().any(|n| *n == s.name) {
                continue;
            }
            let words = elf.words(s);
            self.scan(&words);
        }
    }

    /// Scan a run of (address, word) pairs.
    pub fn scan(&mut self, words: &[(u32, u32)]) {
        let mut prev: Option<u32> = None;
        let mut last_hilo_read = [false, false];
        // Data words embedded after a `bal` (PIC start-up idiom): the delay
        // slot is code, the words after it up to the branch target are data.
        let mut after_delay_slot: Option<u32> = None;
        let mut window = 0u32;
        for &(addr, w) in words {
            self.words += 1;
            if w == decode::LLD_TRAP_FILL {
                // Padding between input sections, never executed.
                self.data_words += 1;
                prev = None;
                continue;
            }
            let insn = decode::decode(w);
            if window > 0 {
                window -= 1;
                if insn.class != Class::Mips1 {
                    self.data_words += 1;
                    prev = None;
                    continue;
                }
            }
            if let Some(n) = after_delay_slot.take() {
                window = n;
            }
            if let Some(n) = decode::bal_skip(w) {
                after_delay_slot = Some(n);
            }
            let e = self.by_key.entry(insn.key.clone()).or_default();
            e.count += 1;
            e.class = Some(insn.class);
            if e.examples.len() < MAX_EXAMPLES {
                e.examples.push(addr);
            }
            // Hazards that only an interlocked core tolerates.
            if let Some(p) = prev {
                if let Some(rt) = decode::load_dest(p) {
                    self.loads += 1;
                    let pm = decode::decode(p).mnemonic;
                    let pair = (pm == "lwl" || pm == "lwr")
                        && (insn.mnemonic == "lwl" || insn.mnemonic == "lwr");
                    if !pair && decode::reads(w, &insn).contains(&rt) {
                        self.load_use += 1;
                    }
                }
            }
            if matches!(
                insn.mnemonic.as_str(),
                "mult" | "multu" | "div" | "divu" | "mthi" | "mtlo" | "madd" | "maddu" | "msub" | "msubu"
            ) && last_hilo_read.iter().any(|&b| b)
            {
                self.hilo += 1;
            }
            last_hilo_read = [last_hilo_read[1], matches!(insn.mnemonic.as_str(), "mfhi" | "mflo")];
            prev = Some(w);
        }
    }

    pub fn by_class(&self) -> BTreeMap<Class, Vec<(&str, u64)>> {
        let mut m: BTreeMap<Class, Vec<(&str, u64)>> = BTreeMap::new();
        for (k, e) in &self.by_key {
            if let Some(c) = e.class {
                m.entry(c).or_default().push((k.as_str(), e.count));
            }
        }
        for v in m.values_mut() {
            v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        }
        m
    }
}
