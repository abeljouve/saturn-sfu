//! Code that has to be assembly: the reset stub of the second core, its entry
//! and exception handler, the exception dispatcher shared by both cores, and
//! the leaf functions around the instructions under test.
//!
//! Every `mfc0` and load is followed by a `nop`, every `mtc0` by one or two:
//! nothing is assumed about the hazards of either core. Instructions beyond
//! the instruction set of the vendor firmware (`rfe`, the TLB operations,
//! `cache`, `ll`/`sc`, `wait`, the Lexra moves, and the faulting instructions
//! of the exception tests) live in `.isaprobe`.

use core::arch::global_asm;

// Reset stub of the second core. The first core copies it to the window that
// entry 7 of the address translation unit gives the reset vector of the second
// core (the on-chip SRAM, or one MiB of DRAM), with its parameter words. It is
// position independent apart from that window: k0 holds its base, 0xbfc00000.
// With Status.BEV set, the second core takes its exceptions at +0x100 (TLB
// miss) and +0x180 (everything else); both jump to the handler named by the
// parameter word +0x3e4, with the vector identifier in k1.
global_asm!(
    ".pushsection .text.c1stub,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl c1_stub",
    "c1_stub:",
    "lui $26, 0xbfc0",
    "mfc0 $8, $15",
    "nop",
    "mfc0 $9, $12",
    "nop",
    "mfc0 $10, $13",
    "nop",
    "mfc0 $11, $9",
    "nop",
    "lui $12, 0x1040", // Status: CU0, BEV, kernel mode, interrupts off
    "mtc0 $12, $12",
    "nop",
    "nop",
    "mtc0 $0, $13", // Cause: 0, which also starts Count
    "nop",
    "nop",
    "sw $8, 0x404($26)",
    "sw $9, 0x408($26)",
    "sw $10, 0x40c($26)",
    "sw $11, 0x410($26)",
    "lui $13, 0x534d",
    "ori $13, $13, 0x5030", // "SMP0"
    "sw $13, 0x400($26)",
    "lw $29, 0x3f0($26)",
    "lw $4, 0x3f4($26)",
    "lw $25, 0x3fc($26)",
    "nop",
    "jr $25",
    "nop",
    ".org 0x100, 0",
    "lui $26, 0xbfc0",
    "lw $26, 0x3e4($26)",
    "nop",
    "jr $26",
    "addiu $27, $0, 1",
    ".org 0x180, 0",
    "lui $26, 0xbfc0",
    "lw $26, 0x3e4($26)",
    "nop",
    "jr $26",
    "addiu $27, $0, 2",
    ".org 0x200, 0",
    ".globl c1_stub_end",
    "c1_stub_end:",
    ".set pop",
    ".popsection",
);

// Entry of the second core, run uncached from the image: invalidate both of
// its caches (their content is unknown after reset; a 0 to 1 transition of a
// CCTL bit starts the operation: bit 1 instructions, bit 0 data without write
// back), then the Rust program on the stack the stub gave.
//
// Exception dispatcher of the RAM vectors (Status.BEV clear), shared by the two
// cores: the trampolines at 0x80000000 put the vector identifier in k1 and jump
// here. The second core (PRId bits 25:16 not zero) goes to its handler; the
// first core goes to the handler of the payload runtime, after putting the
// second core back in reset when the exception is unexpected (no probe armed).
global_asm!(
    ".pushsection .text.smp,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl c1_start",
    "c1_start:",
    "mfc0 $8, $20",
    "nop",
    "ori $9, $8, 2",
    "xori $9, $9, 2",
    "mtc0 $9, $20",
    "nop",
    "nop",
    "ori $9, $9, 2",
    "mtc0 $9, $20",
    "nop",
    "nop",
    "ori $9, $9, 1",
    "xori $9, $9, 1",
    "mtc0 $9, $20",
    "nop",
    "nop",
    "ori $9, $9, 1",
    "mtc0 $9, $20",
    "nop",
    "nop",
    "jal core1_main",
    "nop",
    "1: b 1b",
    "nop",
    ".globl smp_dispatch",
    "smp_dispatch:",
    "mfc0 $26, $15",
    "nop",
    "srl $26, $26, 16",
    "andi $26, $26, 0x3ff",
    "bne $26, $0, 1f",
    "nop",
    "lui $26, %hi(__trap)",
    "lw $26, %lo(__trap)($26)",
    "nop",
    "bne $26, $0, 2f",
    "nop",
    "lui $26, 0xbc10",
    "lw $27, 0x28($26)",
    "nop",
    "lui $26, 0x0028",
    "or $27, $27, $26",
    "lui $26, 0xbc10",
    "sw $27, 0x28($26)",
    "2: j __trap_handler",
    "nop",
    "1: j c1_exc",
    "nop",
    // void cctl_pulse(u32 bits): clears, then sets the given CCTL bits.
    ".globl cctl_pulse",
    "cctl_pulse:",
    "mfc0 $8, $20",
    "nop",
    "or $9, $8, $4",
    "xor $9, $9, $4",
    "mtc0 $9, $20",
    "nop",
    "nop",
    "or $9, $9, $4",
    "mtc0 $9, $20",
    "nop",
    "nop",
    "jr $31",
    "nop",
    // u32 ret_600d(): a function the second core calls through KSEG0.
    ".globl ret_600d",
    "ret_600d:",
    "jr $31",
    "addiu $2, $0, 0x600d",
    ".set pop",
    ".popsection",
);

// Exception handler of the second core, entered with k1 = vector identifier.
// It logs Cause, EPC, BadVAddr, Status, ECAUSE, Count and ESTATUS in a ring of
// eight entries at EXC (0xa2101400) + 32, then:
// - interrupt: clears Status.IM and ESTATUS (the interrupt cannot come back
//   until the program enables it again) and returns to EPC;
// - other exception, with the mode word set: returns after the faulting
//   instruction (the tests never fault in a delay slot);
// - other exception, mode word zero: writes "PARK" and spins.
// It saves t0..t2 in the record; it touches no stack.
global_asm!(
    ".pushsection .isaprobe,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".set noat",
    ".globl c1_exc",
    "c1_exc:",
    "lui $26, 0xa210",
    "ori $26, $26, 0x1400",
    "sw $8, 12($26)",
    "sw $9, 16($26)",
    "sw $10, 20($26)",
    "mfc0 $10, $9",
    "nop",
    "lw $8, 0($26)",
    "nop",
    "addiu $8, $8, 1",
    "sw $8, 0($26)",
    "addiu $8, $8, -1",
    "andi $8, $8, 7",
    "sll $8, $8, 5",
    "addu $8, $8, $26",
    "sw $27, 32($8)",
    "mfc0 $9, $13",
    "nop",
    "sw $9, 36($8)",
    "mfc0 $9, $14",
    "nop",
    "sw $9, 40($8)",
    "mfc0 $9, $8",
    "nop",
    "sw $9, 44($8)",
    "mfc0 $9, $12",
    "nop",
    "sw $9, 48($8)",
    ".word 0x40690800", // mflxc0 $9, $1 (ECAUSE)
    "nop",
    "sw $9, 52($8)",
    "sw $10, 56($8)",
    ".word 0x40690000", // mflxc0 $9, $0 (ESTATUS)
    "nop",
    "sw $9, 60($8)",
    "sw $27, 28($26)",
    "mfc0 $9, $13",
    "nop",
    "andi $9, $9, 0x7c",
    "beq $9, $0, 2f",
    "nop",
    "lw $9, 4($26)",
    "nop",
    "beq $9, $0, 3f",
    "nop",
    "mfc0 $9, $14",
    "nop",
    "addiu $9, $9, 4",
    "b 4f",
    "sw $9, 24($26)",
    "2: mfc0 $9, $12",
    "nop",
    "lui $10, 0xffff",
    "ori $10, $10, 0x00ff",
    "and $9, $9, $10",
    "mtc0 $9, $12",
    "nop",
    "nop",
    ".word 0x40e00000", // mtlxc0 $0, $0 (ESTATUS = 0)
    "nop",
    "mfc0 $9, $14",
    "nop",
    // Interrupted at a `wait`: return after it.
    "lw $10, 0($9)",
    "lui $8, 0x4200",
    "ori $8, $8, 0x20",
    "bne $10, $8, 5f",
    "nop",
    "addiu $9, $9, 4",
    "5: sw $9, 24($26)",
    "4: lw $8, 12($26)",
    "lw $9, 16($26)",
    "lw $10, 20($26)",
    "lw $26, 24($26)",
    "nop",
    "jr $26",
    ".word 0x42000010", // rfe
    "3: lui $9, 0x5041",
    "ori $9, $9, 0x524b", // "PARK"
    "sw $9, 8($26)",
    "5: b 5b",
    "nop",
    // Table of the Lexra vectored interrupts (INTVEC): line n enters at
    // INTVEC + 8 * n and reaches the handler with k1 = 0x10 + n.
    ".balign 64, 0",
    ".globl c1_vtab",
    "c1_vtab:",
    ".irp n,0,1,2,3,4,5,6,7",
    "j c1_exc",
    "addiu $27, $0, 0x10 + \\n",
    ".endr",
    // Lexra coprocessor 0: ESTATUS ($0), ECAUSE ($1), INTVEC ($2).
    ".globl lx_estatus",
    "lx_estatus: .word 0x40620000",
    "nop",
    "jr $31",
    "nop",
    ".globl lx_ecause",
    "lx_ecause: .word 0x40620800",
    "nop",
    "jr $31",
    "nop",
    ".globl lx_intvec",
    "lx_intvec: .word 0x40621000",
    "nop",
    "jr $31",
    "nop",
    ".globl lx_set_estatus",
    "lx_set_estatus: .word 0x40e40000",
    "nop",
    "jr $31",
    "nop",
    ".globl lx_set_intvec",
    "lx_set_intvec: .word 0x40e41000",
    "nop",
    "jr $31",
    "nop",
    // TLB: tlb_read(i) -> EntryHi (EntryLo left in the register);
    // tlb_write(i, hi, lo); tlb_probe(hi) -> Index.
    // One load or store with nothing in its delay slot: the accesses of the
    // cache tests, which may go through the TLB.
    ".globl mload",
    "mload:",
    "lw $2, 0($4)",
    "jr $31",
    "nop",
    ".globl mstore",
    "mstore:",
    "sw $5, 0($4)",
    "jr $31",
    "nop",
    ".globl tlb_read",
    "tlb_read:",
    "sll $8, $4, 8",
    "mtc0 $8, $0",
    "nop",
    "nop",
    ".word 0x42000001", // tlbr
    "nop",
    "nop",
    "mfc0 $2, $10",
    "nop",
    "jr $31",
    "nop",
    ".globl tlb_write",
    "tlb_write:",
    "sll $8, $4, 8",
    "mtc0 $8, $0",
    "nop",
    "mtc0 $5, $10",
    "nop",
    "mtc0 $6, $2",
    "nop",
    "nop",
    ".word 0x42000002", // tlbwi
    "nop",
    "nop",
    "jr $31",
    "nop",
    ".globl tlb_probe",
    "tlb_probe:",
    "mtc0 $4, $10",
    "nop",
    "nop",
    ".word 0x42000008", // tlbp
    "nop",
    "nop",
    "mfc0 $2, $0",
    "nop",
    "jr $31",
    "nop",
    // Load-linked and store-conditional.
    ".globl ll_load",
    "ll_load:",
    "ll $2, 0($4)",
    "nop",
    "jr $31",
    "nop",
    ".globl sc_store",
    "sc_store:",
    "sc $5, 0($4)",
    "nop",
    "jr $31",
    "addu $2, $5, $0",
    // u32 llsc_loop(addr, n): n atomic increments, returns the failed sc count.
    ".balign 32, 0",
    ".globl llsc_loop",
    "llsc_loop:",
    "addu $2, $0, $0",
    "beq $5, $0, 3f",
    "nop",
    "1: ll $8, 0($4)",
    "nop",
    "addiu $8, $8, 1",
    "sc $8, 0($4)",
    "beq $8, $0, 2f",
    "nop",
    "addiu $5, $5, -1",
    "bne $5, $0, 1b",
    "nop",
    "3: jr $31",
    "nop",
    // A failed sc; past 0x100000 failures, give up.
    "2: addiu $2, $2, 1",
    "lui $9, 0x10",
    "sltu $9, $2, $9",
    "bne $9, $0, 1b",
    "nop",
    "jr $31",
    "nop",
    // Hit cache operations on the line of a0.
    ".globl cache_inv_i",
    "cache_inv_i: .word 0xbc900000", // cache 0x10, 0($4)
    "nop",
    "jr $31",
    "nop",
    ".globl cache_inv_d",
    "cache_inv_d: .word 0xbc910000", // cache 0x11, 0($4)
    "nop",
    "jr $31",
    "nop",
    ".globl cache_wbinv_d",
    "cache_wbinv_d: .word 0xbc950000", // cache 0x15, 0($4)
    "nop",
    "jr $31",
    "nop",
    // wait, then return.
    ".globl cpu_wait",
    "cpu_wait: .word 0x42000020",
    "nop",
    "jr $31",
    "nop",
    // Faulting instructions of the exception tests, each at a label `*_at`,
    // never in a delay slot. The handler resumes after it.
    ".globl x_break",
    "x_break: nop",
    ".globl x_break_at",
    "x_break_at: break",
    "nop",
    "jr $31",
    "nop",
    ".globl x_syscall",
    "x_syscall: nop",
    ".globl x_syscall_at",
    "x_syscall_at: syscall",
    "nop",
    "jr $31",
    "nop",
    ".globl x_adel",
    "x_adel: addiu $2, $0, 0x7777",
    ".globl x_adel_at",
    "x_adel_at: lw $2, 1($4)",
    "nop",
    "jr $31",
    "nop",
    ".globl x_ri",
    "x_ri: nop",
    ".globl x_ri_at",
    "x_ri_at: .word 0x70851002", // mul $2, $4, $5
    "nop",
    "jr $31",
    "nop",
    ".globl x_cpu",
    "x_cpu: nop",
    ".globl x_cpu_at",
    "x_cpu_at: .word 0x4442f800", // cfc1 $2, $31
    "nop",
    "jr $31",
    "nop",
    ".globl x_load",
    "x_load: addiu $2, $0, 0x7777",
    ".globl x_load_at",
    "x_load_at: lw $2, 0($4)",
    "nop",
    "jr $31",
    "nop",
    ".globl x_store",
    "x_store: nop",
    ".globl x_store_at",
    "x_store_at: sw $5, 0($4)",
    "nop",
    "jr $31",
    "nop",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    pub fn c1_stub();
    pub fn c1_stub_end();
    pub fn c1_start();
    pub fn c1_exc();
    pub fn c1_vtab();
    pub fn smp_dispatch();
    pub fn cctl_pulse(bits: u32);
    pub fn ret_600d() -> u32;
    pub fn lx_estatus() -> u32;
    pub fn lx_ecause() -> u32;
    pub fn lx_intvec() -> u32;
    pub fn lx_set_estatus(v: u32);
    pub fn lx_set_intvec(v: u32);
    pub fn mload(a: u32) -> u32;
    pub fn mstore(a: u32, v: u32);
    pub fn tlb_read(i: u32) -> u32;
    pub fn tlb_write(i: u32, hi: u32, lo: u32);
    pub fn tlb_probe(hi: u32) -> u32;
    pub fn ll_load(a: u32) -> u32;
    pub fn sc_store(a: u32, v: u32) -> u32;
    pub fn llsc_loop(a: u32, n: u32) -> u32;
    pub fn cache_inv_i(a: u32);
    pub fn cache_inv_d(a: u32);
    pub fn cache_wbinv_d(a: u32);
    pub fn cpu_wait();
    pub fn x_break();
    pub fn x_break_at();
    pub fn x_syscall();
    pub fn x_syscall_at();
    pub fn x_adel(a: u32) -> u32;
    pub fn x_adel_at();
    pub fn x_ri();
    pub fn x_ri_at();
    pub fn x_cpu();
    pub fn x_cpu_at();
    pub fn x_load(a: u32) -> u32;
    pub fn x_load_at();
    pub fn x_store(a: u32, v: u32);
    pub fn x_store_at();
}

/// Address of a function, as a word.
pub fn addr(f: unsafe extern "C" fn()) -> u32 {
    f as usize as u32
}

/// Coprocessor 0 moves, register number as a literal.
macro_rules! cp0_rw {
    ($get:ident, $set:ident, $r:literal) => {
        #[inline(always)]
        pub fn $get() -> u32 {
            let v: u32;
            unsafe {
                core::arch::asm!(".set push", ".set noreorder", ".set noat", concat!("mfc0 {0}, $", $r), "nop",
                     ".set pop", out(reg) v, options(nomem, nostack))
            };
            v
        }

        #[inline(always)]
        #[allow(dead_code)]
        pub fn $set(v: u32) {
            unsafe {
                core::arch::asm!(".set push", ".set noreorder", ".set noat", concat!("mtc0 {0}, $", $r), "nop", "nop",
                     ".set pop", in(reg) v, options(nostack))
            };
        }
    };
}

cp0_rw!(index, set_index, "0");
cp0_rw!(random, set_random, "1");
cp0_rw!(entrylo, set_entrylo, "2");
cp0_rw!(context, set_context, "4");
cp0_rw!(badvaddr, set_badvaddr, "8");
cp0_rw!(count, set_count, "9");
cp0_rw!(entryhi, set_entryhi, "10");
cp0_rw!(compare, set_compare, "11");
cp0_rw!(status, set_status, "12");
cp0_rw!(cause, set_cause, "13");
cp0_rw!(epc, set_epc, "14");
cp0_rw!(prid, set_prid, "15");
cp0_rw!(config, set_config, "16");
cp0_rw!(cctl, set_cctl, "20");
