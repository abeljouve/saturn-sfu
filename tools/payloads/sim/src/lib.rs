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
/// Hardware semaphores and the mailbox of the inter-processor channel.
pub const SEM_PHYS: u32 = 0x1c11_0000;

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
    /// Models the second core and what lies between the two cores.
    pub smp: Option<Smp>,
}

/// The second core of the SoC and the parts between the cores, as this bench
/// assumes them. Each item marked "assumed" is a hypothesis for the payloads
/// to be tested against, not a description of the silicon.
///
/// - Reset: GLOBAL+0x28 bits 19 and 21 hold the second core; when both go to
///   0 it starts at 0xbfc00000, which entry 7 of its address translation unit
///   (GLOBAL+0x1200, eight entries, read and write pulses as measured) must
///   send to the on-chip SRAM or to one MiB of DRAM; anything else stops the
///   run, since the second core would execute the boot ROM. Its other entries
///   are not applied: the bench gives both cores the same physical map.
/// - Each core has its own coprocessor 0 and TLB, PRId 0xdc02 and 0x1dc02,
///   Count advancing [`Smp::count_step`] per instruction of that core, the
///   Compare interrupt on IP7 (with Cause bit 30), and the R3000 exception
///   entry; with Status.BEV set, the second core takes its exceptions at
///   0xbfc00100 and 0xbfc00180. Interrupts are taken when Status.IEc is set
///   and a pending line is enabled in Status.IM or ESTATUS; a vectored line n
///   enters at INTVEC + 8n.
/// - The cores alternate every [`Smp::slice`] instructions (never inside a
///   delay slot). Memory is coherent and there are no caches: a cache
///   operation only discards the translated code of its core.
/// - Semaphores (assumed): a read returns 1 and takes a free semaphore, 0
///   otherwise; writing 0xffffffff frees it.
/// - Mailbox (assumed): a doorbell write sets, in the status word of each
///   destination (bit 0x01, 0x10, 0x20 for CPUs 0, 1, 2), the bit of the
///   sender; status words are write-one-to-clear. CPU 1 is the first core,
///   CPU 2 the second.
/// - Soft interrupts (assumed): CPU_IPC_SOFT_INTERRUPT_0 bit 2 follows the
///   enabled status of CPU 1, CPU_IPC_SOFT_INTERRUPT_1 bit 3 that of CPU 2,
///   bit 0 of each follows SW_INTERRUPT_0 and _1; SW_INTERRUPT_EXT_0 and _1
///   only show in TAROKO_INT bits 14 and 30. Each soft aggregator, through its
///   enable, raises the vectored line of [`Smp::ipc_line`].
/// - PER (assumed): bit 0 of the software interrupt register shows in both
///   PER aggregator pairs (status +0x04 and +0x0c), each raising the line of
///   [`Smp::per_line`] through its mask (+0x08, +0x10).
/// - TAROKO_INT mirrors the pending lines of both cores (IP2..IP7 at bits
///   0..5, the vectored lines at 6..13, 16 higher for the second core).
#[derive(Clone)]
pub struct Smp {
    pub slice: u64,
    pub count_step: u32,
    /// Line raised by the soft aggregator of each core: 2 to 6 for
    /// Cause.IP2..IP6, [`VECTORED`] + n for the vectored line n.
    pub ipc_line: [Option<u32>; 2],
    /// Line raised by the PER aggregator pair of each core, same encoding.
    pub per_line: [Option<u32>; 2],
    /// The second core never runs once released (a core that does not start).
    pub stalled: bool,
}

/// Added to a line number for a vectored line of the Lexra interrupt unit.
pub const VECTORED: u32 = 16;

impl Default for Smp {
    fn default() -> Self {
        Smp { slice: 23, count_step: 64, ipc_line: [Some(VECTORED + 6); 2], per_line: [Some(3); 2], stalled: false }
    }
}

/// Coprocessor 0 state of one core.
#[derive(Clone)]
struct Cpu {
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
    prev_branch: bool,
    prid: u32,
    count: u32,
    /// Instructions left in the slice of this core.
    slice_left: u64,
    timer: bool,
    flush_tb: bool,
}

impl Cpu {
    fn first(cfg: &Config) -> Cpu {
        Cpu {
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
            prev_branch: false,
            prid: 0x0000_dc02,
            count: 0,
            slice_left: 0,
            timer: false,
            flush_tb: false,
        }
    }

    /// The second core as it leaves reset; its TLB holds leftovers.
    fn second() -> Cpu {
        Cpu {
            status: 0x0040_0000,
            cause: 0x0800_0000,
            epc: 0,
            badvaddr: 0,
            entryhi: 0,
            entrylo: 0,
            index: 0,
            context: 0,
            compare: 0,
            cctl: 0,
            tlb: core::array::from_fn(|i| ((i as u32) << 12 | 0x1000_0000, 0)),
            lx: [0; 32],
            prev_branch: false,
            prid: 0x0001_dc02,
            count: 0,
            slice_left: 0,
            timer: false,
            flush_tb: false,
        }
    }
}

/// Devices between the cores, see [`Smp`].
struct SmpState {
    block_reset: u32,
    atu: [[u32; 3]; 8],
    /// Bus attribute words of each entry of the second core's unit.
    atu_attr: [[u32; 3]; 8],
    atu_en: u32,
    atu_data: [u32; 6],
    atu_ctl: u32,
    /// Unit of the first core (GLOBAL+0x1100): entries, enable mask, data
    /// words, command. Its translation is not modelled.
    atu0: [[u32; 6]; 8],
    atu0_en: u32,
    atu0_data: [u32; 6],
    atu0_ctl: u32,
    sem: [Option<usize>; 48],
    ipc_stat: [u32; 3],
    ipc_en: [u32; 3],
    sw_int: [u32; 2],
    sw_ext: [u32; 2],
    ipc_soft_en: [u32; 2],
    per_mask: [u32; 2],
    per_swi: u32,
    running: bool,
    /// Output of entry 7 when the second core was released, for the scheduler.
    release: Option<u32>,
    releases: u32,
    core1_insns: u64,
}

pub const ATU_RESET: [[u32; 3]; 8] = [
    [0x1800, 0xf800, 0x4000],
    [0x1e00, 0xffe0, 0x6000],
    [0x1420, 0xff40, 0xc000],
    [0x1400, 0xffe0, 0xd000],
    [0x1000, 0xfc00, 0x5000],
    [0, 0, 0],
    [0, 0, 0],
    [0x1fc0, 0xfffe, 0x4204],
];

impl SmpState {
    fn new() -> SmpState {
        SmpState {
            block_reset: 0x4f29_002f,
            atu: ATU_RESET,
            atu_attr: [[0; 3]; 8],
            atu_en: 0x9f,
            atu_data: [0; 6],
            atu_ctl: 0x9f,
            atu0: ATU_RESET.map(|e| [e[0], e[1], e[2], 0, 0, 0]),
            atu0_en: 0x9f,
            atu0_data: [0; 6],
            atu0_ctl: 0x9f,
            sem: [None; 48],
            ipc_stat: [0; 3],
            ipc_en: [0; 3],
            sw_int: [0; 2],
            sw_ext: [0; 2],
            ipc_soft_en: [0; 2],
            per_mask: [0; 2],
            per_swi: 0,
            running: false,
            release: None,
            releases: 0,
            core1_insns: 0,
        }
    }

    fn ipc_soft(&self, core: usize) -> u32 {
        let mut v = self.sw_int[core] & 1;
        if core == 0 && self.ipc_stat[1] & self.ipc_en[1] != 0 {
            v |= 1 << 2;
        }
        if core == 1 && self.ipc_stat[2] & self.ipc_en[2] != 0 {
            v |= 1 << 3;
        }
        v
    }

    fn per_status(&self) -> u32 {
        self.per_swi & 1
    }
}

/// State of the second core and of the devices between the cores at the end
/// of a run.
#[derive(Debug, Clone)]
pub struct SmpRun {
    pub block_reset: u32,
    pub atu_entry7: [u32; 3],
    pub atu_en: u32,
    /// Entry 6 of the second core's unit and its attributes.
    pub atu_entry6: [u32; 6],
    /// Enable mask and entry 5 of the first core's unit.
    pub atu0_en: u32,
    pub atu0_entry5: [u32; 6],
    /// Times the second core was released.
    pub released: u32,
    pub core1_insns: u64,
    /// First 4 KiB of the SRAM hold their initial pattern.
    pub sram_restored: bool,
    pub sem_free: bool,
    /// Mailbox enables; soft enables and PER mask 0; PER mask 1, PER
    /// software interrupt, software interrupt registers ORed.
    pub enables: [[u32; 3]; 3],
    pub tlb1: Vec<(u32, u32)>,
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
            smp: None,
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
    /// Coprocessor 0 of the core that runs; `other` holds the other core's.
    c: Cpu,
    other: Cpu,
    /// Index of the core in `c`.
    cur: usize,
    smp: Option<SmpState>,
    /// The current core reached the end of its slice.
    yielded: bool,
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
    /// With [`Config::smp`].
    pub smp: Option<SmpRun>,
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

/// Mailbox register at `a`: (CPU 0 to 2, register: 0 doorbell, 1 status,
/// 2 enable).
fn ipc_reg(a: u32) -> (usize, u32) {
    let off = a - SEM_PHYS;
    if off < 0xd4 {
        (0, (off - 0xc8) / 4)
    } else {
        let k = (off - 0xf8) / 4;
        (1 + (k / 3) as usize, k % 3)
    }
}

fn now(uc: &Uc<'_>) -> u64 {
    uc.get_data().borrow().insns
}

/// Maps the memories and I/O pages of one core. With `shared`, the DRAM and
/// the SRAM are the host buffers given (both cores map the same ones).
fn map_core(uc: &mut Uc<'static>, cfg: &Config, shared: Option<(*mut u8, *mut u8)>, second: bool) {
    let cpu = match cfg.isa {
        IsaModel::Taroko => Mips32CpuModel::Model_4KC,
        IsaModel::Mips32r2 => Mips32CpuModel::Model_24KC,
    };
    uc.ctl_set_cpu_model(cpu as i32).expect("cpu model");
    match shared {
        Some((dram, sram)) => unsafe {
            uc.mem_map_ptr(0, DRAM_SIZE, Prot::ALL, dram as *mut _).unwrap();
            uc.mem_map_ptr(SRAM_PHYS as u64, SRAM_SIZE as u64, Prot::ALL, sram as *mut _).unwrap();
        },
        None => {
            uc.mem_map(0, DRAM_SIZE, Prot::ALL).unwrap();
            uc.mem_map(SRAM_PHYS as u64, SRAM_SIZE as u64, Prot::READ | Prot::EXEC).unwrap();
        }
    }
    if !second {
        uc.mem_map(ROM_PHYS as u64, ROM_SIZE as u64, Prot::READ | Prot::EXEC).unwrap();
    }
    // I/O pages: OTP, PER, GLOBAL, CLOCK, and a bus-error test page; with a
    // second core, also the translation unit page of GLOBAL and the semaphore
    // and mailbox page.
    let mut pages = vec![(OTP_PHYS, 0x1000u64), (PER_PHYS, 0x1_0000), (GLOBAL_PHYS, 0x1000), (0x1c10_9000, 0x1000), (0x1e00_0000, 0x1000)];
    if shared.is_some() {
        pages.push((GLOBAL_PHYS + 0x1000, 0x1000));
        pages.push((SEM_PHYS, 0x1000));
    }
    for (base, size) in pages {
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
}

/// Runs one core until it stops, yields (end of its slice), or the run ends.
/// Returns the stop, if any.
fn run_core(uc: &mut Uc<'static>, pc: &mut u32, model: &Rc<RefCell<Model>>, max: u64) -> Option<Stop> {
    loop {
        let budget = max.saturating_sub(model.borrow().insns);
        let r = uc.emu_start(*pc as u64, 0, 0, budget as usize);
        let mut mm = model.borrow_mut();
        if let Some(s) = mm.stop.take() {
            return Some(s);
        }
        if let Some(v) = mm.redirect.take() {
            *pc = v;
            if mm.yielded {
                mm.yielded = false;
                if mm.c.flush_tb {
                    mm.c.flush_tb = false;
                    drop(mm);
                    uc.ctl_flush_tb().ok();
                }
                return None;
            }
            continue;
        }
        if let Err(e) = r {
            return Some(Stop::Error(format!("{e:?} at pc {:#x} on core {}", uc.reg_read(PC).unwrap(), mm.cur)));
        }
        if mm.insns >= max {
            return Some(Stop::Timeout);
        }
        // emu_stop from a hook with a PC change already written.
        *pc = uc.reg_read(PC).unwrap() as u32;
    }
}

/// Loads `image` at `addr` (KSEG1 or KSEG0) and runs it as U-Boot `go` would:
/// `entry(argc, argv)` with `argv[0]` the address string.
pub fn run(image: &[u8], addr: u32, args: &[&str], cfg: Config) -> Run {
    let model = Rc::new(RefCell::new(Model {
        c: Cpu::first(&cfg),
        other: Cpu::second(),
        cur: 0,
        smp: cfg.smp.as_ref().map(|_| SmpState::new()),
        yielded: false,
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

    // With a second core, both cores map the same host buffers. They are
    // declared before the cores, so that they outlive them.
    let mut dram_buf: Vec<u8> = Vec::new();
    let mut sram_buf: Vec<u8> = Vec::new();
    let shared = if cfg.smp.is_some() {
        dram_buf = vec![0u8; DRAM_SIZE as usize];
        sram_buf = (0..SRAM_SIZE).map(sram_byte).collect();
        Some((dram_buf.as_mut_ptr(), sram_buf.as_mut_ptr()))
    } else {
        None
    };
    let mut uc: Uc<'static> = Unicorn::new_with_data(Arch::MIPS, Mode::MIPS32 | Mode::LITTLE_ENDIAN, model.clone())
        .expect("unicorn");
    map_core(&mut uc, &cfg, shared, false);
    let mut uc1: Option<Uc<'static>> = shared.map(|sh| {
        let mut u = Unicorn::new_with_data(Arch::MIPS, Mode::MIPS32 | Mode::LITTLE_ENDIAN, model.clone()).expect("unicorn");
        map_core(&mut u, &cfg, Some(sh), true);
        u
    });
    let rom: Vec<u8> = (0..ROM_SIZE).map(rom_byte).collect();
    uc.mem_write(ROM_PHYS as u64, &rom).unwrap();
    if shared.is_none() {
        let sram: Vec<u8> = (0..SRAM_SIZE).map(sram_byte).collect();
        uc.mem_write(SRAM_PHYS as u64, &sram).unwrap();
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

    let mut pc = addr;
    let mut pc1 = 0u32;
    let mut window: Option<u64> = None;
    let stop = loop {
        if let Some(smp) = &cfg.smp {
            model.borrow_mut().c.slice_left = smp.slice;
        }
        if let Some(s) = run_core(&mut uc, &mut pc, &model, cfg.max_insns) {
            break s;
        }
        let Some(u1) = uc1.as_mut() else { continue };
        // The first core yielded: start, stop or run the second.
        let release = model.borrow_mut().smp.as_mut().and_then(|s| s.release.take());
        if let Some(out) = release {
            let base = match out {
                0x4000 => SRAM_PHYS,
                o if o < 0x1000 && o & 0xf == 0 => o << 16,
                o => {
                    break Stop::Error(format!("second core released with its reset vector at bus {:#x}0000", o));
                }
            };
            if let Some(w) = window.take() {
                u1.mem_unmap(ROM_PHYS as u64, w).unwrap();
            }
            let (ptr, size) = if base == SRAM_PHYS {
                (sram_buf.as_mut_ptr(), SRAM_SIZE as u64)
            } else {
                (unsafe { dram_buf.as_mut_ptr().add(base as usize) }, 0x10_0000)
            };
            unsafe { u1.mem_map_ptr(ROM_PHYS as u64, size, Prot::ALL, ptr as *mut _).unwrap() };
            window = Some(size);
            u1.ctl_flush_tb().ok();
            let mut m = model.borrow_mut();
            m.other = Cpu::second();
            pc1 = 0xbfc0_0000;
        }
        if cfg.smp.as_ref().is_some_and(|s| s.stalled) || !model.borrow().smp.as_ref().is_some_and(|s| s.running) {
            continue;
        }
        model.borrow_mut().swap();
        let s1 = run_core(u1, &mut pc1, &model, cfg.max_insns);
        model.borrow_mut().swap();
        if let Some(s) = s1 {
            break match s {
                Stop::Error(e) => Stop::Error(format!("second core: {e}")),
                Stop::RomHandler { code, epc } => Stop::Error(format!("second core: exception {code} at {epc:#x} with BEV")),
                other => other,
            };
        }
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
    let mut sram_now = vec![0u8; 0x1000];
    uc.mem_read(SRAM_PHYS as u64, &mut sram_now).unwrap();
    let smp = m.smp.as_ref().map(|s| SmpRun {
        block_reset: s.block_reset,
        atu_entry7: s.atu[7],
        atu_en: s.atu_en,
        atu_entry6: [s.atu[6][0], s.atu[6][1], s.atu[6][2], s.atu_attr[6][0], s.atu_attr[6][1], s.atu_attr[6][2]],
        atu0_en: s.atu0_en,
        atu0_entry5: s.atu0[5],
        released: s.releases,
        core1_insns: s.core1_insns,
        sram_restored: sram_now.iter().enumerate().all(|(i, &b)| b == sram_byte(i as u32)),
        sem_free: s.sem.iter().all(|o| o.is_none()),
        enables: [s.ipc_en, [s.ipc_soft_en[0], s.ipc_soft_en[1], s.per_mask[0]], [s.per_mask[1], s.per_swi, s.sw_int[0] | s.sw_int[1] | s.sw_ext[0] | s.sw_ext[1]]],
        tlb1: m.other.tlb.to_vec(),
    });
    drop(uc1);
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
        status_after: m.c.status,
        vectors_restored,
        io_writes: m.io_writes.clone(),
        forbidden: m.forbidden.clone(),
        cctl_writes: m.cctl_writes.clone(),
        hist: m.hist.clone(),
        exceptions: m.exceptions.clone(),
        wdt_edges: m.wdt.edges,
        tlb: m.c.tlb.to_vec(),
        entryhi: m.c.entryhi,
        entrylo: m.c.entrylo,
        index: m.c.index,
        context: m.c.context,
        epc: m.c.epc,
        mapped_reads: m.mapped_reads,
        mapped_writes: m.mapped_writes.clone(),
        mapped_cached: m.mapped_cached,
        dram_stores: m.dram_stores.clone(),
        read_back,
        smp,
    }
}

impl Model {
    fn tpc(&self) -> u64 {
        self.cfg.ticks_per_char
    }

    /// Exchanges the coprocessor 0 state of the two cores.
    fn swap(&mut self) {
        std::mem::swap(&mut self.c, &mut self.other);
        self.cur ^= 1;
        if let Some(smp) = &self.cfg.smp {
            self.c.slice_left = smp.slice;
        }
    }

    fn cpu(&self, core: usize) -> &Cpu {
        if core == self.cur { &self.c } else { &self.other }
    }

    /// Pending lines of a core: (Cause bits 15:8, ECAUSE bits 23:16).
    fn pending(&self, core: usize) -> (u32, u32) {
        let Some(s) = &self.smp else {
            return (0, 0);
        };
        let smp = self.cfg.smp.as_ref().unwrap();
        let (mut ip, mut ev) = (0u32, 0u32);
        let mut raise = |line: Option<u32>| match line {
            Some(n) if n >= VECTORED => ev |= 1 << (16 + n - VECTORED),
            Some(n) => ip |= 1 << (8 + n),
            None => {}
        };
        if s.ipc_soft(core) & s.ipc_soft_en[core] != 0 {
            raise(smp.ipc_line[core]);
        }
        if s.per_status() & s.per_mask[core] != 0 {
            raise(smp.per_line[core]);
        }
        if self.cpu(core).timer {
            ip |= 1 << 15;
        }
        (ip, ev)
    }

    fn cause_of(&self, core: usize) -> u32 {
        let c = self.cpu(core);
        let (ip, _) = self.pending(core);
        let timer = if c.timer { 1 << 30 } else { 0 };
        (c.cause & !0x4000_fc00) | ip | timer
    }

    fn taroko_int(&self) -> u32 {
        let mut v = 0;
        for core in 0..2 {
            let (ip, ev) = self.pending(core);
            v |= (((ip >> 10) & 0x3f) | ((ev >> 16) << 6)) << (16 * core);
        }
        let s = self.smp.as_ref().unwrap();
        if s.sw_ext[0] != 0 {
            v |= 1 << 14;
        }
        if s.sw_ext[1] != 0 {
            v |= 1 << 30;
        }
        v
    }

    /// Registers between the cores; `None` when `a` is not one of them.
    fn smp_read(&mut self, a: u32) -> Option<u32> {
        let cur = self.cur;
        let ti = if self.smp.is_some() { self.taroko_int() } else { 0 };
        let s = self.smp.as_mut()?;
        Some(match a {
            0x1c10_0028 => s.block_reset,
            0x1c10_0078 => s.sw_int[0],
            0x1c10_00ac => s.sw_int[1],
            0x1c10_007c => s.ipc_soft(0),
            0x1c10_00b0 => s.ipc_soft(1),
            0x1c10_0080 => s.ipc_soft_en[0],
            0x1c10_00b4 => s.ipc_soft_en[1],
            0x1c10_00d8 => ti,
            0x1c10_01c4 => s.sw_ext[0],
            0x1c10_01c8 => s.sw_ext[1],
            0x1c10_1200 => s.atu_ctl & 0xff00_0000 | s.atu_en,
            0x1c10_1204..=0x1c10_1218 => s.atu_data[((a - 0x1c10_1204) / 4) as usize],
            0x1c10_1100 => s.atu0_ctl & 0xff00_0000 | s.atu0_en,
            0x1c10_1104..=0x1c10_1118 => s.atu0_data[((a - 0x1c10_1104) / 4) as usize],
            0x1222_4004 | 0x1222_400c => s.per_status(),
            0x1222_4008 => s.per_mask[0],
            0x1222_4010 => s.per_mask[1],
            0x1222_4018 => s.per_swi,
            a if (SEM_PHYS..SEM_PHYS + 4 * 48).contains(&a) => {
                let n = ((a - SEM_PHYS) / 4) as usize;
                if s.sem[n].is_none() {
                    s.sem[n] = Some(cur);
                    1
                } else {
                    0
                }
            }
            a if (SEM_PHYS + 0xc8..SEM_PHYS + 0xd4).contains(&a) || (SEM_PHYS + 0xf8..SEM_PHYS + 0x110).contains(&a) => {
                let (cpu, r) = ipc_reg(a);
                match r {
                    1 => s.ipc_stat[cpu],
                    2 => s.ipc_en[cpu],
                    _ => 0,
                }
            }
            _ => return None,
        })
    }

    fn smp_write(&mut self, a: u32, v: u32) -> bool {
        let Some(s) = self.smp.as_mut() else {
            return false;
        };
        const HOLD: u32 = (1 << 19) | (1 << 21);
        match a {
            0x1c10_0028 => {
                let was = s.block_reset;
                s.block_reset = v;
                if v & (1 << 24) != 0 {
                    s.atu = ATU_RESET;
                    s.atu_attr = [[0; 3]; 8];
                    s.atu_en = 0x9f;
                }
                if was & HOLD != 0 && v & HOLD == 0 {
                    let e = s.atu[7];
                    s.running = true;
                    s.releases += 1;
                    // The reset vector goes where entry 7 sends it, if it
                    // covers 0x1fc0; otherwise to the boot ROM.
                    s.release = Some(if e[0] & e[1] == 0x1fc0 & e[1] && s.atu_en & 0x80 != 0 { e[2] } else { 0x4204 });
                    self.c.slice_left = 0;
                    return true;
                } else if v & HOLD != 0 {
                    s.running = false;
                }
            }
            0x1c10_0078 => s.sw_int[0] = v,
            0x1c10_00ac => s.sw_int[1] = v,
            0x1c10_0080 => s.ipc_soft_en[0] = v,
            0x1c10_00b4 => s.ipc_soft_en[1] = v,
            // Write one to clear: only the soft-interrupt bits that follow
            // a source are modelled, and they clear at the source.
            0x1c10_007c | 0x1c10_00b0 => {}
            0x1c10_01c4 => s.sw_ext[0] = v,
            0x1c10_01c8 => s.sw_ext[1] = v,
            0x1c10_1200 => {
                let n = ((v >> 24) & 7) as usize;
                if v & 0x8000_0000 != 0 {
                    let d = s.atu_data;
                    s.atu[n] = [d[0], d[1], d[2]];
                    s.atu_attr[n] = [d[3], d[4], d[5]];
                }
                if v & 0x4000_0000 != 0 {
                    let (e, t) = (s.atu[n], s.atu_attr[n]);
                    s.atu_data = [e[0], e[1], e[2], t[0], t[1], t[2]];
                }
                s.atu_en = v & 0xff;
                s.atu_ctl = v & 0x00ff_ffff;
            }
            0x1c10_1204..=0x1c10_1218 => {
                let i = ((a - 0x1c10_1204) / 4) as usize;
                s.atu_data[i] = if i < 3 { v & 0xffff } else { v };
            }
            0x1c10_1100 => {
                let n = ((v >> 24) & 7) as usize;
                if v & 0x8000_0000 != 0 {
                    s.atu0[n] = s.atu0_data;
                }
                if v & 0x4000_0000 != 0 {
                    s.atu0_data = s.atu0[n];
                }
                s.atu0_en = v & 0xff;
                s.atu0_ctl = v & 0x00ff_ffff;
            }
            0x1c10_1104..=0x1c10_1118 => {
                let i = ((a - 0x1c10_1104) / 4) as usize;
                s.atu0_data[i] = if i < 3 { v & 0xffff } else { v };
            }
            0x1222_4004 | 0x1222_400c => {}
            0x1222_4008 => s.per_mask[0] = v,
            0x1222_4010 => s.per_mask[1] = v,
            0x1222_4018 => s.per_swi = v,
            a if (SEM_PHYS..SEM_PHYS + 4 * 48).contains(&a) => {
                if v == 0xffff_ffff {
                    s.sem[((a - SEM_PHYS) / 4) as usize] = None;
                }
            }
            a if (SEM_PHYS + 0xc8..SEM_PHYS + 0xd4).contains(&a) || (SEM_PHYS + 0xf8..SEM_PHYS + 0x110).contains(&a) => {
                let (cpu, r) = ipc_reg(a);
                match r {
                    0 => {
                        let from = [0x01, 0x10, 0x20][cpu];
                        for (d, bit) in [0x01u32, 0x10, 0x20].iter().enumerate() {
                            if v & bit != 0 {
                                s.ipc_stat[d] |= from;
                            }
                        }
                    }
                    1 => s.ipc_stat[cpu] &= !v,
                    _ => s.ipc_en[cpu] = v,
                }
            }
            _ => return false,
        }
        true
    }

    fn io_read(&mut self, a: u32, t: u64) -> u32 {
        if let Some(v) = self.smp_read(a) {
            return v;
        }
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
        if self.smp_write(a, v) {
            return;
        }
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
        let (epc, bd) = if self.c.prev_branch { (pc.wrapping_sub(4), 1u32 << 31) } else { (pc, 0) };
        self.exceptions.push((code, epc));
        self.c.epc = epc;
        self.c.cause = (self.c.cause & !(0x7c | (1 << 31))) | (code << 2) | bd;
        if matches!(code, 2 | 3 | 4 | 5) {
            self.c.badvaddr = badvaddr;
        }
        self.c.prev_branch = false;
        let tlb_miss = refill;
        match self.cfg.isa {
            IsaModel::Taroko => {
                self.c.status = (self.c.status & !0x3f) | ((self.c.status << 2) & 0x3c);
            }
            IsaModel::Mips32r2 => {
                self.c.status |= 2;
            }
        }
        if self.c.status & (1 << 22) != 0 {
            if self.cur == 1 {
                // The second core: its reset vector window holds the stub.
                return Some(if tlb_miss { 0xbfc0_0100 } else { 0xbfc0_0180 });
            }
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
        let asid = self.c.entryhi & 0xfc0;
        let mut hit = None;
        let mut hits = 0;
        for (i, &(h, l)) in self.c.tlb.iter().enumerate() {
            if h & 0xffff_f000 == va & 0xffff_f000 && (l & 0x100 != 0 || h & 0xfc0 == asid) {
                hits += 1;
                hit = Some(i);
            }
        }
        let code = if store { 3 } else { 2 };
        let fail = |m: &mut Self, code: u32, refill: bool| {
            m.c.entryhi = (va & 0xffff_f000) | asid;
            m.c.context = (m.c.context & 0xffe0_0000) | ((va >> 10) & 0x001f_fffc);
            Err((code, refill))
        };
        match (hits, hit) {
            (1, Some(i)) => {
                let l = self.c.tlb[i].1;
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
                self.c.status |= 1 << 21;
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

fn rs_of(w: u32) -> u32 {
    (w >> 21) & 31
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
    // With a second core: end of the slice of this core, outside delay slots.
    {
        let mut mm = m.borrow_mut();
        let sched = mm.smp.as_ref().is_some_and(|s| s.running || s.release.is_some());
        if sched && mm.c.slice_left == 0 && !mm.c.prev_branch {
            mm.yielded = true;
            mm.redirect = Some(pc);
            drop(mm);
            uc.emu_stop().ok();
            uc.reg_write(PC, pc as u64).unwrap();
            return;
        }
        mm.c.slice_left = mm.c.slice_left.saturating_sub(1);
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
        let step = mm.cfg.smp.as_ref().map_or(1, |s| s.count_step);
        if mm.cfg.smp.is_none() || mm.c.cause & (1 << 27) == 0 {
            let prev = mm.c.count;
            mm.c.count = prev.wrapping_add(step);
            let d = mm.c.compare.wrapping_sub(prev);
            if mm.cfg.smp.is_some() && (1..=step).contains(&d) {
                mm.c.timer = true;
            }
        }
        if mm.cur == 1 {
            if let Some(s) = mm.smp.as_mut() {
                s.core1_insns += 1;
            }
        }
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
        (t, mm.c.prev_branch)
    };
    let _ = t;

    // Interrupts (with a second core only): Status.IEc and a pending line
    // enabled in Status.IM (general vector) or in ESTATUS (vectored).
    if !in_slot && m.borrow().smp.is_some() {
        let mut mm = m.borrow_mut();
        let cur = mm.cur;
        let (ip, ev) = mm.pending(cur);
        let st = mm.c.status;
        let ev = ev & mm.c.lx[0] & 0x00ff_0000;
        let ip = ip & st & 0xff00;
        if st & 1 != 0 && (ip != 0 || ev != 0) {
            let vector = if ev != 0 {
                let n = 31 - ev.leading_zeros() - 16;
                mm.c.lx[2].wrapping_add(8 * n)
            } else if st & (1 << 22) != 0 {
                if cur == 0 {
                    mm.stop = Some(Stop::Error(format!("interrupt on the first core with BEV at {pc:#x}")));
                    drop(mm);
                    uc.emu_stop().ok();
                    return;
                }
                0xbfc0_0180
            } else {
                0x8000_0080
            };
            mm.exceptions.push((0, pc));
            mm.c.epc = pc;
            mm.c.cause &= !(0x7c | (1 << 31));
            mm.c.status = (st & !0x3f) | ((st << 2) & 0x3c);
            mm.c.prev_branch = false;
            drop(mm);
            redirect(uc, vector);
            return;
        }
    }

    // `cache` (with a second core): an instruction cache operation discards
    // the translated code of this core at the end of the instruction.
    if d.mnemonic == "cache" && m.borrow().smp.is_some() {
        let mut mm = m.borrow_mut();
        if (w >> 16) & 3 == 0 {
            mm.c.flush_tb = true;
            mm.c.slice_left = 0;
        }
    }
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
            m.borrow_mut().c.prev_branch = false;
            raise(uc, 4, target, target);
            return;
        }
    }

    // `jr` with `rfe` in its delay slot, the return from exception of the
    // R3000 model: the bench performs both.
    if d.mnemonic == "jr" && !in_slot && m.borrow().cfg.isa == IsaModel::Taroko {
        let mut slot = [0u8; 4];
        if uc.mem_read(phys(pc + 4) as u64, &mut slot).is_ok() && u32::from_le_bytes(slot) == 0x4200_0010 {
            let target = gpr(uc, rs_of(w));
            {
                let mut mm = m.borrow_mut();
                mm.c.status = (mm.c.status & !0xf) | ((mm.c.status >> 2) & 0xf);
                mm.c.prev_branch = false;
            }
            redirect(uc, target);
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
            let mm = m.borrow();
            mm.cfg.bus_error.iter().any(|&(a, b)| (a..b).contains(&p))
                || !(mapped(p) || mm.smp.is_some() && (p >> 12 == (GLOBAL_PHYS >> 12) + 1 || p >> 12 == SEM_PHYS >> 12))
        } {
            // A configured bus error, or a read of an address the bench
            // does not model: reported as a bus error (DBE).
            Some(7)
        } else if store && phys(ea) >= 0x1000_0000 {
            // I/O stores are logged by the I/O pages; stores to ROM, SRAM or
            // unmapped space are forbidden.
            let p = phys(ea);
            let mm = m.borrow();
            let smp = mm.smp.is_some();
            let mut pages = vec![OTP_PHYS, PER_PHYS, GLOBAL_PHYS, 0x1c10_9000, 0x1e00_0000];
            if smp {
                pages.extend([GLOBAL_PHYS + 0x1000, SEM_PHYS]);
            }
            let io_page = pages.iter().any(|&b| (b..b + if b == PER_PHYS { 0x10000 } else { 0x1000 }).contains(&p));
            // With a second core: the first 4 KiB of the SRAM, and the reset
            // vector window of the second core, are memory.
            let memory = smp
                && ((SRAM_PHYS..SRAM_PHYS + 0x1000).contains(&p) || mm.cur == 1 && (ROM_PHYS..ROM_PHYS + 0x1000).contains(&p));
            drop(mm);
            if memory {
            } else if !io_page || p >> 12 == OTP_PHYS >> 12 {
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
                (0, _) => mm.c.index,
                (1, _) => 8 + (mm.insns as u32 % 56) << 8,
                (2, _) => mm.c.entrylo,
                (4, _) => mm.c.context,
                (8, _) => mm.c.badvaddr,
                (9, _) => mm.c.count,
                (10, _) => mm.c.entryhi,
                (11, _) => mm.c.compare,
                (12, _) => mm.c.status,
                (13, _) => mm.cause_of(mm.cur),
                (14, _) => mm.c.epc,
                (15, _) => mm.c.prid,
                (20, _) => mm.c.cctl,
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
                0 => mm.c.index = v & 0x3f00,
                2 => mm.c.entrylo = v,
                4 => mm.c.context = v,
                9 if mm.smp.is_some() => mm.c.count = v,
                9 => {}
                10 => mm.c.entryhi = v,
                11 => {
                    mm.c.compare = v;
                    mm.c.timer = false;
                }
                12 => mm.c.status = v,
                13 if mm.smp.is_some() => mm.c.cause = (mm.c.cause & !0x0800_0300) | (v & 0x0800_0300),
                13 => mm.c.cause = (mm.c.cause & !0x300) | (v & 0x300),
                14 => mm.c.epc = v,
                20 => {
                    mm.c.cctl = v;
                    mm.cctl_writes.push(v);
                    if mm.smp.is_some() && v & 0x2 != 0 {
                        mm.c.flush_tb = true;
                        mm.c.slice_left = 0;
                    }
                }
                _ => {}
            }
            Some(())
        }
        "mflxc0" => {
            let mm = m.borrow();
            let mut v = mm.c.lx[rd as usize];
            if rd == 1 {
                v = (v & !0x00ff_0000) | mm.pending(mm.cur).1;
            }
            drop(mm);
            set_gpr(uc, rt, v);
            Some(())
        }
        "mtlxc0" => {
            let v = gpr(uc, rt);
            m.borrow_mut().c.lx[rd as usize] = v;
            Some(())
        }
        "wait" if m.borrow().smp.is_some() => {
            // Stays on the instruction until a line enabled in Status.IM or
            // ESTATUS is pending (an enabled interrupt is taken above first).
            let mut mm = m.borrow_mut();
            let cur = mm.cur;
            let (ip, ev) = mm.pending(cur);
            let wake = ip & mm.c.status & 0xff00 != 0 || ev & mm.c.lx[0] != 0;
            if !wake {
                mm.c.prev_branch = false;
                mm.redirect = Some(pc);
                drop(mm);
                uc.emu_stop().ok();
                uc.reg_write(PC, pc as u64).unwrap();
                return;
            }
            Some(())
        }
        "rfe" => {
            let mut mm = m.borrow_mut();
            mm.c.status = (mm.c.status & !0xf) | ((mm.c.status >> 2) & 0xf);
            Some(())
        }
        "tlbwi" => {
            let mut mm = m.borrow_mut();
            let i = ((mm.c.index >> 8) & 63) as usize;
            mm.c.tlb[i] = (mm.c.entryhi, mm.c.entrylo);
            Some(())
        }
        "tlbr" => {
            let mut mm = m.borrow_mut();
            let i = ((mm.c.index >> 8) & 63) as usize;
            let (h, l) = mm.c.tlb[i];
            mm.c.entryhi = h;
            mm.c.entrylo = l;
            Some(())
        }
        "tlbp" => {
            let mut mm = m.borrow_mut();
            let hi = mm.c.entryhi & 0xffff_ffc0;
            mm.c.index = match mm.c.tlb.iter().position(|e| e.0 & 0xffff_ffc0 == hi) {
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
            mm.c.prev_branch = false;
            mm.redirect = Some(pc + 4);
        }
        uc.emu_stop().ok();
        uc.reg_write(PC, (pc + 4) as u64).unwrap();
        return;
    }
    m.borrow_mut().c.prev_branch = d.branch;
}

/// A load or store at a user-segment address: translated through the TLB,
/// then performed by the bench on the DRAM or a window.
#[allow(clippy::too_many_arguments)]
fn mapped_access(uc: &mut Uc<'_>, d: &isa::Insn, w: u32, pc: u32, ea: u32, store: bool, size: u32, in_slot: bool) {
    let m = uc.get_data().clone();
    // `ll` loads, `sc` stores and always succeeds: no link is modelled
    // through the TLB.
    if in_slot || matches!(d.mnemonic, "lwl" | "lwr" | "swl" | "swr") {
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
        mm.c.prev_branch = false;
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
        if d.mnemonic == "sc" {
            set_gpr(uc, rt, 1);
        }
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
    mm.c.prev_branch = false;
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
