//! no_std program for the Taroko core without an operating system.
//!
//! Default build: image for cached RAM, console on UART0 of the CA8271x,
//! entered at `_start` in kernel mode by a boot loader. With the `linux-user`
//! feature the same code is a static Linux executable whose console goes
//! through system calls, so that it can be tested under qemu-mipsel.

#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

use core::fmt::Write;
use core::hint::black_box;
use core::sync::atomic::{AtomicU32, Ordering};

#[cfg(not(feature = "linux-user"))]
core::arch::global_asm!(
    r#"
    .section .text.start, "ax"
    .globl _start
    .ent _start
    .set push
    .set noreorder
_start:
    la    $sp, __stack_top
    la    $gp, _gp
    la    $8, __bss_start
    la    $9, __bss_end
1:  beq   $8, $9, 2f
    nop
    sw    $0, 0($8)
    b     1b
    addiu $8, $8, 4
2:  jal   rust_main
    nop
3:  b     3b
    nop
    .set pop
    .end _start
"#
);

#[cfg(feature = "linux-user")]
core::arch::global_asm!(
    r#"
    .section .text.start, "ax"
    .globl _start
    .ent _start
    .set push
    .set noreorder
_start:
    la    $gp, _gp
    addiu $sp, $sp, -16
    jal   rust_main
    nop
    .set pop
    .end _start
"#
);

#[cfg(not(feature = "linux-user"))]
mod console {
    // UART0 of the CA8271x through KSEG1 (uncached).
    const UART0: usize = 0xb222_4148;
    const TX_DATA: usize = 0x10;
    const INFO: usize = 0x18;
    const TX_FIFO_FULL: u32 = 1 << 2;

    pub fn write(bytes: &[u8]) {
        for &b in bytes {
            unsafe {
                while core::ptr::read_volatile((UART0 + INFO) as *const u32) & TX_FIFO_FULL != 0 {}
                core::ptr::write_volatile((UART0 + TX_DATA) as *mut u32, b as u32);
            }
        }
    }

    pub fn exit(_code: u32) -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
}

#[cfg(feature = "linux-user")]
mod console {
    use core::arch::asm;

    unsafe fn syscall3(nr: u32, a: u32, b: u32, c: u32) -> u32 {
        let mut v0 = nr;
        unsafe {
            asm!("syscall",
                 inout("$2") v0, inout("$4") a => _, inout("$5") b => _, inout("$6") c => _,
                 lateout("$7") _, lateout("$3") _, lateout("$8") _, lateout("$9") _,
                 lateout("$10") _, lateout("$11") _, lateout("$12") _, lateout("$13") _,
                 lateout("$14") _, lateout("$15") _, lateout("$24") _, lateout("$25") _,
                 options(nostack));
        }
        v0
    }

    pub fn write(bytes: &[u8]) {
        unsafe { syscall3(4004, 1, bytes.as_ptr() as u32, bytes.len() as u32) };
    }

    pub fn exit(code: u32) -> ! {
        unsafe { syscall3(4246, code, 0, 0) };
        loop {}
    }
}

struct Console;

impl Write for Console {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        console::write(s.as_bytes());
        Ok(())
    }
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    let mut out = Console;
    let _ = writeln!(out, "bare: Rust without an operating system");
    for i in 0..10 {
        COUNTER.fetch_add(i, Ordering::SeqCst);
    }
    let third = black_box(1.0f64) / 3.0;
    let q = black_box(u64::MAX) / 7;
    let ok = COUNTER.load(Ordering::SeqCst) == 45 && q == 2_635_249_153_387_078_802;
    let _ = writeln!(
        out,
        "bare: atomic {} float {:.6} u64/7 {} {}",
        COUNTER.load(Ordering::SeqCst),
        third,
        q,
        if ok { "ok" } else { "FAIL" }
    );
    console::exit(if ok { 0 } else { 1 })
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(Console, "bare: {info}");
    console::exit(101)
}
