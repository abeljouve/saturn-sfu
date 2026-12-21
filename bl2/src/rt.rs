//! Entry from the boot ROM, stop on error, cache and jump helpers.

use core::arch::{asm, global_asm};
use core::fmt;

// The ROM jumps here with a0 = 0x98000000 (start of the SRAM), interrupts
// off, both caches cleaned. Set the stack, clear .bss, keep a0 for the
// main function.
global_asm!(
    ".pushsection .text.entry,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".globl _start",
    "_start:",
    "lui $29, %hi(__stack_top)",
    "addiu $29, $29, %lo(__stack_top)",
    "lui $8, %hi(__bss_start)",
    "addiu $8, $8, %lo(__bss_start)",
    "lui $9, %hi(__bss_end)",
    "addiu $9, $9, %lo(__bss_end)",
    "1: beq $8, $9, 2f",
    "nop",
    "sw $0, 0($8)",
    "b 1b",
    "addiu $8, $8, 4",
    "2: jal bl2_main",
    "addiu $29, $29, -16",
    "3: b 3b",
    "nop",
    ".set pop",
    ".popsection",
);

/// Prints the reason and stops: the board stays at the console, as the
/// vendor stage does on a failure.
pub fn halt(why: fmt::Arguments) -> ! {
    crate::console::println!("\nsaturn-bl2: {}", why);
    crate::console::println!("stopped");
    crate::console::flush();
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    halt(format_args!("panic: {}", info.message()))
}

/// Invalidates the whole instruction cache: a 0 to 1 transition of bit 1
/// of the cache control register (CP0 register 20) starts the operation.
pub fn invalidate_icache() {
    // SAFETY: only the instruction-cache bit of CCTL is changed.
    unsafe {
        asm!(
            ".set push",
            ".set noreorder",
            ".set noat",
            "mfc0 {t}, $20",
            "nop",
            "ori {t}, {t}, 2",
            "xori {t}, {t}, 2",
            "mtc0 {t}, $20",
            "nop",
            "nop",
            "ori {u}, {t}, 2",
            "mtc0 {u}, $20",
            "nop",
            "nop",
            "mtc0 {t}, $20",
            "nop",
            "nop",
            ".set pop",
            t = out(reg) _,
            u = out(reg) _,
        );
    }
}

/// Jumps to `entry` with every argument register cleared, as the vendor
/// stage enters U-Boot.
///
/// # Safety
/// `entry` must hold code that never returns.
pub unsafe fn jump(entry: u32) -> ! {
    unsafe {
        asm!(
            ".set push",
            ".set noreorder",
            ".set noat",
            "move $4, $0",
            "move $5, $0",
            "move $6, $0",
            "move $7, $0",
            "jr $25",
            "nop",
            ".set pop",
            in("$25") entry,
            options(noreturn),
        );
    }
}

/// CP0 Count, which the boot ROM starts. It runs at the CPU clock, which
/// the ROM sets to 666 MHz before this stage.
pub fn count() -> u32 {
    let c: u32;
    // SAFETY: reads CP0 register 9.
    unsafe { asm!(".set push", ".set noat", "mfc0 {c}, $9", "nop", ".set pop", c = out(reg) c) };
    c
}

/// Count ticks per microsecond, rounded up: delays are never short.
const TICKS_PER_US: u32 = 667;

/// Busy wait of at least `us` microseconds (at most a few seconds).
pub fn udelay(us: u32) {
    let start = count();
    let n = us.saturating_mul(TICKS_PER_US);
    while count().wrapping_sub(start) < n {}
}

/// Microseconds since `start`, a value of [`count`].
pub fn us_since(start: u32) -> u32 {
    count().wrapping_sub(start) / TICKS_PER_US
}

/// Invalidates both caches, then jumps to `entry` with `a0` = `arg`. The
/// program at `entry` was written through the uncached segment; the dirty
/// lines of this stage are dropped, which is why nothing is read from
/// memory between the invalidation and the jump.
///
/// # Safety
/// `entry` must hold code that never returns.
pub unsafe fn jump_uncached_image(entry: u32, arg: u32) -> ! {
    unsafe {
        asm!(
            ".set push",
            ".set noreorder",
            ".set noat",
            "mfc0 $8, $20",
            "nop",
            "ori $8, $8, 3",
            "xori $8, $8, 3",
            "mtc0 $8, $20",
            "nop",
            "nop",
            "ori $9, $8, 3",
            "mtc0 $9, $20",
            "nop",
            "nop",
            "mtc0 $8, $20",
            "nop",
            "nop",
            "jr $25",
            "nop",
            ".set pop",
            in("$25") entry,
            in("$4") arg,
            options(noreturn),
        );
    }
}
