//! A test bench for the bare-metal payloads: a Unicorn MIPS32 core, with the
//! parts of the CA8271A the payloads depend on modelled around it.
//!
//! Unicorn does not deliver MIPS exceptions through the exception vectors:
//! it reports them to a hook and moves on. This bench therefore decodes every
//! instruction before it executes and takes the exceptions itself:
//!
//! - instructions the selected [`IsaModel`] does not implement raise RI;
//!   coprocessor 1 raises CpU; `break`, `syscall` and the conditional traps
//!   raise Bp, Sys and Tr; misaligned loads and stores raise AdEL and AdES;
//!   loads in [`Config::bus_error`] raise DBE;
//! - user-segment loads and stores go through the 64-entry TLB with the
//!   R3000 layout (EntryHi VPN 31:12, ASID 11:6; EntryLo PFN 31:12, N, D, V,
//!   G at bits 11 to 8): no match raises a TLB miss (vector 0x80000000), a
//!   match without V raises TLBL/TLBS and a store without D raises Mod
//!   (general vector), two matches stop the run (TLB shutdown). The bench
//!   performs the translated access itself: the DRAM, or a physical window of
//!   [`Config::windows`] that aliases the DRAM or raises a bus error;
//! - exception entry follows the R3000 model of the Taroko core (KU/IE stack
//!   pushed in Status, general vector at 0x80000080, TLB miss at 0x80000000),
//!   or the MIPS32 model (EXL, vector 0x80000180) with [`IsaModel::Mips32r2`];
//!   with Status.BEV set the run stops, as the boot ROM handler would take it;
//! - coprocessor 0 (`mfc0`, `mtc0`, `rfe`, the TLB instructions) and the Lexra
//!   registers (`mflxc0`, `mtlxc0`) are emulated by the bench: PRId 0xdc02,
//!   64 TLB entries, Count advancing by one per instruction.
//!
//! Peripherals: UART0 with a one-byte holding register and a shift register
//! whose character time is [`Config::ticks_per_char`]; GPIO bank 0..3; an
//! external watchdog on GPIO3 modelled after a SGM706 (disabled while its
//! input floats, timer restarted by each edge); readable SoC registers; OTP,
//! boot ROM and boot SRAM filled with known patterns.
//!
//! Every store to the I/O space is logged. Stores outside UART0 and GPIO
//! bank 0, and any store to the OTP, ROM, flash controllers or eFuse, are
//! reported as forbidden.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;

use sfu_payload_host::isa::{self, Class, Mem};
use unicorn_engine::{Arch, Mips32CpuModel, Mode, Prot, Unicorn};

pub const DRAM_SIZE: u64 = 256 << 20;
pub const RET_MAGIC: u32 = 0x8000_1000;
pub const UBOOT_SP: u32 = 0x83f0_0000;
pub const UBOOT_GD: u32 = 0x8f00_1234;
pub const UBOOT_GP: u32 = 0x8404_f220;
pub const UBOOT_STATUS: u32 = 0x1040_0000;
pub const ARGV_AREA: u32 = 0x8300_0000;

pub const OTP_PHYS: u32 = 0x1a00_0000;
pub const ROM_PHYS: u32 = 0x1fc0_0000;
pub const ROM_SIZE: u32 = 0x2_0000;
pub const SRAM_PHYS: u32 = 0x1800_0000;
pub const SRAM_SIZE: u32 = 0x8_0000;
pub const PER_PHYS: u32 = 0x1222_0000;
pub const GLOBAL_PHYS: u32 = 0x1c10_0000;

/// Which optional instructions the simulated core implements.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IsaModel {
    /// What the vendor firmware shows: MIPS I, `ll`/`sc`/`sync`, `movn`/`movz`,
    /// `cache`, `wait`, the R3000 exception model and the Lexra coprocessor 0
    /// registers. Everything else raises RI. This is an assumption to test
    /// the payloads against, not a measurement of the core.
    Taroko,
    /// A MIPS32r2 core (Unicorn 24Kc) with the MIPS32 exception model; Lexra
    /// and Radiax raise RI.
    Mips32r2,
}

#[derive(Clone)]
pub struct Config {
    pub isa: IsaModel,
    pub ticks_per_char: u64,
    /// SGM706-like watchdog on GPIO3: ticks without an edge before reset.
    pub wdt_timeout: Option<u64>,
    /// Bytes typed on the console: (tick at which it arrives, byte).
    pub rx: Vec<(u64, u8)>,
    pub max_insns: u64,
    pub status: u32,
    /// Physical ranges whose loads raise a bus error.
    pub bus_error: Vec<(u32, u32)>,
    /// Level of the GPIO inputs of bank 0.
    pub gpio0_in: u32,
    /// Physical ranges above the DRAM reached through the TLB: (start, end,
    /// behaviour). Any other physical address outside the DRAM raises DBE
    /// when read through the TLB.
    pub windows: Vec<(u32, u32, Window)>,
    /// Initial TLB entries (EntryHi, EntryLo); all zero by default.
    pub tlb: Vec<(u32, u32)>,
    /// Bytes written to the DRAM before the image: (physical address, data).
    pub dram_init: Vec<(u32, Vec<u8>)>,
    /// Records every store to the DRAM, through any segment, in
    /// [`Run::dram_stores`].
    pub log_dram_stores: bool,
    /// DRAM words read after the run into [`Run::read_back`] (physical).
    pub read_back: Vec<u32>,
}

/// What a physical window above the DRAM does.
#[derive(Clone, Copy, Debug)]
pub enum Window {
    /// Returns the DRAM at `(address - start + base) xor xor`, modulo the
    /// DRAM size; stores reach the same word.
    Dram { base: u32, xor: u32 },
    /// Every access raises a bus error.
    BusError,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            isa: IsaModel::Taroko,
            ticks_per_char: 200,
            wdt_timeout: None,
            rx: Vec::new(),
            max_insns: 200_000_000,
            status: UBOOT_STATUS,
            bus_error: Vec::new(),
            gpio0_in: 0xffff_ff3f,
            windows: Vec::new(),
            tlb: Vec::new(),
            dram_init: Vec::new(),
            log_dram_stores: false,
            read_back: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Returned to the caller (U-Boot) with this `v0`.
    Returned(u32),
    /// An exception with Status.BEV set: the boot ROM handler would print it.
    RomHandler { code: u32, epc: u32 },
    /// The external watchdog reset the board at this tick.
    Reset(u64),
    /// The instruction budget ran out.
    Timeout,
    /// Unicorn stopped with an error.
    Error(String),
}

#[derive(Default)]
struct Uart {
    out: Vec<u8>,
    holding: Option<(u8, u64)>,
    shift_free_at: u64,
    overruns: u32,
    cfg: u32,
    rx_sample: u32,
    /// (tick, byte, cfg at that time) per transmitted character.
    log: Vec<(u64, u8, u32)>,
}

impl Uart {
    fn advance(&mut self, now: u64, tpc: u64) {
        if let Some((c, at)) = self.holding {
            let start = self.shift_free_at.max(at);
            if start <= now {
                self.shift_free_at = start + tpc;
                self.out.push(c);
                self.log.push((start, c, self.cfg));
                self.holding = None;
            }
        }
    }
}

#[derive(Default)]
struct Wdt {
    driven: bool,
    level: bool,
    last_edge: u64,
    edges: u64,
}

/// State of the simulated machine, outside the Unicorn core.
pub struct Model {
    cfg: Config,
    insns: u64,
    // CP0
    status: u32,
    cause: u32,
    epc: u32,
    badvaddr: u32,
    entryhi: u32,
    entrylo: u32,
    index: u32,
    context: u32,
    compare: u32,
    cctl: u32,
    tlb: [(u32, u32); 64],
    lx: [u32; 32],
    // Devices
    uart: Uart,
    rx: VecDeque<(u64, u8)>,
    gpio: [[u32; 9]; 4],
    wdt: Wdt,
    io: HashMap<u32, u32>,
    pub io_writes: Vec<(u64, u32, u32)>,
    pub forbidden: Vec<(u32, u32, u32)>,
    pub cctl_writes: Vec<u32>,
    pub hist: BTreeMap<(Class, &'static str), u64>,
    pub exceptions: Vec<(u32, u32)>,
    prev_branch: bool,
    stop: Option<Stop>,
    redirect: Option<u32>,
    mapped_reads: u64,
    mapped_writes: Vec<(u32, u32)>,
    mapped_cached: u64,
    dram_stores: Vec<(u32, u32)>,
}

/// A finished run.
pub struct Run {
    pub stop: Stop,
    pub uart: Vec<u8>,
    pub uart_log: Vec<(u64, u8, u32)>,
    pub insns: u64,
    pub regs_ok: bool,
    pub status_after: u32,
    pub vectors_restored: bool,
    pub io_writes: Vec<(u64, u32, u32)>,
    pub forbidden: Vec<(u32, u32, u32)>,
    pub cctl_writes: Vec<u32>,
    pub hist: BTreeMap<(Class, &'static str), u64>,
    /// (ExcCode, EPC) of every exception taken.
    pub exceptions: Vec<(u32, u32)>,
    pub wdt_edges: u64,
    pub tlb: Vec<(u32, u32)>,
    pub entryhi: u32,
    pub entrylo: u32,
    pub index: u32,
    pub context: u32,
    pub epc: u32,
    /// Loads through the TLB.
    pub mapped_reads: u64,
    /// Stores through the TLB: (physical address, value).
    pub mapped_writes: Vec<(u32, u32)>,
    /// Accesses through a TLB entry without N (cacheable).
    pub mapped_cached: u64,
    /// Stores to the DRAM (physical address, size), with
    /// [`Config::log_dram_stores`].
    pub dram_stores: Vec<(u32, u32)>,
    /// Values of [`Config::read_back`].
    pub read_back: Vec<u32>,
}

impl Run {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.uart).into_owned()
    }

    pub fn histogram(&self) -> String {
        let mut s = format!("executed instructions: {}\n", self.insns);
        for ((c, m), n) in &self.hist {
            s += &format!("  {:<10} {:<14} {n}\n", c.name(), m);
        }
        s
    }
}

fn reg(n: u32) -> i32 {
    2 + n as i32
}
const PC: i32 = 1;

pub fn vector_pattern(i: u32) -> u32 {
    0x5eed_0000 ^ i.wrapping_mul(0x9e37_79b9)
}

pub fn otp_byte(n: u32) -> u8 {
    (n.wrapping_mul(29) ^ 0xa5) as u8
}

pub fn rom_byte(n: u32) -> u8 {
    (n.wrapping_mul(131) >> 3 ^ n >> 9) as u8
}

pub fn sram_byte(n: u32) -> u8 {
    (n.wrapping_mul(7) ^ 0x3c) as u8
}

fn phys(va: u32) -> u32 {
    va & 0x1fff_ffff
}

/// Physical ranges backed by memory or by a modelled device.
fn mapped(p: u32) -> bool {
    p < DRAM_SIZE as u32
        || (SRAM_PHYS..SRAM_PHYS + SRAM_SIZE).contains(&p)
        || (ROM_PHYS..ROM_PHYS + ROM_SIZE).contains(&p)
        || (OTP_PHYS..OTP_PHYS + 0x1000).contains(&p)
        || (PER_PHYS..PER_PHYS + 0x1_0000).contains(&p)
        || (GLOBAL_PHYS..GLOBAL_PHYS + 0x1000).contains(&p)
        || (0x1c10_9000..0x1c10_a000).contains(&p)
        || (0x1e00_0000..0x1e00_1000).contains(&p)
}

type Uc<'a> = Unicorn<'a, Rc<RefCell<Model>>>;

fn now(uc: &Uc<'_>) -> u64 {
    uc.get_data().borrow().insns
}

/// Loads `image` at `addr` (KSEG1 or KSEG0) and runs it as U-Boot `go` would:
/// `entry(argc, argv)` with `argv[0]` the address string.
pub fn run(image: &[u8], addr: u32, args: &[&str], cfg: Config) -> Run {
    let model = Rc::new(RefCell::new(Model {
        status: cfg.status,
        cause: 0,
        epc: 0,
        badvaddr: 0,
        entryhi: 0,
        entrylo: 0,
        index: 0,
        context: 0,
        compare: 0,
        cctl: 0,
        tlb: core::array::from_fn(|i| cfg.tlb.get(i).copied().unwrap_or((0, 0))),
        lx: core::array::from_fn(|i| if i == 8 { 0x7f00_1000 } else { 0 }),
        insns: 0,
        uart: Uart {
            cfg: ((125_000_000u32 / 115_200) << 8) | 0xe3,
            rx_sample: 125_000_000 / 115_200 / 2,
            ..Default::default()
        },
        rx: cfg.rx.iter().copied().collect(),
        gpio: {
            let mut g = [[0u32; 9]; 4];
            for b in g.iter_mut() {
                b[0] = 0xffff_ffff; // all inputs
            }
            g
        },
        wdt: Wdt::default(),
        io: HashMap::new(),
        io_writes: Vec::new(),
        forbidden: Vec::new(),
        cctl_writes: Vec::new(),
        hist: BTreeMap::new(),
        exceptions: Vec::new(),
        prev_branch: false,
        stop: None,
        redirect: None,
        mapped_reads: 0,
        mapped_writes: Vec::new(),
        mapped_cached: 0,
        dram_stores: Vec::new(),
        cfg: cfg.clone(),
    }));
    {
        let mut m = model.borrow_mut();
        // SoC registers read by the payloads.
        for (a, v) in [
            (GLOBAL_PHYS, 0x0a17_c8f3u32),
            (GLOBAL_PHYS + 0x34, 0x8888),
            (GLOBAL_PHYS + 0x58, 0x0000_0008),
            (0x1c10_9008, 0x0000_1027),
            (0x1c10_9028, 0x0000_0000),
            (0x1222_401c, 0),
            (0x1222_4030, 0x1234),
        ] {
            m.io.insert(a, v);
        }
    }

    let mut uc: Uc<'static> = Unicorn::new_with_data(Arch::MIPS, Mode::MIPS32 | Mode::LITTLE_ENDIAN, model.clone())
        .expect("unicorn");
    let cpu = match cfg.isa {
        IsaModel::Taroko => Mips32CpuModel::Model_4KC,
        IsaModel::Mips32r2 => Mips32CpuModel::Model_24KC,
    };
    uc.ctl_set_cpu_model(cpu as i32).expect("cpu model");

    uc.mem_map(0, DRAM_SIZE, Prot::ALL).unwrap();
    uc.mem_map(SRAM_PHYS as u64, SRAM_SIZE as u64, Prot::READ | Prot::EXEC).unwrap();
    uc.mem_map(ROM_PHYS as u64, ROM_SIZE as u64, Prot::READ | Prot::EXEC).unwrap();
    let sram: Vec<u8> = (0..SRAM_SIZE).map(sram_byte).collect();
    let rom: Vec<u8> = (0..ROM_SIZE).map(rom_byte).collect();
    uc.mem_write(SRAM_PHYS as u64, &sram).unwrap();
    uc.mem_write(ROM_PHYS as u64, &rom).unwrap();

    // I/O pages: OTP, PER, GLOBAL, CLOCK, and a bus-error test page.
    for base in [OTP_PHYS, PER_PHYS, GLOBAL_PHYS, 0x1c10_9000, 0x1e00_0000] {
        let size: u64 = if base == PER_PHYS { 0x10000 } else { 0x1000 };
        uc.mmio_map(
            base as u64,
            size,
            Some(move |uc: &mut Uc<'_>, off: u64, _size: usize| -> u64 {
                let a = base + off as u32;
                let t = now(uc);
                uc.get_data().borrow_mut().io_read(a, t) as u64
            }),
            Some(move |uc: &mut Uc<'_>, off: u64, _size: usize, v: u64| {
                let a = base + off as u32;
                let t = now(uc);
                uc.get_data().borrow_mut().io_write(a, v as u32, t);
            }),
        )
        .unwrap();
    }

    // DRAM contents, image, vectors pattern, argv.
    for (a, data) in &cfg.dram_init {
        uc.mem_write(*a as u64, data).unwrap();
    }
    uc.mem_write(phys(addr) as u64, image).unwrap();
    let vec: Vec<u8> = (0..128).flat_map(|i| vector_pattern(i).to_le_bytes()).collect();
    uc.mem_write(0, &vec).unwrap();
    let mut strings = Vec::new();
    let mut ptrs = Vec::new();
    let all: Vec<String> = std::iter::once(format!("{addr:08x}")).chain(args.iter().map(|s| s.to_string())).collect();
    let str_base = ARGV_AREA + 0x100;
    for s in &all {
        ptrs.push(str_base + strings.len() as u32);
        strings.extend_from_slice(s.as_bytes());
        strings.push(0);
    }
    uc.mem_write(phys(str_base) as u64, &strings).unwrap();
    let pv: Vec<u8> = ptrs.iter().flat_map(|p| p.to_le_bytes()).collect();
    uc.mem_write(phys(ARGV_AREA) as u64, &pv).unwrap();

    uc.reg_write(reg(4), all.len() as u64).unwrap();
    uc.reg_write(reg(5), ARGV_AREA as u64).unwrap();
    uc.reg_write(reg(29), UBOOT_SP as u64).unwrap();
    uc.reg_write(reg(31), RET_MAGIC as u64).unwrap();
    uc.reg_write(reg(26), UBOOT_GD as u64).unwrap();
    uc.reg_write(reg(28), UBOOT_GP as u64).unwrap();
    for (k, r) in (16..=23).chain([30]).enumerate() {
        uc.reg_write(reg(r), 0x5a5a_0000 + k as u64).unwrap();
    }

    uc.add_code_hook(0, u64::MAX, |uc: &mut Uc<'_>, a: u64, sz: u32| code_hook(uc, a, sz)).unwrap();

    uc.add_intr_hook(|uc: &mut Uc<'_>, intno: u32| {
        // Unicorn raised an exception the decoder did not anticipate.
        let pc = uc.reg_read(PC).unwrap() as u32;
        let code = match intno {
            12 => 4,  // AdEL
            13 => 5,  // AdES
            15 => 6,  // IBE
            17 => 8,  // Sys
            18 => 9,  // Bp
            19 => 11, // CpU
            20 => 10, // RI
            21 => 12, // Ov
            22 => 13, // Tr
            28 => 7,  // DBE
            _ => 10,
        };
        let m = uc.get_data().clone();
        let mut m = m.borrow_mut();
        let bad = if code == 4 { pc } else { 0 };
        if let Some(v) = m.take_exception(code, pc, bad) {
            m.redirect = Some(v);
        }
        drop(m);
        uc.emu_stop().ok();
    })
    .unwrap();

    let mut pc = addr;
    let stop = loop {
        let budget = cfg.max_insns.saturating_sub(now(&uc));
        let r = uc.emu_start(pc as u64, 0, 0, budget as usize);
        let m = uc.get_data().clone();
        let mut mm = m.borrow_mut();
        if let Some(s) = mm.stop.take() {
            break s;
        }
        if let Some(v) = mm.redirect.take() {
            pc = v;
            continue;
        }
        if let Err(e) = r {
            break Stop::Error(format!("{e:?} at pc {:#x}", uc.reg_read(PC).unwrap()));
        }
        if mm.insns >= cfg.max_insns {
            break Stop::Timeout;
        }
        // emu_stop from a hook with a PC change already written.
        pc = uc.reg_read(PC).unwrap() as u32;
    };

    let m = model.borrow();
    let regs_ok = matches!(stop, Stop::Returned(_))
        && uc.reg_read(reg(29)).unwrap() as u32 == UBOOT_SP
        && uc.reg_read(reg(26)).unwrap() as u32 == UBOOT_GD
        && uc.reg_read(reg(28)).unwrap() as u32 == UBOOT_GP
        && (16..=23).chain([30]).enumerate().all(|(k, r)| uc.reg_read(reg(r)).unwrap() == 0x5a5a_0000 + k as u64);
    let mut vbuf = vec![0u8; 512];
    uc.mem_read(0, &mut vbuf).unwrap();
    let vectors_restored = vbuf == vec;
    let read_back = cfg
        .read_back
        .iter()
        .map(|&a| {
            let mut b = [0u8; 4];
            uc.mem_read(a as u64, &mut b).unwrap();
            u32::from_le_bytes(b)
        })
        .collect();
    Run {
        stop,
        uart: {
            let mut u = m.uart.out.clone();
            if let Some((c, _)) = m.uart.holding {
                u.push(c);
            }
            u
        },
        uart_log: m.uart.log.clone(),
        insns: m.insns,
        regs_ok,
        status_after: m.status,
        vectors_restored,
        io_writes: m.io_writes.clone(),
        forbidden: m.forbidden.clone(),
        cctl_writes: m.cctl_writes.clone(),
        hist: m.hist.clone(),
        exceptions: m.exceptions.clone(),
        wdt_edges: m.wdt.edges,
        tlb: m.tlb.to_vec(),
        entryhi: m.entryhi,
        entrylo: m.entrylo,
        index: m.index,
        context: m.context,
        epc: m.epc,
        mapped_reads: m.mapped_reads,
        mapped_writes: m.mapped_writes.clone(),
        mapped_cached: m.mapped_cached,
        dram_stores: m.dram_stores.clone(),
        read_back,
    }
}

impl Model {
    fn tpc(&self) -> u64 {
        self.cfg.ticks_per_char
    }

    fn io_read(&mut self, a: u32, t: u64) -> u32 {
        let tpc = self.tpc();
        match a {
            0x1222_4148 => self.uart.cfg,
            0x1222_4150 => self.uart.rx_sample,
            0x1222_415c => {
                // RX_DATA
                match self.rx.front() {
                    Some(&(at, c)) if at <= t => {
                        self.rx.pop_front();
                        c as u32
                    }
                    _ => 0,
                }
            }
            0x1222_4160 => {
                // INFO
                self.uart.advance(t, tpc);
                let mut v = 0;
                let rx_empty = !matches!(self.rx.front(), Some(&(at, _)) if at <= t);
                if rx_empty {
                    v |= 1 << 1;
                }
                if self.uart.holding.is_none() {
                    v |= 1 << 3;
                }
                v
            }
            0x1222_4280..=0x1222_430f => {
                let off = a - 0x1222_4280;
                let (bank, r) = ((off / 36) as usize, ((off % 36) / 4) as usize);
                if r == 2 {
                    // IN: inputs from the configuration, outputs read back.
                    let cfgr = self.gpio[bank][0];
                    let ins = if bank == 0 { self.cfg.gpio0_in } else { 0 };
                    (ins & cfgr) | (self.gpio[bank][1] & !cfgr)
                } else {
                    self.gpio[bank][r]
                }
            }
            a if (OTP_PHYS..OTP_PHYS + 0x800).contains(&a) => {
                // Addressed by byte: the addressed byte comes back on every
                // byte lane, whatever the width of the read.
                u32::from_ne_bytes([otp_byte(a - OTP_PHYS); 4])
            }
            _ => *self.io.get(&a).unwrap_or(&0),
        }
    }

    fn io_write(&mut self, a: u32, v: u32, t: u64) {
        self.io_writes.push((t, a, v));
        let tpc = self.tpc();
        match a {
            0x1222_4158 => {
                self.uart.advance(t, tpc);
                if self.uart.holding.is_some() {
                    self.uart.overruns += 1;
                } else {
                    self.uart.holding = Some((v as u8, t));
                }
                self.uart.advance(t, tpc);
            }
            0x1222_4148 => self.uart.cfg = v,
            0x1222_4150 => self.uart.rx_sample = v,
            0x1222_4280 | 0x1222_4284 => {
                let r = ((a - 0x1222_4280) / 4) as usize;
                self.gpio[0][r] = v;
                self.wdt_update(t);
            }
            _ => self.forbidden.push((t as u32, a, v)),
        }
    }

    fn wdt_update(&mut self, t: u64) {
        let driven = self.gpio[0][0] & 8 == 0;
        let level = self.gpio[0][1] & 8 != 0;
        if driven && (!self.wdt.driven || level != self.wdt.level) {
            self.wdt.last_edge = t;
            if self.wdt.driven {
                self.wdt.edges += 1;
            }
        }
        self.wdt.driven = driven;
        self.wdt.level = level;
    }

    fn wdt_check(&mut self, t: u64) -> bool {
        match self.cfg.wdt_timeout {
            Some(to) => self.wdt.driven && t > self.wdt.last_edge + to,
            None => false,
        }
    }

    /// Exception entry. Returns the vector, or `None` when Status.BEV is set
    /// (the run stops: the boot ROM would take the exception).
    fn take_exception(&mut self, code: u32, pc: u32, badvaddr: u32) -> Option<u32> {
        self.take_exception_at(code, pc, badvaddr, matches!(code, 2 | 3))
    }

    /// Exception entry; `refill` selects the TLB miss vector.
    fn take_exception_at(&mut self, code: u32, pc: u32, badvaddr: u32, refill: bool) -> Option<u32> {
        let (epc, bd) = if self.prev_branch { (pc.wrapping_sub(4), 1u32 << 31) } else { (pc, 0) };
        self.exceptions.push((code, epc));
        self.epc = epc;
        self.cause = (self.cause & !(0x7c | (1 << 31))) | (code << 2) | bd;
        if matches!(code, 2 | 3 | 4 | 5) {
            self.badvaddr = badvaddr;
        }
        self.prev_branch = false;
        let tlb_miss = refill;
        match self.cfg.isa {
            IsaModel::Taroko => {
                self.status = (self.status & !0x3f) | ((self.status << 2) & 0x3c);
            }
            IsaModel::Mips32r2 => {
                self.status |= 2;
            }
        }
        if self.status & (1 << 22) != 0 {
            self.stop = Some(Stop::RomHandler { code, epc });
            return None;
        }
        Some(match (self.cfg.isa, tlb_miss) {
            (_, true) => 0x8000_0000,
            (IsaModel::Taroko, false) => 0x8000_0080,
            (IsaModel::Mips32r2, false) => 0x8000_0180,
        })
    }

    /// R3000 TLB lookup of a user-segment address. Returns the physical
    /// address and whether the entry is cacheable, or the exception: (code,
    /// refill vector). Two matching entries stop the run.
    fn translate(&mut self, va: u32, store: bool) -> Result<(u32, bool), (u32, bool)> {
        let asid = self.entryhi & 0xfc0;
        let mut hit = None;
        let mut hits = 0;
        for (i, &(h, l)) in self.tlb.iter().enumerate() {
            if h & 0xffff_f000 == va & 0xffff_f000 && (l & 0x100 != 0 || h & 0xfc0 == asid) {
                hits += 1;
                hit = Some(i);
            }
        }
        let code = if store { 3 } else { 2 };
        let fail = |m: &mut Self, code: u32, refill: bool| {
            m.entryhi = (va & 0xffff_f000) | asid;
            m.context = (m.context & 0xffe0_0000) | ((va >> 10) & 0x001f_fffc);
            Err((code, refill))
        };
        match (hits, hit) {
            (1, Some(i)) => {
                let l = self.tlb[i].1;
                if l & 0x200 == 0 {
                    fail(self, code, false)
                } else if store && l & 0x400 == 0 {
                    fail(self, 1, false)
                } else {
                    Ok(((l & 0xffff_f000) | (va & 0xfff), l & 0x800 == 0))
                }
            }
            (0, _) => fail(self, code, true),
            _ => {
                self.status |= 1 << 21;
                self.stop = Some(Stop::Error(format!("TLB shutdown: {hits} entries match {va:#x}")));
                Err((code, false))
            }
        }
    }

    /// DRAM offset behind a physical address reached through the TLB, or
    /// `None` for a bus error.
    fn resolve(&self, p: u32) -> Option<u32> {
        if (p as u64) < DRAM_SIZE {
            return Some(p);
        }
        for &(s, e, w) in &self.cfg.windows {
            if (s..e).contains(&p) {
                return match w {
                    Window::Dram { base, xor } => Some(((p - s).wrapping_add(base) ^ xor) & (DRAM_SIZE as u32 - 1)),
                    Window::BusError => None,
                };
            }
        }
        None
    }

    fn implemented(&self, d: &isa::Insn, _w: u32) -> bool {
        let taroko = self.cfg.isa == IsaModel::Taroko;
        match d.class {
            Class::Mips1 => true,
            Class::Mips2 => {
                if taroko {
                    matches!(d.mnemonic, "ll" | "sc" | "sync")
                } else {
                    true
                }
            }
            Class::Mips4 => {
                if taroko {
                    matches!(d.mnemonic, "movn" | "movz")
                } else {
                    true
                }
            }
            Class::Mips32 => {
                if taroko {
                    matches!(d.mnemonic, "cache" | "wait")
                } else {
                    d.mnemonic != "jalx"
                }
            }
            Class::Mips32r2 => !taroko,
            Class::Cop0 => {
                // The select field of mfc0/mtc0 is accepted (and ignored by
                // the register file below) on both models.
                taroko || d.mnemonic != "rfe"
            }
            Class::Lexra => taroko && matches!(d.mnemonic, "mflxc0" | "mtlxc0"),
            Class::Fpu | Class::Unknown => false,
        }
    }
}

fn gpr(uc: &Uc<'_>, r: u32) -> u32 {
    if r == 0 { 0 } else { uc.reg_read(reg(r)).unwrap() as u32 }
}

fn set_gpr(uc: &mut Uc<'_>, r: u32, v: u32) {
    if r != 0 {
        uc.reg_write(reg(r), v as u64).unwrap();
    }
}

fn redirect(uc: &mut Uc<'_>, to: u32) {
    uc.get_data().borrow_mut().redirect = Some(to);
    uc.emu_stop().ok();
    // Prevent the current instruction from executing: Unicorn re-reads PC
    // after the hook when it was written.
    uc.reg_write(PC, to as u64).unwrap();
}

fn raise(uc: &mut Uc<'_>, code: u32, pc: u32, bad: u32) {
    let v = uc.get_data().borrow_mut().take_exception(code, pc, bad);
    match v {
        Some(v) => redirect(uc, v),
        None => {
            uc.emu_stop().ok();
            uc.reg_write(PC, RET_MAGIC as u64 + 0x100).unwrap();
        }
    }
}

fn code_hook(uc: &mut Uc<'_>, address: u64, _size: u32) {
    let pc = address as u32;
    let m = uc.get_data().clone();
    if m.borrow().stop.is_some() {
        uc.emu_stop().ok();
        return;
    }
    if pc == RET_MAGIC {
        let v0 = gpr(uc, 2);
        let mut mm = m.borrow_mut();
        mm.stop = Some(Stop::Returned(v0));
        drop(mm);
        uc.emu_stop().ok();
        return;
    }
    let mut word = [0u8; 4];
    if uc.mem_read(phys(pc) as u64, &mut word).is_err() {
        m.borrow_mut().stop = Some(Stop::Error(format!("fetch from unmapped {pc:#x}")));
        uc.emu_stop().ok();
        return;
    }
    let w = u32::from_le_bytes(word);
    let d = isa::decode(w);
    if std::env::var_os("TAROKO_SIM_TRACE").is_some() {
        eprintln!("{pc:08x} {w:08x} {}", d.mnemonic);
    }
    let (t, in_slot) = {
        let mut mm = m.borrow_mut();
        mm.insns += 1;
        *mm.hist.entry((d.class, d.mnemonic)).or_default() += 1;
        let t = mm.insns;
        if mm.wdt_check(t) {
            mm.stop = Some(Stop::Reset(t));
            drop(mm);
            uc.emu_stop().ok();
            return;
        }
        if t >= mm.cfg.max_insns {
            mm.stop = Some(Stop::Timeout);
            drop(mm);
            uc.emu_stop().ok();
            return;
        }
        (t, mm.prev_branch)
    };
    let _ = t;
    let rs = (w >> 21) & 31;
    let rt = (w >> 16) & 31;
    let rd = (w >> 11) & 31;

    let implemented = m.borrow().implemented(&d, w);
    let raise_code = if d.class == Class::Fpu {
        Some(11)
    } else if !implemented {
        Some(10)
    } else {
        match d.mnemonic {
            "break" => Some(9),
            "syscall" => Some(8),
            "teq" if gpr(uc, rs) == gpr(uc, rt) => Some(13),
            "tne" if gpr(uc, rs) != gpr(uc, rt) => Some(13),
            "teqi" if gpr(uc, rs) == (w & 0xffff) as i16 as i32 as u32 => Some(13),
            _ => None,
        }
    };
    if let Some(code) = raise_code {
        if in_slot {
            // Exceptions in delay slots are not modelled precisely enough.
            m.borrow_mut().stop = Some(Stop::Error(format!("exception {code} in a delay slot at {pc:#x}")));
            uc.emu_stop().ok();
            return;
        }
        raise(uc, code, pc, 0);
        return;
    }

    // A jump to a misaligned address: without MIPS16 the fetch at the
    // target raises AdEL. Unicorn does not survive this case, so the bench
    // performs the jump itself (link register, a `nop` delay slot) and takes
    // the exception at the target.
    if matches!(d.mnemonic, "jr" | "jalr") && m.borrow().cfg.isa == IsaModel::Taroko {
        let target = gpr(uc, rs);
        if target & 3 != 0 {
            let mut slot = [0u8; 4];
            uc.mem_read(phys(pc + 4) as u64, &mut slot).unwrap();
            if u32::from_le_bytes(slot) != 0 {
                m.borrow_mut().stop = Some(Stop::Error(format!("jump to {target:#x} with a delay slot at {pc:#x}")));
                uc.emu_stop().ok();
                return;
            }
            if d.mnemonic == "jalr" {
                set_gpr(uc, rd, pc + 8);
            }
            m.borrow_mut().prev_branch = false;
            raise(uc, 4, target, target);
            return;
        }
    }

    // Memory access checks.
    if let Mem::Load(size) | Mem::Store(size) = d.mem {
        let ea = gpr(uc, rs).wrapping_add((w & 0xffff) as i16 as i32 as u32);
        let store = matches!(d.mem, Mem::Store(_));
        let aligned = matches!(d.mnemonic, "lwl" | "lwr" | "swl" | "swr") || ea % size as u32 == 0;
        if aligned && ea < 0x8000_0000 {
            mapped_access(uc, &d, w, pc, ea, store, size as u32, in_slot);
            return;
        }
        if store && aligned && (phys(ea) as u64) < DRAM_SIZE && m.borrow().cfg.log_dram_stores {
            m.borrow_mut().dram_stores.push((phys(ea), size as u32));
        }
        let code = if !aligned {
            Some(if store { 5 } else { 4 })
        } else if !store && {
            let p = phys(ea);
            m.borrow().cfg.bus_error.iter().any(|&(a, b)| (a..b).contains(&p)) || !mapped(p)
        } {
            // A configured bus error, or a read of an address the bench
            // does not model: reported as a bus error (DBE).
            Some(7)
        } else if store && phys(ea) >= 0x1000_0000 {
            // I/O stores are logged by the I/O pages; stores to ROM, SRAM or
            // unmapped space are forbidden.
            let p = phys(ea);
            let io_page = [OTP_PHYS, PER_PHYS, GLOBAL_PHYS, 0x1c10_9000, 0x1e00_0000]
                .iter()
                .any(|&b| (b..b + if b == PER_PHYS { 0x10000 } else { 0x1000 }).contains(&p));
            if !io_page || p >> 12 == OTP_PHYS >> 12 {
                m.borrow_mut().forbidden.push((pc, ea, gpr(uc, rt)));
            }
            None
        } else {
            None
        };
        if let Some(code) = code {
            raise(uc, code, pc, ea);
            return;
        }
    }

    // Coprocessor 0 and Lexra emulation.
    let emulated: Option<()> = match d.mnemonic {
        "mfc0" | "mfc0.sel" => {
            let sel = w & 7;
            let mm = m.borrow();
            let v = match (rd, sel) {
                (0, _) => mm.index,
                (1, _) => 8 + (mm.insns as u32 % 56) << 8,
                (2, _) => mm.entrylo,
                (4, _) => mm.context,
                (8, _) => mm.badvaddr,
                (9, _) => mm.insns as u32,
                (10, _) => mm.entryhi,
                (11, _) => mm.compare,
                (12, _) => mm.status,
                (13, _) => mm.cause,
                (14, _) => mm.epc,
                (15, _) => 0x0000_dc02,
                (20, _) => mm.cctl,
                _ => 0,
            };
            drop(mm);
            set_gpr(uc, rt, v);
            Some(())
        }
        "mtc0" | "mtc0.sel" => {
            let v = gpr(uc, rt);
            let mut mm = m.borrow_mut();
            match rd {
                0 => mm.index = v & 0x3f00,
                2 => mm.entrylo = v,
                4 => mm.context = v,
                9 => {}
                10 => mm.entryhi = v,
                11 => mm.compare = v,
                12 => mm.status = v,
                13 => mm.cause = (mm.cause & !0x300) | (v & 0x300),
                14 => mm.epc = v,
                20 => {
                    mm.cctl = v;
                    mm.cctl_writes.push(v);
                }
                _ => {}
            }
            Some(())
        }
        "mflxc0" => {
            let v = m.borrow().lx[rd as usize];
            set_gpr(uc, rt, v);
            Some(())
        }
        "mtlxc0" => {
            let v = gpr(uc, rt);
            m.borrow_mut().lx[rd as usize] = v;
            Some(())
        }
        "rfe" => {
            let mut mm = m.borrow_mut();
            mm.status = (mm.status & !0xf) | ((mm.status >> 2) & 0xf);
            Some(())
        }
        "tlbwi" => {
            let mut mm = m.borrow_mut();
            let i = ((mm.index >> 8) & 63) as usize;
            mm.tlb[i] = (mm.entryhi, mm.entrylo);
            Some(())
        }
        "tlbr" => {
            let mut mm = m.borrow_mut();
            let i = ((mm.index >> 8) & 63) as usize;
            let (h, l) = mm.tlb[i];
            mm.entryhi = h;
            mm.entrylo = l;
            Some(())
        }
        "tlbp" => {
            let mut mm = m.borrow_mut();
            let hi = mm.entryhi & 0xffff_ffc0;
            mm.index = match mm.tlb.iter().position(|e| e.0 & 0xffff_ffc0 == hi) {
                Some(i) => (i as u32) << 8,
                None => 0x8000_0000,
            };
            Some(())
        }
        "tlbwr" => Some(()),
        _ => None,
    };
    if emulated.is_some() {
        if in_slot {
            m.borrow_mut().stop = Some(Stop::Error(format!("coprocessor 0 instruction in a delay slot at {pc:#x}")));
            uc.emu_stop().ok();
            return;
        }
        {
            let mut mm = m.borrow_mut();
            mm.prev_branch = false;
            mm.redirect = Some(pc + 4);
        }
        uc.emu_stop().ok();
        uc.reg_write(PC, (pc + 4) as u64).unwrap();
        return;
    }
    m.borrow_mut().prev_branch = d.branch;
}

/// A load or store at a user-segment address: translated through the TLB,
/// then performed by the bench on the DRAM or a window.
#[allow(clippy::too_many_arguments)]
fn mapped_access(uc: &mut Uc<'_>, d: &isa::Insn, w: u32, pc: u32, ea: u32, store: bool, size: u32, in_slot: bool) {
    let m = uc.get_data().clone();
    if in_slot || matches!(d.mnemonic, "lwl" | "lwr" | "swl" | "swr" | "ll" | "sc") {
        m.borrow_mut().stop = Some(Stop::Error(format!("{} through the TLB at {pc:#x} not modelled", d.mnemonic)));
        uc.emu_stop().ok();
        return;
    }
    let tr = m.borrow_mut().translate(ea, store);
    let (p, cached) = match tr {
        Ok(v) => v,
        Err((code, refill)) => {
            if m.borrow().stop.is_some() {
                uc.emu_stop().ok();
                return;
            }
            let v = m.borrow_mut().take_exception_at(code, pc, ea, refill);
            match v {
                Some(v) => redirect(uc, v),
                None => {
                    uc.emu_stop().ok();
                    uc.reg_write(PC, RET_MAGIC as u64 + 0x100).unwrap();
                }
            }
            return;
        }
    };
    let target = m.borrow().resolve(p);
    let Some(off) = target else {
        if store {
            m.borrow_mut().forbidden.push((pc, p, gpr(uc, (w >> 16) & 31)));
        } else {
            let v = m.borrow_mut().take_exception_at(7, pc, 0, false);
            match v {
                Some(v) => redirect(uc, v),
                None => {
                    uc.emu_stop().ok();
                    uc.reg_write(PC, RET_MAGIC as u64 + 0x100).unwrap();
                }
            }
            return;
        }
        let mut mm = m.borrow_mut();
        mm.prev_branch = false;
        mm.redirect = Some(pc + 4);
        drop(mm);
        uc.emu_stop().ok();
        uc.reg_write(PC, (pc + 4) as u64).unwrap();
        return;
    };
    let rt = (w >> 16) & 31;
    {
        let mut mm = m.borrow_mut();
        if cached {
            mm.mapped_cached += 1;
        }
        if store {
            mm.mapped_writes.push((p, gpr(uc, rt)));
        } else {
            mm.mapped_reads += 1;
        }
    }
    if store {
        let v = gpr(uc, rt).to_le_bytes();
        uc.mem_write(off as u64, &v[..size as usize]).unwrap();
    } else {
        let mut b = [0u8; 4];
        uc.mem_read(off as u64, &mut b[..size as usize]).unwrap();
        let v = match d.mnemonic {
            "lb" => b[0] as i8 as i32 as u32,
            "lbu" => b[0] as u32,
            "lh" => u16::from_le_bytes([b[0], b[1]]) as i16 as i32 as u32,
            "lhu" => u16::from_le_bytes([b[0], b[1]]) as u32,
            _ => u32::from_le_bytes(b),
        };
        set_gpr(uc, rt, v);
    }
    let mut mm = m.borrow_mut();
    mm.prev_branch = false;
    mm.redirect = Some(pc + 4);
    drop(mm);
    uc.emu_stop().ok();
    uc.reg_write(PC, (pc + 4) as u64).unwrap();
}

/// Flattens the loadable segments of an ELF file into an image starting at
/// the lowest address: what `objcopy -O binary` produces.
pub fn load_elf(elf: &[u8]) -> (u32, Vec<u8>) {
    let u16_at = |o: usize| u16::from_le_bytes([elf[o], elf[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([elf[o], elf[o + 1], elf[o + 2], elf[o + 3]]);
    let phoff = u32_at(28) as usize;
    let phentsize = u16_at(42) as usize;
    let phnum = u16_at(44) as usize;
    let mut segs = Vec::new();
    for k in 0..phnum {
        let o = phoff + k * phentsize;
        if u32_at(o) == 1 && u32_at(o + 16) > 0 {
            segs.push((u32_at(o + 8), u32_at(o + 4) as usize, u32_at(o + 16) as usize));
        }
    }
    let lo = segs.iter().map(|s| s.0).min().unwrap();
    let hi = segs.iter().map(|s| s.0 + s.2 as u32).max().unwrap();
    let mut img = vec![0u8; (hi - lo) as usize];
    for (va, off, size) in segs {
        let d = (va - lo) as usize;
        img[d..d + size].copy_from_slice(&elf[off..off + size]);
    }
    (lo, img)
}
