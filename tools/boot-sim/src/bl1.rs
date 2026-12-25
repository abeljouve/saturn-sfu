// SPDX-License-Identifier: GPL-2.0-or-later
//! The boot ROM (BL1), from its reset entry to its jump into BL2.
//!
//! The code of the ROM runs: start-up, partition table, firmware package,
//! certificates, signatures and digests. What is replaced is the hardware
//! around it, at the entry of a few functions of the ROM:
//!
//! - the console output and the delays;
//! - the OTP driver: its copy of the fuses in the SRAM is filled from a
//!   file, and its controller is plain memory, compared at the end;
//! - the identification of the serial NAND: a W25N01GV without a bad block.
//!   The page reads run, only the registers of the controller are fed;
//! - the cache maintenance, and the Lexra instruction `absr`, which the
//!   emulator does not know.
//!
//! A path that would program a fuse stops the run.

use std::cell::RefCell;
use std::rc::Rc;

use sfu_flash::pki;
use unicorn_engine::{Arch, Mode, Prot, RegisterMIPS as R, Unicorn};

/// The part of the ROM that holds code and data.
pub const ROM_SIZE: usize = 0x1_8000;
pub const ROM_SHA256: &str = "9ec0072db86cb57db7bcdfc9ae03eba8031dacacf9aff29e488ff4de13a021cb";
/// Bytes of the fuses that BL1 copies to the SRAM.
pub const OTP_SIZE: usize = 0x3e0;
pub const BL2_ENTRY: u32 = 0x9805_5000;

const ROM: u32 = 0x9fc0_0000;
const RESET: u32 = 0x9fc0_0490;
const SRAM_SIZE: usize = 0x8_0000;
const OTP_COPY: u32 = 0xb807_fc00;
const OTP_WINDOW: u64 = 0x1a00_0000;
/// Root key digest in the fuses.
const ROOT_DIGEST: usize = 0x30;
const PAGE: usize = 0x800;

/// Fuses with a root key digest that belongs to no key: an image that starts
/// with them does not depend on the digest of a unit.
pub fn default_otp() -> Vec<u8> {
    let mut otp = vec![0; OTP_SIZE];
    otp[ROOT_DIGEST..ROOT_DIGEST + 32].copy_from_slice(&pki::sha256(b"no such root key"));
    otp
}

pub struct Outcome {
    pub console: String,
    pub end: String,
    pub started_bl2: bool,
    pub otp_touched: bool,
    pub sram: Vec<u8>,
}

struct State {
    flash: Vec<u8>,
    otp: Vec<u8>,
    console: String,
    end: Option<String>,
    started: bool,
    page: usize,
    at: usize,
}

type Uc<'a> = Unicorn<'a, Rc<RefCell<State>>>;

fn physical(a: u32) -> u64 {
    u64::from(a & 0x1fff_ffff)
}
fn reg(uc: &Uc<'_>, r: R) -> u32 {
    uc.reg_read(r).unwrap() as u32
}
fn load(uc: &Uc<'_>, a: u32) -> u32 {
    let mut b = [0; 4];
    // An address outside of the memory reads as zero: only arguments of the
    // messages of the ROM are read this way.
    let _ = uc.mem_read(physical(a), &mut b);
    u32::from_le_bytes(b)
}
fn store(uc: &mut Uc<'_>, a: u32, words: &[u32]) {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    uc.mem_write(physical(a), &bytes).unwrap();
}
fn text(uc: &Uc<'_>, a: u32) -> String {
    let mut out = String::new();
    for i in 0..400 {
        let mut b = [0];
        if uc.mem_read(physical(a.wrapping_add(i)), &mut b).is_err() || b[0] == 0 {
            break;
        }
        out.push(b[0] as char);
    }
    out
}

/// Returns `v` to the caller of the function that was just entered.
fn give_back(uc: &mut Uc<'_>, v: u32) {
    uc.reg_write(R::V0, v.into()).unwrap();
    let ra = uc.reg_read(R::RA).unwrap();
    uc.reg_write(R::PC, ra).unwrap();
}
fn stop(uc: &mut Uc<'_>, why: String) {
    uc.get_data().borrow_mut().end.get_or_insert(why);
    uc.emu_stop().unwrap();
}

/// The `printf` of the ROM: the conversions it uses, widths ignored.
fn format(uc: &Uc<'_>) -> String {
    let f = text(uc, reg(uc, R::A0));
    let sp = reg(uc, R::SP);
    let mut args = [R::A1, R::A2, R::A3]
        .map(|r| reg(uc, r))
        .into_iter()
        .chain((0..4).map(|i| load(uc, sp + 16 + 4 * i)));
    let mut out = String::new();
    let mut chars = f.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let kind = chars.by_ref().find(|c| !"0123456789lz.-#".contains(*c));
        if matches!(kind, None | Some('%')) {
            out.push('%');
            continue;
        }
        let v = args.next().unwrap_or(0);
        match kind.unwrap() {
            's' => out += &text(uc, v),
            'd' | 'i' => out += &(v as i32).to_string(),
            'u' => out += &v.to_string(),
            'c' => out.push(v as u8 as char),
            _ => out += &format!("{v:x}"),
        }
    }
    out
}

fn on(uc: &mut Uc<'_>, at: &[u32], f: impl Fn(&mut Uc<'_>, u32) + Copy + 'static) {
    for &a in at {
        uc.add_code_hook(a.into(), a.into(), move |uc, pc, _| f(uc, pc as u32)).unwrap();
    }
}

/// `absr rd, rt` is taken out of the ROM and done by a hook.
fn replace_absr(uc: &mut Uc<'_>, rom: &[u8]) {
    for at in [0x4748usize, 0x5930, 0x6ae0] {
        let word = u32::from_le_bytes(rom[at..at + 4].try_into().unwrap());
        let (rt, rd) = (word >> 16 & 31, word >> 11 & 31);
        store(uc, ROM + at as u32, &[0]);
        on(uc, &[ROM + at as u32], move |uc, _| {
            let v = uc.reg_read(R::ZERO as i32 + rt as i32).unwrap() as u32 as i32;
            uc.reg_write(R::ZERO as i32 + rd as i32, v.unsigned_abs().into()).unwrap();
        });
    }
}

fn hook(uc: &mut Uc<'_>) {
    // Console: tf_printf, printf, putchar, console_core_putc.
    on(uc, &[0x9fc1_0224, 0x9fc1_0518], |uc, _| {
        let line = format(uc);
        uc.get_data().borrow_mut().console += &line;
        give_back(uc, 0);
    });
    on(uc, &[0x9fc1_05b0, 0x9fc1_3478], |uc, _| {
        let c = reg(uc, R::A0);
        uc.get_data().borrow_mut().console.push(c as u8 as char);
        give_back(uc, c);
    });
    // udelay, and the two cache functions, in both segments.
    on(
        uc,
        &[0x9fc1_2e70, 0x9fc1_229c, 0x9fc1_22c8, 0xbfc1_229c, 0xbfc1_22c8],
        |uc, _| give_back(uc, 0),
    );
    // Initialisation of the OTP driver: its descriptor, and the copy.
    on(uc, &[0x9fc1_277c], |uc, _| {
        const DESCRIPTOR: u32 = 0x9807_8ab0;
        store(uc, DESCRIPTOR, &[1, 0xba00_0000, 0x1f00, OTP_COPY, 0x7c, 20000, 20000, 0, 1, 1]);
        let otp = uc.get_data().borrow().otp.clone();
        uc.mem_write(physical(OTP_COPY), &otp).unwrap();
        give_back(uc, DESCRIPTOR);
    });
    // Initialisation of the serial NAND: register base, page and spare area,
    // masks, block and chip size, no bad block.
    on(uc, &[0x9fc0_e97c], |uc, _| {
        store(
            uc,
            0x9807_8b44,
            &[
                0, 0, 0, 0, 0, 0xb222_3000, 1, 0x0800_0040, 0x7ff, 0x2_0000, 0x1_ffff, 0x0800_0000,
                0x0040_0400, 0, 0,
            ],
        );
        store(uc, 0x9807_8930, &[0]);
        give_back(uc, 0);
    });
    // Page reads: the page, the column, then each word of the data register.
    // The controller is always ready and no page has an error.
    on(uc, &[0x9fc0_e3d4], |uc, _| {
        let page = reg(uc, R::A1) as usize;
        uc.get_data().borrow_mut().page = page;
    });
    on(uc, &[0x9fc0_df20], |uc, _| {
        let column = reg(uc, R::A1) as usize & 0xfff;
        let mut s = uc.get_data().borrow_mut();
        s.at = s.page * PAGE + column;
    });
    on(uc, &[0x9fc0_e0a8, 0x9fc0_e100], |uc, _| {
        let word = {
            let mut s = uc.get_data().borrow_mut();
            let at = s.at;
            s.at += 4;
            s.flash.get(at..at + 4).map_or(u32::MAX, |b| u32::from_le_bytes(b.try_into().unwrap()))
        };
        store(uc, 0xb222_303c, &[word]);
    });
    on(uc, &[0x9fc0_e25c], |uc, _| store(uc, 0xb222_303c, &[0]));
    on(uc, &[0x9fc0_dee8], |uc, _| store(uc, 0xb222_3010, &[0]));

    // The ends of the run.
    on(uc, &[BL2_ENTRY], |uc, _| {
        uc.get_data().borrow_mut().started = true;
        stop(uc, "jump to the second stage".into());
    });
    on(uc, &[0x9fc0_145c], |uc, _| stop(uc, "serial monitor of the boot ROM".into()));
    on(uc, &[0x9fc1_2f94, 0x9fc1_2ffc, 0x9fc1_3004], |uc, _| stop(uc, "the boot ROM gives up".into()));
    on(uc, &[0x9fc1_2eec, 0x9fc1_2f00], |uc, _| stop(uc, "exception in the boot ROM".into()));
    // Programming of a fuse, of either minimum version, and of a counter.
    on(uc, &[0x9fc1_28e0, 0x9fc1_2a94, 0x9fc1_2b2c, 0x9fc0_c340], |uc, pc| {
        stop(uc, format!("DANGER: the boot ROM would program the OTP ({pc:#010x})"))
    });
}

pub fn run(rom: &[u8], otp: &[u8], flash: &[u8]) -> Outcome {
    let state = Rc::new(RefCell::new(State {
        flash: flash.to_vec(),
        otp: otp.to_vec(),
        console: String::new(),
        end: None,
        started: false,
        page: 0,
        at: 0,
    }));
    let mode = Mode::MIPS32 | Mode::LITTLE_ENDIAN;
    let mut uc = Unicorn::new_with_data(Arch::MIPS, mode, state.clone()).expect("unicorn");
    for (base, size) in [
        (physical(ROM), ROM_SIZE as u64),
        (physical(0x9800_0000), SRAM_SIZE as u64),
        (0x1c10_0000, 0x1_0000), // GLOBAL
        (0x1222_0000, 0x1_0000), // flash controller, UART, watchdog
        (OTP_WINDOW, 0x1000),
    ] {
        uc.mem_map(base, size, Prot::ALL).unwrap();
    }
    uc.mem_write(physical(ROM), rom).unwrap();
    // Boot straps of the board: start from the serial NAND.
    store(&mut uc, 0xbc10_0034, &[0x8888]);
    replace_absr(&mut uc, rom);
    hook(&mut uc);
    uc.add_intr_hook(|uc, n| stop(uc, format!("processor exception {n}"))).unwrap();

    uc.reg_write(R::SP, 0x9807_6200).unwrap();
    let result = uc.emu_start(RESET.into(), 0, 0, 3_000_000_000);
    let pc = reg(&uc, R::PC);
    let window = uc.mem_read_as_vec(OTP_WINDOW, 0x1000).unwrap();
    let sram = uc.mem_read_as_vec(physical(0x9800_0000), SRAM_SIZE).unwrap();
    let mut s = state.borrow_mut();
    let danger = s.end.as_ref().is_some_and(|e| e.starts_with("DANGER"));
    Outcome {
        console: std::mem::take(&mut s.console),
        end: s.end.take().unwrap_or_else(|| match result {
            Ok(()) => format!("no end after 3e9 instructions, at {pc:#010x}"),
            Err(e) => format!("{e:?} at {pc:#010x}"),
        }),
        started_bl2: s.started,
        otp_touched: danger || window.iter().any(|b| *b != 0),
        sram,
    }
}
