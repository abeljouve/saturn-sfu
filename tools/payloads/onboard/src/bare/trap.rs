//! Exception trapping for the bare-metal payloads.
//!
//! At the `go` prompt, Status.BEV is presumably set (U-Boot leaves it as the
//! boot ROM did): an exception would enter the boot ROM handler, which prints
//! EPC and CAUSE and stops. To survive faults, [`install`]:
//!
//! 1. saves the first 512 bytes of DRAM (the RAM exception vectors);
//! 2. writes the same five-word trampoline at offsets 0x000, 0x080, 0x100 and
//!    0x180, covering the R3000 vectors (TLB miss at 0x000, general at 0x080)
//!    and the MIPS32 ones (TLB refill at 0x000, general at 0x180); the
//!    trampoline loads the handler address from the word at 0x1f0 and jumps;
//! 3. clears BEV, the interrupt masks and the six low bits of Status (kernel
//!    mode, interrupts off), keeping the rest.
//!
//! The trampoline is the same for every payload and every build: only the
//! word at 0x1f0 changes. Everything is written through KSEG1, so stale
//! instruction-cache lines at the vector addresses, if any, hold the same
//! instructions. No cache maintenance operation is needed.
//!
//! The handler records Cause, EPC, BadVAddr and Status. If a probe is armed,
//! it disarms it, writes back the Status value of [`install`] (which leaves
//! the exception level on both exception models, without `rfe` or `eret`),
//! puts a marker in `v0` and resumes at `ra`: probes are frameless leaf
//! functions, so this returns from the probe. Otherwise the fault is
//! unexpected: the handler goes back to the U-Boot stack, prints the trap,
//! restores the vectors and Status, and returns to U-Boot with
//! `0xdead00xx` (xx = ExcCode).
//!
//! [`uninstall`] restores the saved bytes and the original Status.

use core::arch::global_asm;
use core::ptr::addr_of;

use super::{cp0, mmio};

/// State shared with the assembly handler. Field offsets are used there.
#[repr(C)]
pub struct TrapState {
    pub armed: u32,         // 0
    pub count: u32,         // 4
    pub cause: u32,         // 8
    pub epc: u32,           // 12
    pub badvaddr: u32,      // 16
    pub status: u32,        // 20: Status inside the handler
    pub run_status: u32,    // 24: Status to restore after a trap
}

#[unsafe(no_mangle)]
static mut __trap: TrapState =
    TrapState { armed: 0, count: 0, cause: 0, epc: 0, badvaddr: 0, status: 0, run_status: 0 };

global_asm!(
    ".pushsection .text.trap,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".balign 8",
    ".globl __trap_handler",
    "__trap_handler:",
    "lui $26, %hi(__trap)",
    "addiu $26, $26, %lo(__trap)",
    "mfc0 $27, $13",
    "nop",
    "sw $27, 8($26)",
    "mfc0 $27, $14",
    "nop",
    "sw $27, 12($26)",
    "mfc0 $27, $8",
    "nop",
    "sw $27, 16($26)",
    "mfc0 $27, $12",
    "nop",
    "sw $27, 20($26)",
    "lw $27, 4($26)",
    "nop",
    "addiu $27, $27, 1",
    "sw $27, 4($26)",
    "lw $27, 24($26)",
    "nop",
    "mtc0 $27, $12",
    "nop",
    "nop",
    "lw $27, 0($26)",
    "nop",
    "beq $27, $0, 1f",
    "nop",
    "sw $0, 0($26)",
    "lui $2, 0xdead",
    "jr $31",
    "nop",
    // Unexpected: back on the U-Boot stack, then to Rust.
    "1: lui $8, %hi(__uboot_ctx)",
    "addiu $8, $8, %lo(__uboot_ctx)",
    "lw $29, 4($8)",
    "nop",
    "addiu $29, $29, -64",
    "jal __trap_unexpected",
    "nop",
    "2: b 2b",
    "nop",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    fn __trap_handler();
}

const VEC_KSEG1: u32 = 0xa000_0000;
const VEC_WORDS: usize = 128;
const VEC_PTR: u32 = VEC_KSEG1 + 0x1f0;
const VEC_OFFSETS: [u32; 4] = [0x000, 0x080, 0x100, 0x180];
/// `lui k0, 0xa000 ; lw k0, 0x1f0(k0) ; nop ; jr k0 ; nop`
const TRAMPOLINE: [u32; 5] = [0x3c1a_a000, 0x8f5a_01f0, 0, 0x0340_0008, 0];

struct Saved {
    installed: u32,
    status: u32,
    words: [u32; VEC_WORDS],
}

static mut SAVED: Saved = Saved { installed: 0, status: 0, words: [0; VEC_WORDS] };

fn st() -> *mut TrapState {
    &raw mut __trap
}

/// Installs the handler. Idempotent.
pub fn install() {
    unsafe {
        let sv = &raw mut SAVED;
        if (*sv).installed != 0 {
            return;
        }
        let status = cp0::status();
        (*sv).status = status;
        for i in 0..VEC_WORDS {
            (*sv).words[i] = mmio::read32(VEC_KSEG1 + 4 * i as u32);
        }
        (*sv).installed = 1;
        for off in VEC_OFFSETS {
            for (i, w) in TRAMPOLINE.iter().enumerate() {
                mmio::dram_write32(VEC_KSEG1 + off + 4 * i as u32, *w);
            }
        }
        mmio::dram_write32(VEC_PTR, __trap_handler as *const () as usize as u32);
        let run = status & !(cp0::STATUS_BEV | cp0::STATUS_IM | cp0::STATUS_LOW);
        (*st()).run_status = run;
        cp0::set_status(run);
    }
}

/// Restores the vectors and Status. Idempotent.
pub fn uninstall() {
    unsafe {
        let sv = &raw mut SAVED;
        if (*sv).installed == 0 {
            return;
        }
        (*st()).armed = 0;
        cp0::set_status((*sv).status);
        for i in 0..VEC_WORDS {
            mmio::dram_write32(VEC_KSEG1 + 4 * i as u32, (*sv).words[i]);
        }
        (*sv).installed = 0;
    }
}

pub fn installed() -> bool {
    unsafe { (*addr_of!(SAVED)).installed != 0 }
}

/// Status saved by [`install`].
pub fn original_status() -> u32 {
    unsafe { (*addr_of!(SAVED)).status }
}

/// Status used while the handler is installed.
pub fn run_status() -> u32 {
    unsafe { (*st()).run_status }
}

/// What a trapped probe left.
#[derive(Clone, Copy)]
pub struct Trap {
    pub cause: u32,
    pub epc: u32,
    pub badvaddr: u32,
    /// Status as seen inside the handler.
    pub status: u32,
}

impl Trap {
    pub fn exc_code(&self) -> u32 {
        (self.cause >> 2) & 0x1f
    }
}

/// Number of exceptions taken since [`install`].
pub fn count() -> u32 {
    unsafe { core::ptr::read_volatile(&raw const (*st()).count) }
}

/// Calls a probe with the handler armed. The probe must be a frameless leaf
/// function that keeps `ra` (see `isa.rs`).
pub fn probe(f: unsafe extern "C" fn(u32, u32, u32, u32) -> u32, a: [u32; 4]) -> Result<u32, Trap> {
    install();
    let s = st();
    unsafe {
        let before = core::ptr::read_volatile(&raw const (*s).count);
        core::ptr::write_volatile(&raw mut (*s).armed, 1);
        let v = f(a[0], a[1], a[2], a[3]);
        core::ptr::write_volatile(&raw mut (*s).armed, 0);
        let after = core::ptr::read_volatile(&raw const (*s).count);
        if after != before {
            Err(Trap {
                cause: core::ptr::read_volatile(&raw const (*s).cause),
                epc: core::ptr::read_volatile(&raw const (*s).epc),
                badvaddr: core::ptr::read_volatile(&raw const (*s).badvaddr),
                status: core::ptr::read_volatile(&raw const (*s).status),
            })
        } else {
            Ok(v)
        }
    }
}

global_asm!(
    ".pushsection .text.trap,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl __read32_probe",
    "__read32_probe:",
    "lw $2, 0($4)",
    "nop",
    "jr $31",
    "nop",
    ".globl __read8_probe",
    "__read8_probe:",
    "lbu $2, 0($4)",
    "nop",
    "jr $31",
    "nop",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    fn __read32_probe(addr: u32, a1: u32, a2: u32, a3: u32) -> u32;
    fn __read8_probe(addr: u32, a1: u32, a2: u32, a3: u32) -> u32;
}

/// Reads a word, catching the exception if the read faults.
pub fn read32(addr: u32) -> Result<u32, Trap> {
    probe(__read32_probe, [addr, 0, 0, 0])
}

/// Reads a byte, catching the exception if the read faults.
pub fn read8(addr: u32) -> Result<u8, Trap> {
    probe(__read8_probe, [addr, 0, 0, 0]).map(|v| v as u8)
}

pub fn exc_name(code: u32) -> &'static str {
    match code {
        0 => "Int",
        1 => "Mod",
        2 => "TLBL",
        3 => "TLBS",
        4 => "AdEL",
        5 => "AdES",
        6 => "IBE",
        7 => "DBE",
        8 => "Sys",
        9 => "Bp",
        10 => "RI",
        11 => "CpU",
        12 => "Ov",
        13 => "Tr",
        _ => "?",
    }
}

#[unsafe(no_mangle)]
extern "C" fn __trap_unexpected() -> ! {
    use crate::out::Out;
    let s = unsafe { &*st() };
    let code = (s.cause >> 2) & 0x1f;
    super::uart::Uart
        .s("\r\nunexpected exception ")
        .s(exc_name(code))
        .s(" cause=")
        .x(s.cause)
        .s(" epc=")
        .x(s.epc)
        .s(" badvaddr=")
        .x(s.badvaddr)
        .ln()
        .s("vectors and Status restored, back to U-Boot")
        .ln();
    super::rt::abort(0xdead_0000 | code)
}
