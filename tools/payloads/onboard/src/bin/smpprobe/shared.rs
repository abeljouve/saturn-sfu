//! Addresses and the layout of the memory shared by the two cores.
//!
//! Everything both cores touch is reached through KSEG1 (uncached), except
//! the lines of the cache and atomics tests, which are named as such.

/// GLOBAL block (SoC control) through KSEG1.
pub const GLOBAL: u32 = 0xbc10_0000;
pub const BLOCK_RESET: u32 = GLOBAL + 0x28;
/// Bits 19 and 21: each one holds the second core in reset.
pub const CORE1_RESET: u32 = (1 << 19) | (1 << 21);
/// Bit 24: reset of the address translation unit of the second core.
pub const ATU1_RESET: u32 = 1 << 24;
pub const STRAP: u32 = GLOBAL + 0x34;
pub const TAROKO_STATE: u32 = GLOBAL + 0x6c;
/// Address translation unit of the second core: command, compare, mask, output.
pub const ATU1: u32 = GLOBAL + 0x1200;
pub const ATU_CMP: u32 = ATU1 + 4;
pub const ATU_MASK: u32 = ATU1 + 8;
pub const ATU_OUT: u32 = ATU1 + 0xc;
/// Bus attributes of an entry: AXI configuration (protection, cache and
/// quality-of-service overrides and their enables), then the AXI user words of
/// reads and writes (shareability domain in bits 7:6, snoop type in 13:10).
pub const ATU_ATTR: u32 = 0x10;
pub const ATU_ARUSER: u32 = 0x14;
pub const ATU_AWUSER: u32 = 0x18;
/// Address translation unit of the first core, same layout.
pub const ATU0: u32 = GLOBAL + 0x1100;
/// `attr=`, `aru=`, `awu=`: entry of each unit given an identity window over the scratch DRAM
/// (128 KiB from `SCR_PHYS`) with the attributes of the option.
pub const ACE_ENTRY0: u32 = 5;
pub const ACE_ENTRY1: u32 = 6;
pub const ACE_WINDOW: [u32; 3] = [SCR_PHYS >> 16, 0xfffe, SCR_PHYS >> 16];

/// Interrupt aggregators and software interrupt registers of GLOBAL (published
/// register names; `_0` serves the first core, `_1` the second).
pub const SYSTEM_INT0: u32 = GLOBAL + 0x70;
pub const SW_INT0: u32 = GLOBAL + 0x78;
pub const IPC_SOFT0: u32 = GLOBAL + 0x7c;
pub const IPC_SOFT_EN0: u32 = GLOBAL + 0x80;
pub const SYSTEM_INT1: u32 = GLOBAL + 0xa4;
pub const SW_INT1: u32 = GLOBAL + 0xac;
pub const IPC_SOFT1: u32 = GLOBAL + 0xb0;
pub const IPC_SOFT_EN1: u32 = GLOBAL + 0xb4;
pub const TAROKO_INT: u32 = GLOBAL + 0xd8;
pub const TAROKO_INTEN: u32 = GLOBAL + 0xdc;
pub const SW_EXT0: u32 = GLOBAL + 0x1c4;
pub const SW_EXT1: u32 = GLOBAL + 0x1c8;

/// Hardware semaphores, one word each.
pub const SEM: u32 = 0xbc11_0000;
pub const SEM_COUNT: u32 = 48;
pub const SEM_RELEASE: u32 = 0xffff_ffff;
/// Mailbox of the vendor inter-processor channel. The first core is "CPU 1" of
/// the vendor numbering, the second core "CPU 2". A sender writes the bit of the
/// destination into its own doorbell: 0x10 for CPU 1, 0x20 for CPU 2.
pub const IPC: u32 = 0xbc11_00c8;
pub const IPC0_BELL: u32 = IPC + 0x30;
pub const IPC0_STAT: u32 = IPC + 0x34;
pub const IPC0_EN: u32 = IPC + 0x38;
pub const IPC1_BELL: u32 = IPC + 0x3c;
pub const IPC1_STAT: u32 = IPC + 0x40;
pub const IPC1_EN: u32 = IPC + 0x44;
pub const IPC_TO_CORE0: u32 = 0x10;
pub const IPC_TO_CORE1: u32 = 0x20;
pub const IPC_ENABLE: u32 = 0x3f;

/// Peripheral block: software interrupt and the aggregator pair of each core.
pub const PER_SWI: u32 = 0xb222_4018;
pub const PER_ICTL0: u32 = 0xb222_4004;
pub const PER_ICTL1: u32 = 0xb222_400c;

/// On-chip SRAM: the reset vector of the second core is translated there.
pub const SRAM: u32 = 0xb800_0000;
/// Bytes of the SRAM the program writes (stub, parameters, report), saved and
/// restored.
pub const SRAM_SPAN: u32 = 0x500;
/// Window of entry 7 of the unit, as the second core sees it.
pub const RESET_VECTOR: u32 = 0xbfc0_0000;
/// Parameter words of the stub, as offsets from its base.
pub const P_HANDLER: u32 = 0x3e4;
pub const P_SP: u32 = 0x3f0;
pub const P_ARG: u32 = 0x3f4;
pub const P_ENTRY: u32 = 0x3fc;
/// Report of the stub: marker, PRId, Status, Cause, Count found at reset.
pub const P_REPORT: u32 = 0x400;
pub const STUB_MAGIC: u32 = 0x534d_5030; // "SMP0"

/// Scratch DRAM of the program, physical 0x02100000 to 0x0211ffff, inside the
/// scratch MiB of the payloads and outside the load slots.
pub const SCR_PHYS: u32 = 0x0210_0000;
pub const SCR_SIZE: u32 = 0x2_0000;
pub const SCR: u32 = 0xa000_0000 | SCR_PHYS;
/// Copy of the stub when the reset vector is sent to the DRAM (`vec=ddr`):
/// entry 7 then maps 0x1fc00000 to this MiB.
pub const DDR_VECTOR: u32 = SCR;
pub const MB: u32 = SCR + 0x1000;
/// Exception record of the second core; offsets used by its handler.
pub const EXC: u32 = SCR + 0x1400;
/// Address lists and values of the view test.
pub const LIST: u32 = SCR + 0x2000;
pub const LIST_OUT: u32 = SCR + 0x2400;
pub const LIST_MAX: u32 = 0x100;
/// Words of the write, atomics and semaphore tests (uncached).
pub const WORDS: u32 = SCR + 0x3000;
/// Stack of the second core, growing down from the top of the first 64 KiB.
pub const STACK1_TOP: u32 = SCR + 0x1_0000 - 32;
/// Lines of the cache tests, KSEG0 view, one per 64 bytes.
pub const LINES: u32 = 0x8000_0000 | (SCR_PHYS + 0x1_0000);
/// Code written by the first core and run cached by the second.
pub const CODE: u32 = 0x8000_0000 | (SCR_PHYS + 0x1_1000);
/// Two pages mapped through the TLB in the TLB test.
pub const PAGE_A: u32 = SCR_PHYS + 0x1_2000;
pub const PAGE_B: u32 = SCR_PHYS + 0x1_3000;

/// Mailbox words (index of 32-bit words from `MB`).
pub const MB_MAGIC: u32 = 0;
pub const MB_CMD: u32 = 1;
pub const MB_ARG: u32 = 2; // 2..5
pub const MB_ACK: u32 = 6;
pub const MB_PHASE: u32 = 7;
pub const MB_ERR: u32 = 8;
/// DRAM words the second core may write besides the scratch area (`at`).
pub const MB_AT: u32 = 9;
/// What the second core found when it reached its program.
pub const MB_BOOT: u32 = 10; // 10..21
pub const MB_FLAG: u32 = 24; // 24..31: handshakes
pub const MB_R: u32 = 32; // 32..95: results
pub const MB_RN: u32 = 64;
pub const CORE1_MAGIC: u32 = 0x534d_5031; // "SMP1"

/// Offsets in the exception record.
pub const X_COUNT: u32 = 0;
pub const X_MODE: u32 = 4;
pub const X_PARK: u32 = 8;
pub const X_LOG: u32 = 32;
pub const X_ENTRIES: u32 = 8;
pub const PARK_MAGIC: u32 = 0x5041_524b; // "PARK"
/// Words of a log entry.
pub const E_VECTOR: u32 = 0;
pub const E_CAUSE: u32 = 1;
pub const E_EPC: u32 = 2;
pub const E_BADVADDR: u32 = 3;
pub const E_STATUS: u32 = 4;
pub const E_ECAUSE: u32 = 5;
pub const E_COUNT: u32 = 6;
pub const E_ESTATUS: u32 = 7;

/// Vector identifiers recorded by the handler of the second core.
pub const V_BEV_UTLB: u32 = 1;
pub const V_BEV_GEN: u32 = 2;
pub const V_RAM_UTLB: u32 = 3;
pub const V_RAM_GEN: u32 = 4;
pub const V_LEXRA: u32 = 0x10; // + line

/// Commands of the second core.
pub const C_HELLO: u32 = 1;
pub const C_COUNT: u32 = 2;
pub const C_CACHED: u32 = 3;
pub const C_READ: u32 = 4;
pub const C_WRITE: u32 = 5;
pub const C_EXC: u32 = 6;
pub const C_BEV: u32 = 7;
pub const C_TLB: u32 = 8;
pub const C_TIMER: u32 = 9;
pub const C_SNAP: u32 = 10;
pub const C_IRQ_WAIT: u32 = 11;
pub const C_RING: u32 = 12;
pub const C_ECHO: u32 = 13;
pub const C_SEM: u32 = 14;
pub const C_SEMLOOP: u32 = 15;
pub const C_LLSC: u32 = 16;
pub const C_LL: u32 = 17;
pub const C_SC: u32 = 18;
pub const C_CACHE: u32 = 19;
pub const C_SETCOUNT: u32 = 20;

/// Sub-operations of `C_TLB`.
pub const T_SCAN: u32 = 0;
pub const T_FLUSH: u32 = 1;
pub const T_WRITE: u32 = 2;
pub const T_READ: u32 = 3;
pub const T_PROBE: u32 = 4;
pub const T_LOAD: u32 = 5;
pub const T_STORE: u32 = 6;
pub const T_ASID: u32 = 7;
pub const T_CONTEXT: u32 = 8;

/// Sub-operations of `C_TIMER`.
pub const TM_ARM: u32 = 0;
pub const TM_ACK: u32 = 1;
pub const TM_IRQ: u32 = 2;
pub const TM_WAIT: u32 = 3;

/// Sub-operations of `C_CACHE`.
pub const K_LOAD: u32 = 0;
pub const K_STORE: u32 = 1;
pub const K_INV_D: u32 = 2;
pub const K_WBINV_D: u32 = 3;
pub const K_CCTL_WBINV_D: u32 = 4;
pub const K_CALL: u32 = 5;
pub const K_INV_I: u32 = 6;
pub const K_CCTL_INV_I: u32 = 7;
pub const K_LL: u32 = 8;

/// Error codes left by the second core in `MB_ERR`.
pub const E_OK: u32 = 0;
pub const E_REFUSED: u32 = 0xe001;
pub const E_TIMEOUT: u32 = 0xe002;
pub const E_ARGS: u32 = 0xe003;

/// Exception test identifiers (`C_EXC`).
pub const X_BREAK: u32 = 0;
pub const X_SYSCALL: u32 = 1;
pub const X_ADEL: u32 = 2;
pub const X_RI: u32 = 3;
pub const X_CPU: u32 = 4;
pub const X_TLBL: u32 = 5;
pub const X_BREAK_IE: u32 = 6;

/// Count rate assumed for time-outs (both cores, measured).
pub const HZ: u32 = 666_666_667;
pub const TICKS_PER_MS: u32 = HZ / 1000;

pub const fn uncached(a: u32) -> u32 {
    (a & 0x1fff_ffff) | 0xa000_0000
}

pub const fn cached(a: u32) -> u32 {
    (a & 0x1fff_ffff) | 0x8000_0000
}

/// True for the scratch area of the program, through KSEG0 or KSEG1.
pub fn in_scratch(a: u32) -> bool {
    let p = a & 0x1fff_ffff;
    ((a >= 0x8000_0000 && a < 0xc000_0000) && (SCR_PHYS..SCR_PHYS + SCR_SIZE).contains(&p))
        || (COH_VA..COH_VA + 0x1000).contains(&a)
}

/// `cohere`: a page of the scratch DRAM mapped through entry 63 of each
/// core's TLB at the same address, with the cache attribute of the option.
pub const COH_VA: u32 = 0x7e00_0000;
pub const COH_PHYS: u32 = SCR_PHYS + 0x1_4000;

/// DRAM words a write test may use besides the scratch area (`at=`).
pub const AT_MIN: u32 = 0x0220_0000;
pub const AT_MAX: u32 = 0x0e00_0000;
pub const AT_DEFAULT: u32 = 0x0600_0000;
