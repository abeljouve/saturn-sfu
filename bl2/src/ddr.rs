//! DDR3 of this board: one Nanya NT5CB128M16JR-FL (2 Gbit, x16) on a 16-bit
//! bus at 800 MHz, behind the rxi310 controller and its PHY at 0x1c108000.
//!
//! The order, the values and the delays below describe what the vendor
//! second stage does on this board, read from its register accesses. The
//! controller and PHY registers have names from the public register header
//! of the CA8271; many bit fields are not documented, only their values.
//!
//! The vendor stage trains the interface at every start (write levelling,
//! read DQS delay, write data delay, DQS gating). On this board the training
//! always ends within one step of the same settings; this stage writes those
//! settings directly and checks them with the built-in self-test (BIST) of
//! the controller, with two data patterns. The impedance calibrations (RZQ,
//! ZQ) are done by the hardware and are run as the vendor stage runs them.

use crate::console::println;
use crate::mmio::{read32, reg, write32};
use crate::rt::{count, udelay, us_since};

const GLOBAL: u32 = reg(0x1c10_0000);
const BLOCK_RESET: u32 = GLOBAL + 0x28;
const BLOCK_RESET_SDRAM: u32 = 1 << 4;
const GPIO_MUX_0: u32 = GLOBAL + 0x58;
const GPIO_MUX_3: u32 = GLOBAL + 0x64;
const PIN_MUX: u32 = GLOBAL + 0x50;
const CPLLDIV2: u32 = reg(0x1c10_9014);
const GPIO0_CFG: u32 = reg(0x1222_4280);
const GPIO0_OUT: u32 = reg(0x1222_4284);

const PHY: u32 = reg(0x1c10_8000);
const CRT_CTL: u32 = PHY;
const PLL_CTL0: u32 = PHY + 0x004;
const PLL_CTL1: u32 = PHY + 0x008;
const PLL_PI0: u32 = PHY + 0x010;
const PLL_PI1: u32 = PHY + 0x014;
const PLL_CTL3: u32 = PHY + 0x018;
const SSC0: u32 = PHY + 0x01c;
const SSC1: u32 = PHY + 0x020;
const SSC2: u32 = PHY + 0x024;
const SSC3: u32 = PHY + 0x028;
const DCC_CMD: u32 = PHY + 0x030;
/// `DCC_DQS_0..3`, `DCC_DQ_0..3`, `DCC_CK_0..1`.
const DCC_FIRST: u32 = PHY + 0x034;
const DCC_LAST: u32 = PHY + 0x058;
const AFIFO_STR_0: u32 = PHY + 0x080;
const TX_FIFO_RST: u32 = PHY + 0x08c;
const PLL_CTL4: u32 = PHY + 0x09c;
const DCC_CS: u32 = PHY + 0x0a4;
const CRT_0AC: u32 = PHY + 0x0ac;
const PAD_CTRL_PROG: u32 = PHY + 0x21c;
const PAD_ZCTRL_STATUS: u32 = PHY + 0x220;
const READ_CTRL_0_0: u32 = PHY + 0x244;
const READ_CTRL_0_1: u32 = PHY + 0x248;
const READ_CTRL_1: u32 = PHY + 0x254;
/// `DQS_IN_DLY_{0,1,2,3}_{0,1}`: read DQS delay of each data bit, one byte
/// per bit, rising edge (0, 1) then falling edge (2, 3).
const DQS_IN_DLY: [u32; 8] = [0x28c, 0x290, 0x29c, 0x2a0, 0x2ac, 0x2b0, 0x2bc, 0x2c0];
/// Read DQS delay of the data bus inversion lines.
const DQS_IN_DLY_DBI: [u32; 4] = [0x44c, 0x450, 0x45c, 0x460];
const PAD_CTRL_ZPROG: u32 = PHY + 0x2cc;
const DQ_OCD_SEL: u32 = PHY + 0x2d4;
const DQS_OCD_SEL: u32 = PHY + 0x2f0;
const ADR_OCD_SEL: u32 = PHY + 0x2f4;
const CK_OCD_SEL: u32 = PHY + 0x2f8;
const PAD_BUS_0: u32 = PHY + 0x2fc;
const PAD_BUS_1: u32 = PHY + 0x300;
const DPI_CTRL_0: u32 = PHY + 0x318;
const DPI_CTRL_1: u32 = PHY + 0x31c;
const DPI_CTRL_2: u32 = PHY + 0x46c;
const PAD_RZCTRL_STATUS: u32 = PHY + 0x388;
const VALID_WIN_PH: u32 = PHY + 0x390;
const VALID_WIN_DET: u32 = PHY + 0x39c;
const READ_CTRL_6_0: u32 = PHY + 0x4c0;
const READ_CTRL_6_1: u32 = PHY + 0x4c4;
const PAD_OE_CTL_EX: u32 = PHY + 0x528;
const READ_CTRL_2_0: u32 = PHY + 0x52c;
const READ_CTRL_2_1: u32 = PHY + 0x530;
/// ZQ calibration target of the current set (no name in the header).
const ZQ_TARGET: u32 = PHY + 0x598;
/// Output and termination selections without a name in the header.
const OCD_5C0: u32 = PHY + 0x5c0;
const OCD_5C8: u32 = PHY + 0x5c8;
const OCD_5D0: u32 = PHY + 0x5d0;
const OCD_5D8: u32 = PHY + 0x5d8;

const PCTL_CCR: u32 = PHY + 0x600;
const PCTL_DCR: u32 = PHY + 0x604;
const PCTL_IOCR: u32 = PHY + 0x608;
const PCTL_CSR: u32 = PHY + 0x60c;
const PCTL_DRR: u32 = PHY + 0x610;
const PCTL_TPR0: u32 = PHY + 0x614;
const PCTL_TPR1: u32 = PHY + 0x618;
const PCTL_TPR2: u32 = PHY + 0x61c;
const PCTL_MRINFO: u32 = PHY + 0x630;
const PCTL_MR0: u32 = PHY + 0x634;
const PCTL_MR1: u32 = PHY + 0x638;
const PCTL_MR2: u32 = PHY + 0x63c;
const PCTL_BCR: u32 = PHY + 0x6d0;
const PCTL_BST: u32 = PHY + 0x6dc;
const PHY_INIT_CNTL: u32 = PHY + 0x704;
const PHY_STAT: u32 = PHY + 0x70c;
const BSTC_MEM_ACCESS: u32 = PHY + 0x714;
const BSTC_MEM_DATA: u32 = PHY + 0x718;
const SCH_CTRL: u32 = PHY + 0x864;

const CCR_INIT: u32 = 1 << 0;
const CCR_BIST: u32 = 1 << 2;

/// Settings that the training of the vendor stage reaches on this board in
/// most starts (86 of 109 boot logs; the others differ by one step).
const PI0_TRAINED: u32 = 0x0202_0c00;
const PI1_TRAINED: u32 = 0x0004_0a0a;
const DQS_IN_DLY_TRAINED: u32 = 0x0f0f_0f0f;
const READ_CTRL_0_TRAINED: u32 = 0x0800_0002;

/// 256 MiB: refresh period and tRFC, then the scheduler with 14 row bits.
const DRR_256M: u32 = 0x010b_e040;
const SCH_CTRL_256M: u32 = 0x01b3_4010;
pub const SIZE: u32 = 256 << 20;

/// Words left in the DDR for the vendor U-Boot and kernel driver (physical
/// 0x01111000): read DQS delay, bytes on the bus, DDR generation, size in
/// MiB, clock in MHz. Neither the U-Boot nor the kernel of this tree reads
/// them; they are written for compatibility.
const INFO: u32 = 0xa111_1000;

/// BIST patterns, 20 words each, written to the write-data and the
/// expected-data regions of the BIST memory.
const PATTERN_A: [u32; 3] = [0xc3a5_3c5a, 0x3c5a_c3a5, 0xc3a5_3c5a];
const PATTERN_B: [u32; 3] = [0xf0f0_f0f0, 0x0f0f_0f0f, 0xf0f0_f0f0];
const BIST_WD: u32 = 0x3800;
const BIST_RG: u32 = 0xc000;

fn rmw(a: u32, clear: u32, set: u32) {
    write32(a, (read32(a) & !clear) | set);
}

/// Polls `a` until `(value & mask) == want`, every `step_us`, at most
/// `limit_us`.
fn poll(a: u32, mask: u32, want: u32, step_us: u32, limit_us: u32) -> Result<u32, &'static str> {
    let start = count();
    loop {
        let v = read32(a);
        if v & mask == want {
            return Ok(v);
        }
        if us_since(start) > limit_us {
            return Err("timeout");
        }
        if step_us != 0 {
            udelay(step_us);
        }
    }
}

fn wait(a: u32, mask: u32, want: u32, what: &'static str) -> Result<u32, &'static str> {
    poll(a, mask, want, 0, 100_000).map_err(|_| {
        println!(
            "DDR: {} timeout, register {:#010x} = {:#010x} (mask {:#x}, waiting for {:#x})",
            what,
            a & 0x1fff_ffff,
            read32(a),
            mask,
            want
        );
        what
    })
}

/// Controller registers that tell where the DDR setup stands.
fn dump_controller() {
    println!(
        "DDR: CCR {:#010x} CSR {:#010x} BCR {:#010x} BST {:#010x} DRR {:#010x} PHY_STAT {:#010x}",
        read32(PCTL_CCR),
        read32(PCTL_CSR),
        read32(PCTL_BCR),
        read32(PCTL_BST),
        read32(PCTL_DRR),
        read32(PHY_STAT)
    );
}

/// GPIO3 high, as the vendor stage does under "Reduce Power for SFU".
fn board_pins() {
    write32(GPIO_MUX_3, 2);
    rmw(GPIO0_CFG, 0, 1 << 3);
    rmw(GPIO0_OUT, 0, 1 << 3);
    rmw(GPIO_MUX_0, 0, 1 << 3);
    write32(PIN_MUX, 0x0200_0004);
}

fn reset_controller() {
    rmw(BLOCK_RESET, 0, BLOCK_RESET_SDRAM);
    udelay(1);
    rmw(BLOCK_RESET, BLOCK_RESET_SDRAM, 0);
    write32(PHY_INIT_CNTL, 0x10);
    write32(PHY_INIT_CNTL, 0x1c);
    rmw(PHY_INIT_CNTL, 0, 0x02);
    udelay(1);
    // DDR3: column size 0, row size 0 until the size is set, bank swap 3.
    rmw(SCH_CTRL, 0x004c_0074, 0x0003_0000);
}

/// Restarts the PLL outputs (vendor order).
fn pll_kick() {
    write32(PLL_CTL0, 0);
    write32(PLL_CTL1, (read32(PLL_CTL1) & 0xffff) | 0x30a0_0000);
    write32(PLL_CTL0, 0x77);
    write32(PLL_CTL1, 0xb0a3_0000);
}

fn pll_crt() -> Result<(), &'static str> {
    write32(PLL_CTL3, 0x0550_5545);
    rmw(TX_FIFO_RST, 0, 1);
    write32(CRT_0AC, 0x8000_0000);
    rmw(SSC0, 0x2, 0x1);
    rmw(SSC1, 0x0007_f226, 0xfff8_0dd9);
    write32(SSC2, 0);
    write32(SSC3, 0x0028_1d1c);
    // Clock and DQS phases, then DQ phases: the trained values.
    write32(PLL_PI0, PI0_TRAINED);
    udelay(1);
    rmw(PLL_CTL1, 0x2, 0);
    write32(PLL_PI1, PI1_TRAINED);
    udelay(1);
    write32(PLL_CTL4, 0x1010_015f);
    // Duty cycle correction: every DCC register takes the reset value of
    // DCC_CMD with bit 28 cleared (0x03052800 on this board), not zero.
    let dcc = read32(DCC_CMD) & !0x1000_0000;
    write32(DCC_CMD, dcc);
    write32(DCC_CS, dcc);
    write32(DCC_CMD, dcc);
    let mut a = DCC_FIRST;
    while a <= DCC_LAST {
        write32(a, dcc);
        a += 4;
    }
    write32(CRT_CTL, 0x41c0_0021);
    write32(AFIFO_STR_0, 0x2222_2222);
    rmw(TX_FIFO_RST, 0, 0x6);
    rmw(TX_FIFO_RST, 0, 0xf);
    rmw(SSC3, 0, 1 << 26);
    write32(SSC3, 0x0028_1d1c);
    udelay(1);
    poll(PHY_STAT, 1, 1, 100, 100_000).map_err(|_| "PLL not stable")?;
    pll_kick();
    rmw(DPI_CTRL_0, 0x4008_0080, 0x0000_8042);
    Ok(())
}

/// RZQ calibration of the 480 ohm reference. The hardware returns a code in
/// bits 5:1 of the status, accepted between 1 and 0x18.
fn rzq() -> Result<u32, &'static str> {
    for _ in 0..3 {
        write32(PAD_BUS_0, 0x5dd8_0000);
        write32(PAD_CTRL_PROG, 0x0c00_0000);
        write32(DPI_CTRL_1, 0xf);
        udelay(200_000);
        rmw(PAD_CTRL_PROG, 0, 1 << 16);
        let s = wait(PAD_RZCTRL_STATUS, 1, 1, "RZQ calibration")?;
        rmw(PAD_CTRL_PROG, 1 << 16, 0);
        let code = (s >> 1) & 0x1f;
        if (1..=0x18).contains(&code) {
            return Ok(code);
        }
    }
    Err("RZQ code out of range")
}

/// ZQ calibration of the four sets of output and termination impedances.
fn zq() -> Result<[u32; 4], &'static str> {
    const TARGETS: [u32; 4] = [0x0028_763b, 0x0028_6c36, 0x0014_763b, 0x0014_6c36];
    let mut status = [0u32; 4];
    for (set, target) in TARGETS.iter().enumerate() {
        let prog = (set as u32) << 28 | 0x0c00_0000;
        let mut tries = 0;
        loop {
            write32(PAD_CTRL_PROG, prog);
            write32(PAD_BUS_0, 0x5d18_0000);
            write32(PAD_CTRL_ZPROG, 0x00d0_d0d0);
            write32(DPI_CTRL_1, 0xf);
            write32(ZQ_TARGET, *target);
            if set == 0 && tries == 0 {
                udelay(40_000);
            }
            rmw(PAD_CTRL_PROG, 0, 1 << 24);
            let s = wait(PAD_ZCTRL_STATUS, 1 << 31, 1 << 31, "ZQ calibration")?;
            rmw(PAD_CTRL_PROG, 1 << 24, 0);
            status[set] = s;
            // Bits 24:21 report a calibration error (inferred from the
            // messages of the vendor stage); it then calibrates again.
            tries += 1;
            if s & 0x01e0_0000 == 0 || tries == 3 {
                break;
            }
        }
    }
    write32(PAD_BUS_1, 0x40);
    Ok(status)
}

fn pads() {
    write32(OCD_5C8, 0x0022_0022);
    write32(OCD_5D0, 0x2200_2200);
    write32(OCD_5D8, 0x2222_2222);
    write32(CK_OCD_SEL, 0x2222_2222);
    write32(ADR_OCD_SEL, 0x2222_2222);
    write32(DQS_OCD_SEL, 0x2222_2222);
    write32(OCD_5C0, 0x1111_1111);
    write32(DQ_OCD_SEL, 0x1111_1111);
    write32(READ_CTRL_6_0, 0xc);
    write32(READ_CTRL_6_1, 0xc);
    write32(READ_CTRL_2_0, 0xc);
    write32(READ_CTRL_2_1, 0xc);
    rmw(PHY_INIT_CNTL, 0, 1 << 5);
    write32(PAD_OE_CTL_EX, 1);
}

/// Controller set for DDR3 on 16 bits, CL 11, CWL 8, BL8, refresh off
/// during the setup.
fn controller() {
    write32(PCTL_DCR, 0x4000_0223);
    write32(PCTL_IOCR, 0x0030_3210);
    write32(PCTL_MR2, 0x218);
    write32(PCTL_MR1, 0);
    write32(PCTL_MR0, 0xd70);
    write32(PCTL_MRINFO, 0xc4);
    write32(PCTL_DRR, 0x1100_0000);
    write32(PCTL_TPR0, 0x1f06_6cf6);
    write32(PCTL_TPR1, 0x1056_9943);
    write32(PCTL_TPR2, 0x0058_726f);
}

fn csr(state: u32) -> Result<(), &'static str> {
    write32(PCTL_CSR, state << 8);
    wait(PCTL_CSR, 0x700, state << 8, "controller state").map(|_| ())
}

/// Initialisation of the DRAM by the controller (reset, CKE, mode registers).
fn dram_init(first: bool) -> Result<(), &'static str> {
    csr(7)?;
    write32(PCTL_CCR, CCR_INIT);
    if first {
        pll_kick();
        rmw(PHY_INIT_CNTL, 0x3000, 0);
        write32(PHY_INIT_CNTL, 0x303e);
    }
    wait(PCTL_CCR, CCR_INIT, CCR_INIT, "DRAM initialisation").map(|_| ())
}

fn bist_mem_write(addr: u32, word: u32) -> Result<(), &'static str> {
    write32(BSTC_MEM_DATA, word);
    write32(BSTC_MEM_ACCESS, 0xc000_0000 | addr);
    wait(BSTC_MEM_ACCESS, 1 << 31, 0, "BIST memory").map(|_| ())
}

fn bist_pattern(p: &[u32; 3]) -> Result<(), &'static str> {
    for i in 0..20u32 {
        let w = match i {
            0..=3 => p[0],
            4..=11 => p[1],
            _ => p[2],
        };
        bist_mem_write(BIST_WD + 4 * i, w)?;
        bist_mem_write(BIST_RG + 4 * i, w)?;
    }
    Ok(())
}

fn bist_setup() -> Result<(), &'static str> {
    csr(3)?;
    write32(PCTL_BCR, 0xf00);
    write32(PCTL_BCR, 0x0014_000a);
    // Command program: write then read of the pattern.
    for (i, w) in [0xffff_ff0b, 0x1f, 0xffff_ff0a, 0x1f].iter().enumerate() {
        bist_mem_write(4 * i as u32, *w)?;
    }
    bist_pattern(&PATTERN_A)?;
    write32(READ_CTRL_0_0, READ_CTRL_0_TRAINED);
    write32(READ_CTRL_0_1, READ_CTRL_0_TRAINED);
    write32(READ_CTRL_1, 2);
    // A first run, as the vendor stage does before it sets these bits; its
    // result only tells whether the BIST engine answers.
    if !bist()? {
        println!("DDR: first BIST failed, BST {:#010x}", read32(PCTL_BST));
        dump_controller();
        after_failure();
    }
    rmw(PCTL_BCR, 0, 0x7000);
    Ok(())
}

/// One BIST run: true when no lane reports an error.
fn bist() -> Result<bool, &'static str> {
    write32(DPI_CTRL_1, 0xf);
    write32(PCTL_CCR, CCR_BIST);
    wait(PCTL_CCR, CCR_BIST, CCR_BIST, "BIST")?;
    Ok(read32(PCTL_BST) & 0xffff_0000 == 0)
}

/// Resets the read FIFOs of the PHY, as the vendor stage does after a
/// failed BIST, and clears the error status of the BIST (bit 5 of BCR,
/// which reads back as zero).
fn after_failure() {
    let d = read32(DPI_CTRL_0);
    write32(DPI_CTRL_0, d | 0x8);
    write32(DPI_CTRL_0, d & !0x8);
    write32(DPI_CTRL_2, 0x0100_0000);
    write32(DPI_CTRL_2, 0x8100_0000);
    write32(DPI_CTRL_2, 0);
    rmw(PCTL_BCR, 0, 0x20);
}

fn set_read_delay(v: u32) {
    let w = v * 0x0101_0101;
    for o in DQS_IN_DLY {
        write32(PHY + o, w);
    }
    for o in DQS_IN_DLY_DBI {
        write32(PHY + o, v);
    }
}

/// The first test of the vendor training: one common read DQS delay for
/// every bit, swept from 0 to 31 with one BIST per step. Returns the map of
/// passing steps (bit n = step n).
fn sweep_read_delay() -> Result<u32, &'static str> {
    let mut map = 0u32;
    for v in 0..32 {
        set_read_delay(v);
        if bist()? {
            map |= 1 << v;
        } else {
            after_failure();
        }
    }
    Ok(map)
}

/// Moves a PI field (5 bits at `shift` of `reg`) one step at a time to
/// `to`, as the training of the vendor stage moves it.
fn step_pi(reg: u32, shift: u32, to: u32) {
    loop {
        let v = read32(reg);
        let cur = (v >> shift) & 0x1f;
        if cur == to {
            return;
        }
        let next = if cur < to { cur + 1 } else { cur - 1 };
        write32(reg, (v & !(0x1f << shift)) | (next << shift));
        udelay(1);
    }
}

/// Write data phase (both bytes) swept 0 to 15, read delay 15.
fn sweep_dq() -> Result<u32, &'static str> {
    set_read_delay(15);
    let mut map = 0;
    for dq in 0..16 {
        step_pi(PLL_PI1, 0, dq);
        step_pi(PLL_PI1, 8, dq);
        if bist()? {
            map |= 1 << dq;
        } else {
            after_failure();
        }
    }
    Ok(map)
}

/// DQS output phase (both bytes) swept 0 to 7, write data phase at DQS + 8.
fn sweep_dqs() -> Result<u32, &'static str> {
    set_read_delay(15);
    let mut map = 0;
    for dqs in 0..8 {
        step_pi(PLL_PI0, 16, dqs);
        step_pi(PLL_PI0, 24, dqs);
        step_pi(PLL_PI1, 0, dqs + 8);
        step_pi(PLL_PI1, 8, dqs + 8);
        if bist()? {
            map |= 1 << dqs;
        } else {
            after_failure();
        }
    }
    Ok(map)
}

fn print_map(name: &str, map: u32) {
    crate::console::print!("DDR: {} ", name);
    for v in 0..32 {
        crate::console::print!("{}", if map & (1 << v) != 0 { '+' } else { '.' });
    }
    println!("");
}

fn trained_settings() {
    for o in DQS_IN_DLY {
        write32(PHY + o, DQS_IN_DLY_TRAINED);
    }
    for o in DQS_IN_DLY_DBI {
        write32(PHY + o, DQS_IN_DLY_TRAINED & 0x1f);
    }
    // Bit 2 on top of what phy setup left: the reset value has other bits
    // set (0x62000 on this board) that must stay.
    rmw(DPI_CTRL_0, 0, 0x4);
    // As the write levelling of the vendor stage leaves them.
    write32(VALID_WIN_PH, 0);
    write32(VALID_WIN_DET, 0xffff);
}

/// Short check of the DDR through the CPU: 128 columns of the first row,
/// then one word per MiB, which also catches address bits that alias.
fn cpu_test() -> Result<(), u32> {
    let base = 0xa000_0000u32;
    for i in 0..128u32 {
        write32(base + 0x20 * i, 0x1234_0000 + i);
    }
    for i in 0..128u32 {
        if read32(base + 0x20 * i) != 0x1234_0000 + i {
            return Err(base + 0x20 * i);
        }
    }
    let step = 1 << 20;
    // From 1 MiB up: the first MiB holds the column test.
    for i in 1..SIZE / step {
        write32(base + i * step, 0x5678_0000 + i);
    }
    for i in 1..SIZE / step {
        if read32(base + i * step) != 0x5678_0000 + i {
            return Err(base + i * step);
        }
    }
    Ok(())
}

pub fn init() -> Result<(), &'static str> {
    board_pins();
    if cfg!(feature = "assume-ddr") {
        println!("DDR: assumed present (emulation build)");
        return Ok(());
    }
    // I/O clock divider forced during the setup, as the vendor stage does.
    rmw(CPLLDIV2, 0x5800_0000, 0xa700_0000);
    udelay(10);
    reset_controller();
    pll_crt()?;
    let rz = rzq()?;
    let z = zq()?;
    println!("DDR3 800 MHz, RZQ {:#x}, ZQ {:08x} {:08x} {:08x} {:08x}", rz, z[0], z[1], z[2], z[3]);
    pads();
    controller();
    dram_init(true)?;
    bist_setup().inspect_err(|_| dump_controller())?;
    trained_settings();
    let mut ok = true;
    for (name, p) in [("A", &PATTERN_A), ("B", &PATTERN_B)] {
        bist_pattern(p)?;
        if !bist().inspect_err(|_| dump_controller())? {
            println!("DDR: BIST pattern {} failed, status {:#010x}", name, read32(PCTL_BST));
            after_failure();
            ok = false;
        }
    }
    if !ok {
        // Measure what the vendor training measures first, to see where the
        // window of the read delay is with the other settings fixed.
        bist_pattern(&PATTERN_A)?;
        print_map("read delay 0-31", sweep_read_delay()?);
        print_map("DQ phase 0-15  ", sweep_dq()?);
        print_map("DQS phase 0-7  ", sweep_dqs()?);
        println!("DDR: PI0 {:#010x} PI1 {:#010x} CTL1 {:#010x}", read32(PLL_PI0), read32(PLL_PI1), read32(PLL_CTL1));
        dump_controller();
        return Err("BIST failed with the trained settings");
    }
    // Refresh on, DRAM initialised again, controller to normal operation.
    rmw(PCTL_DRR, 1 << 28, 0);
    dram_init(false)?;
    csr(6)?;
    write32(PCTL_DRR, DRR_256M);
    write32(SCH_CTRL, SCH_CTRL_256M);
    if let Err(a) = cpu_test() {
        println!("DDR: word at {:#010x} broken", a);
        return Err("memory test failed");
    }
    for (i, w) in [0xf, 2, 3, SIZE >> 20, 800].iter().enumerate() {
        write32(INFO + 4 * i as u32, *w);
    }
    // I/O clock divider left forced, with the value the vendor stage leaves.
    write32(CPLLDIV2, 0xa814_0800);
    udelay(100);
    println!("DDR: {} MiB", SIZE >> 20);
    Ok(())
}
