// SPDX-License-Identifier: GPL-2.0-or-later
//! The second stage of this repository (`bl2/`), from the SRAM as the boot
//! ROM left it to the jump into U-Boot.
//!
//! The DDR is plain memory. Its controller and PHY are registers that keep
//! what is written, with the status bits the stage waits for: the DDR
//! bring-up is run, not judged. The CP0 counter advances at every read.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use unicorn_engine::{Arch, Mode, Prot, RegisterMIPS as R, Unicorn};

use crate::bl1::BL2_ENTRY;
use crate::spinand::{self, SpiNand};

const SRAM: u64 = 0x1800_0000;
const PER: u64 = 0x1222_0000;
const UART_TX: u32 = 0x4158;
const UART_INFO: u32 = 0x4160;
const FLASH: u32 = 0x3000;
const UBOOT: u64 = 0x8400_0000;
/// What the boot ROM passes to the second stage.
const ROM_ARGUMENT: u64 = 0x9800_0000;

pub struct Outcome {
    pub console: String,
    pub end: String,
    pub entered_uboot: bool,
    /// The stage printed why it stops, and stays there.
    pub stopped: bool,
    pub flash_otp: bool,
    ddr: Vec<u8>,
}

impl Outcome {
    pub fn uboot(&self, len: usize) -> &[u8] {
        &self.ddr[..len]
    }
}

struct State {
    chip: SpiNand,
    console: String,
    registers: HashMap<u32, u32>,
    count: u32,
    entered: bool,
}

type Shared = Rc<RefCell<State>>;

/// Status registers of the DDR block, once the operation they tell of ended.
fn status(register: u32, stored: u32) -> u32 {
    match register {
        0x1c10_870c => 1,                    // PLL stable
        0x1c10_8388 => 0x11 << 1 | 1,        // RZQ calibration, code 0x11
        0x1c10_8220 => 0x8003_96da,          // ZQ calibration, no error
        0x1c10_8714 => stored & 0x7fff_ffff, // self-test memory access
        0x1c10_86dc => 0,                    // self-test, no lane in error
        _ => stored,
    }
}

pub fn run(sram: &[u8], flash: &[u8]) -> Outcome {
    let state: Shared = Rc::new(RefCell::new(State {
        chip: SpiNand::new(flash),
        console: String::new(),
        registers: HashMap::new(),
        count: 0,
        entered: false,
    }));
    let mode = Mode::MIPS32 | Mode::LITTLE_ENDIAN;
    let mut uc = Unicorn::new_with_data(Arch::MIPS, mode, state.clone()).expect("unicorn");
    uc.mem_map(SRAM, sram.len() as u64, Prot::ALL).unwrap();
    uc.mem_write(SRAM, sram).unwrap();
    uc.mem_map(0, 256 << 20, Prot::ALL).unwrap();

    uc.mmio_map(
        PER,
        0x1_0000,
        Some(|uc: &mut Unicorn<'_, Shared>, at: u64, _: usize| {
            let s = uc.get_data().borrow();
            match at as u32 {
                // Transmitter ready, nothing received.
                UART_INFO => 1 << 3 | 1 << 1,
                a if a == FLASH + spinand::DATA => s.chip.data.into(),
                _ => 0,
            }
        }),
        Some(|uc: &mut Unicorn<'_, Shared>, at: u64, _: usize, v: u64| {
            let mut s = uc.get_data().borrow_mut();
            match at as u32 {
                UART_TX => s.console.push(v as u8 as char),
                a @ FLASH..0x4000 => s.chip.write(a - FLASH, v as u32),
                _ => {}
            }
        }),
    )
    .unwrap();
    for base in [0x1c10_0000u32, 0x1c10_8000, 0x1c10_9000] {
        uc.mmio_map(
            base.into(),
            0x1000,
            Some(move |uc: &mut Unicorn<'_, Shared>, at: u64, _: usize| {
                let a = base + at as u32;
                let stored = uc.get_data().borrow().registers.get(&a).copied().unwrap_or(0);
                status(a, stored).into()
            }),
            Some(move |uc: &mut Unicorn<'_, Shared>, at: u64, _: usize, v: u64| {
                uc.get_data().borrow_mut().registers.insert(base + at as u32, v as u32);
            }),
        )
        .unwrap();
    }

    // "mfc0 rt, $9": the counter does not run in the emulator. Each read is
    // 100 us later than the one before, at 667 MHz.
    let start = BL2_ENTRY as usize & 0x7_ffff;
    for (i, w) in sram[start..].chunks_exact(4).enumerate() {
        let word = u32::from_le_bytes(w.try_into().unwrap());
        if word & 0xffe0_ffff != 0x4000_4800 {
            continue;
        }
        let at = u64::from(BL2_ENTRY) + 4 * i as u64;
        let rt = R::ZERO as i32 + (word >> 16 & 31) as i32;
        uc.add_code_hook(at, at, move |uc, pc, _| {
            let count = {
                let mut s = uc.get_data().borrow_mut();
                s.count = s.count.wrapping_add(66_700);
                s.count
            };
            uc.reg_write(rt, count.into()).unwrap();
            uc.reg_write(R::PC, pc + 4).unwrap();
        })
        .unwrap();
    }
    uc.add_code_hook(UBOOT, UBOOT, |uc, _, _| {
        uc.get_data().borrow_mut().entered = true;
        uc.emu_stop().unwrap();
    })
    .unwrap();

    uc.reg_write(R::A0, ROM_ARGUMENT).unwrap();
    let result = uc.emu_start(BL2_ENTRY.into(), 0, 0, 400_000_000);
    let pc = uc.reg_read(R::PC).unwrap();
    let ddr = uc.mem_read_as_vec(UBOOT & 0x1fff_ffff, 1 << 20).unwrap();
    let s = state.borrow();
    let end = match (&s.chip.fault, s.entered, result) {
        (Some(fault), ..) => format!("flash access the chip would refuse: {fault}"),
        (None, true, _) => "jump to U-Boot".into(),
        (None, false, Ok(())) => format!("still at {pc:#010x} after 4e8 instructions"),
        (None, false, Err(e)) => format!("{e:?} at {pc:#010x}"),
    };
    Outcome {
        console: s.console.clone(),
        end,
        entered_uboot: s.entered && s.chip.fault.is_none(),
        stopped: !s.entered && s.chip.fault.is_none() && result.is_ok(),
        flash_otp: s.chip.otp,
        ddr,
    }
}
