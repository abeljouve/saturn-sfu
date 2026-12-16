//! Runtime of `sfu-probe`, a static program for the vendor Linux system.

pub mod sys;

use core::arch::global_asm;

use crate::out::Out;

global_asm!(
    ".pushsection .text.entry,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".globl _start",
    "_start:",
    "addu $4, $29, $0",
    "addiu $8, $0, -8",
    "and $29, $29, $8",
    "addiu $29, $29, -32",
    "jal __user_entry",
    "nop",
    "1: b 1b",
    "nop",
    ".set pop",
    ".popsection",
);

/// Command-line arguments.
#[derive(Clone, Copy)]
pub struct Args {
    argc: usize,
    argv: *const *const u8,
}

impl Args {
    pub fn len(&self) -> usize {
        self.argc
    }

    pub fn is_empty(&self) -> bool {
        self.argc == 0
    }

    pub fn get(&self, i: usize) -> Option<&'static [u8]> {
        if i >= self.argc {
            return None;
        }
        unsafe {
            let p = *self.argv.add(i);
            if p.is_null() {
                return None;
            }
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            Some(core::slice::from_raw_parts(p, n))
        }
    }
}

unsafe extern "Rust" {
    fn sfu_user_main(args: Args) -> i32;
}

#[unsafe(no_mangle)]
extern "C" fn __user_entry(sp: *const usize) -> ! {
    let args = unsafe { Args { argc: *sp, argv: sp.add(1) as *const *const u8 } };
    let rc = unsafe { sfu_user_main(args) };
    Stdout.flush();
    sys::exit(rc)
}

/// Buffered standard output.
pub struct Stdout;

static mut OUTBUF: [u8; 4096] = [0; 4096];
static mut OUTLEN: usize = 0;

impl Stdout {
    pub fn flush(&mut self) {
        unsafe {
            let n = OUTLEN;
            if n > 0 {
                let buf: &[u8; 4096] = &*(&raw const OUTBUF);
                sys::STDOUT.write_all(&buf[..n]);
                OUTLEN = 0;
            }
        }
    }
}

impl Out for Stdout {
    fn bytes(&mut self, b: &[u8]) {
        for &c in b {
            unsafe {
                if OUTLEN == 4096 {
                    self.flush();
                }
                let buf: &mut [u8; 4096] = &mut *(&raw mut OUTBUF);
                buf[OUTLEN] = c;
                OUTLEN += 1;
            }
        }
    }

    fn nl(&mut self) {
        self.bytes(b"\n");
        self.flush();
    }
}

/// Signal-based trapping for probes, the user-space counterpart of
/// `bare::trap`: the handler records the signal, puts a marker in `v0` and
/// resumes at `ra` (probes are frameless leaf functions).
static mut LAST_SIGNAL: u32 = 0;

/// Offsets in the o32 `ucontext`: `uc_mcontext` at 24, then `sc_regmask`,
/// `sc_status`, `sc_pc` (u64) at +8 and `sc_regs[32]` (u64) at +16.
const UC_PC: usize = 24 + 8;
const UC_REGS: usize = 24 + 16;

extern "C" fn on_signal(sig: i32, _info: usize, uc: usize) {
    unsafe {
        LAST_SIGNAL = sig as u32;
        let regs = (uc + UC_REGS) as *mut u64;
        *regs.add(2) = 0xdead_0000 | sig as u64;
        let ra = *regs.add(31);
        *((uc + UC_PC) as *mut u64) = ra;
    }
}

pub const SIGILL: u32 = 4;
pub const SIGTRAP: u32 = 5;
pub const SIGFPE: u32 = 8;
pub const SIGBUS: u32 = 10;
pub const SIGSEGV: u32 = 11;
pub const SIGSYS: u32 = 12;

pub fn install_signal_handlers() {
    for s in [SIGILL, SIGTRAP, SIGFPE, SIGBUS, SIGSEGV, SIGSYS] {
        sys::sigaction(s, on_signal);
    }
}

pub fn signal_name(s: u32) -> &'static str {
    match s {
        SIGILL => "SIGILL",
        SIGTRAP => "SIGTRAP",
        SIGFPE => "SIGFPE",
        SIGBUS => "SIGBUS",
        SIGSEGV => "SIGSEGV",
        SIGSYS => "SIGSYS",
        _ => "SIG?",
    }
}

/// Exception code a signal stands for, to compare with `isa::Expect`.
pub fn signal_code(s: u32) -> u32 {
    match s {
        SIGTRAP => 13,
        SIGILL => 10,
        SIGBUS => 4,
        SIGSEGV => 3,
        SIGFPE => 12,
        SIGSYS => 8,
        _ => 31,
    }
}

/// Calls a probe; `Err(signal)` if it raised one.
pub fn probe(f: unsafe extern "C" fn(u32, u32, u32, u32) -> u32, a: [u32; 4]) -> Result<u32, u32> {
    unsafe {
        core::ptr::write_volatile(&raw mut LAST_SIGNAL, 0);
        let v = f(a[0], a[1], a[2], a[3]);
        let s = core::ptr::read_volatile(&raw const LAST_SIGNAL);
        if s != 0 { Err(s) } else { Ok(v) }
    }
}

global_asm!(
    ".pushsection .text.sys,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".globl __user_read32",
    "__user_read32:",
    "lw $2, 0($4)",
    "nop",
    "jr $31",
    "nop",
    ".globl __user_read8",
    "__user_read8:",
    "lbu $2, 0($4)",
    "nop",
    "jr $31",
    "nop",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    fn __user_read32(addr: u32, a1: u32, a2: u32, a3: u32) -> u32;
    fn __user_read8(addr: u32, a1: u32, a2: u32, a3: u32) -> u32;
}

/// Reads a word of a mapping, catching SIGBUS and SIGSEGV.
pub fn read32(addr: usize) -> Result<u32, u32> {
    probe(__user_read32, [addr as u32, 0, 0, 0])
}

/// Reads a byte of a mapping, catching SIGBUS and SIGSEGV.
pub fn read8(addr: usize) -> Result<u8, u32> {
    probe(__user_read8, [addr as u32, 0, 0, 0]).map(|v| v as u8)
}

/// Defines the entry point and the panic handler of a Linux program.
#[macro_export]
macro_rules! user_main {
    ($f:path) => {
        #[unsafe(no_mangle)]
        fn sfu_user_main(args: $crate::user::Args) -> i32 {
            $f(args)
        }

        #[panic_handler]
        fn panic(_: &core::panic::PanicInfo) -> ! {
            $crate::user::sys::STDERR.write_all(b"panic\n");
            $crate::user::sys::exit(101)
        }
    };
}
