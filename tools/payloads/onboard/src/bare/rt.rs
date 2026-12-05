//! Entry from the U-Boot `go` command and return to it.
//!
//! `go <addr> [args...]` calls the payload as a C function:
//! `rc = entry(argc - 1, &argv[1])`, so `argv[0]` is the address string and
//! the payload arguments follow. U-Boot prints `rc` when the payload returns.
//!
//! U-Boot keeps its global data pointer in `k0` and its GOT pointer in `gp`.
//! The trap handler of the payloads uses `k0` and `k1`, so the entry code saves
//! `ra`, `sp`, `gp`, `k0`, `k1` and the callee-saved registers, and the exit
//! restores them, whether the payload returns normally or aborts from a trap.
//! The payload runs on the U-Boot stack.

use core::arch::global_asm;

global_asm!(
    ".pushsection .data.uboot_ctx,\"aw\",@progbits",
    ".balign 4",
    ".globl __uboot_ctx",
    "__uboot_ctx: .space 64",
    ".popsection",
    ".pushsection .text.entry,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl _start",
    "_start:",
    "lui $8, %hi(__uboot_ctx)",
    "addiu $8, $8, %lo(__uboot_ctx)",
    "sw $31, 0($8)",
    "sw $29, 4($8)",
    "sw $28, 8($8)",
    "sw $26, 12($8)",
    "sw $27, 16($8)",
    "sw $16, 20($8)",
    "sw $17, 24($8)",
    "sw $18, 28($8)",
    "sw $19, 32($8)",
    "sw $20, 36($8)",
    "sw $21, 40($8)",
    "sw $22, 44($8)",
    "sw $23, 48($8)",
    "sw $30, 52($8)",
    // Clear .bss: a payload can be started again without reloading it.
    "lui $9, %hi(__bss_start)",
    "addiu $9, $9, %lo(__bss_start)",
    "lui $10, %hi(__bss_end)",
    "addiu $10, $10, %lo(__bss_end)",
    "1: beq $9, $10, 2f",
    "nop",
    "sw $0, 0($9)",
    "b 1b",
    "addiu $9, $9, 4",
    "2: addiu $9, $0, -8",
    "and $29, $29, $9",
    "addiu $29, $29, -32",
    "jal __payload_entry",
    "nop",
    // v0 = return code.
    ".globl __return_to_uboot",
    "__return_to_uboot:",
    "lui $8, %hi(__uboot_ctx)",
    "addiu $8, $8, %lo(__uboot_ctx)",
    "lw $31, 0($8)",
    "lw $29, 4($8)",
    "lw $28, 8($8)",
    "lw $26, 12($8)",
    "lw $27, 16($8)",
    "lw $16, 20($8)",
    "lw $17, 24($8)",
    "lw $18, 28($8)",
    "lw $19, 32($8)",
    "lw $20, 36($8)",
    "lw $21, 40($8)",
    "lw $22, 44($8)",
    "lw $23, 48($8)",
    "lw $30, 52($8)",
    "jr $31",
    "nop",
    // a0 = return code; abandons every frame of the payload.
    ".globl __abort_to_uboot",
    "__abort_to_uboot:",
    "b __return_to_uboot",
    "addu $2, $4, $0",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    fn __abort_to_uboot(rc: u32) -> !;
}

/// Command-line arguments given to `go` after the address.
#[derive(Clone, Copy)]
pub struct Args {
    argc: u32,
    argv: *const *const u8,
}

impl Args {
    pub fn len(&self) -> usize {
        self.argc.saturating_sub(1) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Argument `i`, the first after the address being 0.
    pub fn get(&self, i: usize) -> Option<&'static [u8]> {
        if i >= self.len() {
            return None;
        }
        // SAFETY: U-Boot passes argc valid C strings.
        unsafe {
            let p = *self.argv.add(i + 1);
            if p.is_null() {
                return None;
            }
            let mut n = 0;
            while *p.add(n) != 0 && n < 256 {
                n += 1;
            }
            Some(core::slice::from_raw_parts(p, n))
        }
    }

    /// Address string the payload was started at.
    pub fn address(&self) -> Option<&'static [u8]> {
        if self.argc == 0 || self.argv.is_null() {
            return None;
        }
        unsafe {
            let p = *self.argv;
            let mut n = 0;
            while !p.is_null() && *p.add(n) != 0 && n < 32 {
                n += 1;
            }
            Some(core::slice::from_raw_parts(p, n))
        }
    }
}

unsafe extern "Rust" {
    fn sfu_bare_main(args: Args) -> u32;
}

#[unsafe(no_mangle)]
extern "C" fn __payload_entry(argc: u32, argv: *const *const u8) -> u32 {
    let args = Args { argc, argv };
    // SAFETY: provided by the binary through `bare_main!`.
    let rc = unsafe { sfu_bare_main(args) };
    super::trap::uninstall();
    super::uart::flush();
    rc
}

/// Restores the exception vectors and Status, then returns `rc` to U-Boot,
/// abandoning the current call stack.
pub fn abort(rc: u32) -> ! {
    super::trap::uninstall();
    super::uart::flush();
    unsafe { __abort_to_uboot(rc) }
}

/// Defines the entry point and the panic handler of a bare-metal payload.
#[macro_export]
macro_rules! bare_main {
    ($f:path) => {
        #[unsafe(no_mangle)]
        fn sfu_bare_main(args: $crate::bare::Args) -> u32 {
            $f(args)
        }

        #[panic_handler]
        fn panic(_: &core::panic::PanicInfo) -> ! {
            use $crate::out::Out;
            $crate::bare::uart::Uart.s("\r\npanic, returning to U-Boot").ln();
            $crate::bare::rt::abort(0xdead_beef)
        }
    };
}
