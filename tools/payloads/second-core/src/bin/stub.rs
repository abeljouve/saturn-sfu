//! Boot stub of the second Taroko core.
//!
//! The first core writes this image at the start of the on-chip SRAM (its KSEG1 view:
//! 0xb8000000) and points entry 7 of the address translation unit of the second core at it,
//! so that the reset vector of the second core (0xbfc00000) fetches from here.
//!
//! The stub never needs DRAM nor a cache: it runs uncached from the SRAM, keeps
//! Status.BEV set so that exceptions come back to its own vectors (0xbfc00100 and
//! 0xbfc00180), and reports in the SRAM, at offsets the first core reads with `md`:
//!
//! | SRAM offset | Content                                                           |
//! | ----------- | ----------------------------------------------------------------- |
//! | 0x3f8       | in: flags. bit 0: also count through the default SRAM window      |
//! |             | (0xb8000430); bit 1: also count in DRAM through the translated    |
//! |             | window (0xa0080000); bit 2: also in DRAM untranslated (0xa2080004) |
//! | 0x3fc       | in: entry address of a program to jump to, or 0 to stay here      |
//! | 0x400       | "STG1" once the stub runs                                         |
//! | 0x404..     | PRId, Status, Cause, Count, as found at reset                     |
//! | 0x414       | Status after the stub wrote it                                    |
//! | 0x420       | loop counter (stays 0 when a program was entered)                 |
//! | 0x424       | Count at the last loop turn                                       |
//! | 0x43c       | "TRAP" after an exception                                         |
//! | 0x440..     | number of exceptions, Cause, EPC, BadVAddr, Status, ra, sp        |
//! | 0x45c       | counter that runs inside the exception handler                    |
//!
//! Every `mfc0` and every load is followed by a `nop`, every `mtc0` by one too: nothing
//! is assumed about the hazards of this core.

#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

use core::arch::global_asm;

global_asm!(
    ".pushsection .text.stub,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl _reset",
    "_reset:",
    "lui $26, 0xbfc0",            // k0: the SRAM through the reset vector window
    "mfc0 $8, $15",               // PRId
    "nop",
    "mfc0 $9, $12",               // Status as found
    "nop",
    "mfc0 $10, $13",              // Cause as found
    "nop",
    "mfc0 $11, $9",               // Count as found
    "nop",
    "lui $12, 0x1040",            // Status: CU0, BEV, kernel mode, interrupts off
    "mtc0 $12, $12",
    "nop",
    "mtc0 $0, $13",               // Cause: 0
    "nop",
    "lui $13, 0x5354",
    "ori $13, $13, 0x4731",       // "STG1"
    "sw $13, 0x400($26)",
    "sw $8, 0x404($26)",
    "sw $9, 0x408($26)",
    "sw $10, 0x40c($26)",
    "sw $11, 0x410($26)",
    "mfc0 $9, $12",
    "nop",
    "sw $9, 0x414($26)",
    "lw $17, 0x3f8($26)",         // flags
    "nop",
    "lw $25, 0x3fc($26)",         // entry
    "nop",
    "beq $25, $0, heartbeat",
    "nop",
    "jr $25",
    "nop",
    // Exception vectors with BEV set: TLB miss at +0x100, everything else at +0x180.
    ".org 0x100",
    "j trap",
    "nop",
    ".org 0x180",
    "j trap",
    "nop",
    ".org 0x200",
    "trap:",
    "lui $26, 0xbfc0",
    "mfc0 $27, $13",
    "nop",
    "sw $27, 0x444($26)",
    "mfc0 $27, $14",
    "nop",
    "sw $27, 0x448($26)",
    "mfc0 $27, $8",
    "nop",
    "sw $27, 0x44c($26)",
    "mfc0 $27, $12",
    "nop",
    "sw $27, 0x450($26)",
    "sw $31, 0x454($26)",
    "sw $29, 0x458($26)",
    "lw $27, 0x440($26)",
    "nop",
    "addiu $27, $27, 1",
    "sw $27, 0x440($26)",
    "lui $27, 0x5452",
    "ori $27, $27, 0x4150",       // "TRAP"
    "sw $27, 0x43c($26)",
    "addu $27, $0, $0",
    "1: addiu $27, $27, 1",
    "b 1b",
    "sw $27, 0x45c($26)",
    "heartbeat:",
    "addu $16, $0, $0",
    "2: addiu $16, $16, 1",
    "sw $16, 0x420($26)",
    "mfc0 $9, $9",
    "nop",
    "sw $9, 0x424($26)",
    "andi $10, $17, 1",
    "beq $10, $0, 3f",
    "nop",
    "lui $11, 0xb800",            // the SRAM through the default window of the unit
    "sw $16, 0x430($11)",
    "3: andi $10, $17, 2",
    "beq $10, $0, 4f",
    "nop",
    "lui $11, 0xa008",            // DRAM through the translated 2 MiB window
    "sw $16, 0($11)",
    "4: andi $10, $17, 4",
    "beq $10, $0, 2b",
    "nop",
    "lui $11, 0xa208",            // the same DRAM by its untranslated address
    "b 2b",
    "sw $16, 4($11)",
    ".set pop",
    ".popsection",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
