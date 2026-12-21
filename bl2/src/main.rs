//! Second boot stage of the Free F-MDONU05A (Cortina Access CA8271A).
//!
//! Entered by the boot ROM at 0x98055000, in the on-chip SRAM, with UART0
//! and the serial NAND controller already set up by the ROM. It brings up
//! the DDR3, loads U-Boot from the firmware image package in the flash and
//! enters it at 0x84000000, as the vendor second stage does. It supports
//! this board only: DDR3 on a 16-bit bus, a serial NAND, no other medium.

#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

mod console;
mod ddr;
mod fip;
mod mmio;
mod rt;
mod spinand;
mod sload;

use console::{print, println};

/// Where U-Boot is linked and entered.
const BL33_BASE: u32 = 0x8400_0000;
/// Largest U-Boot accepted.
const BL33_MAX: u32 = 0x0010_0000;
/// Offset in the flash of the firmware image package read at start.
const FIP_OFFSET: u32 = 0x0002_0000;

static mut FLASH: spinand::SpiNand = spinand::SpiNand::new();

#[unsafe(no_mangle)]
extern "C" fn bl2_main(rom_arg: u32) -> ! {
    println!("\nsaturn-bl2 {}", env!("CARGO_PKG_VERSION"));
    println!("ROM argument {:#010x}", rom_arg);
    sload::offer();

    if let Err(e) = ddr::init() {
        rt::halt(format_args!("DDR: {}", e));
    }

    // SAFETY: bl2_main runs once; the flash state lives in .bss.
    let flash = unsafe { &mut *core::ptr::addr_of_mut!(FLASH) };
    if let Err(e) = flash.setup() {
        rt::halt(format_args!("flash: {}", e));
    }
    match flash.id() {
        Ok(id) => println!("flash id {:02x} {:02x} {:02x}", id[0], id[1], id[2]),
        Err(e) => rt::halt(format_args!("flash: {}", e)),
    }

    let image = match fip::find_bl33(flash, FIP_OFFSET) {
        Ok(i) => i,
        Err(e) => rt::halt(format_args!("FIP: {}", e)),
    };
    if image.size == 0 || image.size > BL33_MAX {
        rt::halt(format_args!("BL33 size {:#x}", image.size));
    }
    print!("BL33 {:#x} bytes at flash {:#x} ... ", image.size, image.offset);

    // Written through KSEG1: no line of the data cache holds the DDR yet,
    // so only the instruction cache needs invalidating before the jump.
    let dst = (BL33_BASE | 0x2000_0000) as *mut u8;
    // SAFETY: the DDR is initialised and the range is below its end.
    let buf = unsafe { core::slice::from_raw_parts_mut(dst, image.size as usize) };
    if let Err(e) = flash.read(image.offset, buf) {
        rt::halt(format_args!("read: {}", e));
    }
    println!("loaded");
    println!("entering U-Boot at {:#010x}", BL33_BASE);
    console::flush();
    rt::invalidate_icache();
    // SAFETY: U-Boot is a position-dependent image linked at BL33_BASE.
    unsafe { rt::jump(BL33_BASE) }
}
