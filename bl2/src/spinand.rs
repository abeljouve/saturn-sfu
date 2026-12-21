//! Serial NAND (Winbond W25N01GV, 2 KiB pages) through the serial flash
//! controller at 0x12223000, which the boot ROM leaves configured.
//!
//! Each access is sent through the extended access register: an opcode, up
//! to five address bytes, dummy clocks and up to four data bytes, the counts
//! holding "number - 1" and all ones for an absent phase. A longer data phase
//! is a burst: the chip stays selected over several starts and is released
//! by the force-terminate bit. The same model drives the controller in the
//! U-Boot and Linux drivers of this tree.

use crate::mmio::{read32, reg, write32};

const BASE: u32 = reg(0x1222_3000);
const ASR: u32 = BASE + 0x10;
const AR: u32 = BASE + 0x30;
const EAR: u32 = BASE + 0x34;
const ADR: u32 = BASE + 0x38;
const DR: u32 = BASE + 0x3c;

const ASR_START: u32 = 1 << 1;
const AR_ACCODE_EXTEND: u32 = 0xf << 8;
const AR_FORCE_TERM: u32 = 1 << 12;
const AR_FORCE_BURST: u32 = 1 << 13;
const EAR_DRD_CMD_EN: u32 = 1 << 31;

const OP_GET_FEATURE: u8 = 0x0f;
const OP_SET_FEATURE: u8 = 0x1f;
const OP_PAGE_READ: u8 = 0x13;
const OP_READ_CACHE: u8 = 0x03;
const OP_READ_ID: u8 = 0x9f;

const REG_CONFIG: u8 = 0xb0;
const REG_STATUS: u8 = 0xc0;
/// Configuration register: buffer read mode, the column addresses the page.
const CONFIG_BUF: u8 = 1 << 3;
/// Configuration register bits that lock or select the OTP area of the
/// chip. Never set by this stage.
const CONFIG_OTP: u8 = 0xc0;
const STATUS_BUSY: u8 = 1 << 0;
const STATUS_ECC_MASK: u8 = 0x30;
/// ECC status values that mean uncorrectable data.
const STATUS_ECC_FAIL: u8 = 0x20;

pub const PAGE_SIZE: u32 = 2048;
const BUSY_POLLS: u32 = 1_000_000;

#[derive(Debug)]
pub enum Error {
    Timeout,
    Ecc(u32),
    Config(u8),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Error::Timeout => write!(f, "controller or chip busy"),
            Error::Ecc(p) => write!(f, "uncorrectable ECC error in page {:#x}", p),
            Error::Config(c) => write!(f, "buffer read mode not set, configuration {:#04x}", c),
        }
    }
}

pub struct SpiNand {
    page: [u8; PAGE_SIZE as usize],
    cached: Option<u32>,
}

fn start() -> Result<(), Error> {
    write32(ASR, ASR_START);
    for _ in 0..BUSY_POLLS {
        if read32(ASR) & ASR_START == 0 {
            return Ok(());
        }
    }
    Err(Error::Timeout)
}

/// One access: `opcode`, `addr_bytes` bytes of `addr`, `dummy` clocks, then
/// `data` in or out on a single line.
fn exec(opcode: u8, addr: u32, addr_bytes: u32, dummy: u32, data: Data) -> Result<(), Error> {
    let len = match &data {
        Data::None => 0,
        Data::In(b) => b.len() as u32,
        Data::Out(b) => b.len() as u32,
    };
    let burst = len > 4;
    let mut access = AR_ACCODE_EXTEND;
    if burst {
        access |= AR_FORCE_BURST;
    }
    let field = |n: u32| n.wrapping_sub(1);
    let chunk = len.min(4);
    let ext = EAR_DRD_CMD_EN
        | opcode as u32
        | (field(chunk) & 0x1fff) << 8
        | (field(addr_bytes) & 0x7) << 21
        | (field(dummy) & 0x3f) << 24;
    write32(AR, access);
    write32(EAR, ext);
    write32(ADR, addr);
    let ret = match data {
        Data::None => start(),
        Data::In(buf) => {
            let mut r = Ok(());
            for part in buf.chunks_mut(4) {
                r = start();
                if r.is_err() {
                    break;
                }
                let word = read32(DR);
                for (i, b) in part.iter_mut().enumerate() {
                    *b = (word >> (8 * i)) as u8;
                }
            }
            r
        }
        Data::Out(buf) => {
            let mut r = Ok(());
            for part in buf.chunks(4) {
                let mut word = 0u32;
                for (i, b) in part.iter().enumerate() {
                    word |= (*b as u32) << (8 * i);
                }
                write32(DR, word);
                r = start();
                if r.is_err() {
                    break;
                }
            }
            r
        }
    };
    if burst {
        write32(AR, (access & !AR_FORCE_BURST) | AR_FORCE_TERM);
    }
    ret
}

enum Data<'a> {
    None,
    In(&'a mut [u8]),
    Out(&'a [u8]),
}

fn get_feature(r: u8) -> Result<u8, Error> {
    let mut v = [0u8; 1];
    exec(OP_GET_FEATURE, r as u32, 1, 0, Data::In(&mut v))?;
    Ok(v[0])
}

fn set_feature(r: u8, v: u8) -> Result<(), Error> {
    exec(OP_SET_FEATURE, r as u32, 1, 0, Data::Out(&[v]))
}

fn wait_ready() -> Result<u8, Error> {
    for _ in 0..BUSY_POLLS {
        let s = get_feature(REG_STATUS)?;
        if s & STATUS_BUSY == 0 {
            return Ok(s);
        }
    }
    Err(Error::Timeout)
}

impl SpiNand {
    pub const fn new() -> Self {
        SpiNand { page: [0; PAGE_SIZE as usize], cached: None }
    }

    /// Manufacturer and device bytes. The command takes one dummy byte,
    /// sent as a zero address byte.
    pub fn id(&mut self) -> Result<[u8; 3], Error> {
        let mut id = [0u8; 3];
        exec(OP_READ_ID, 0, 1, 0, Data::In(&mut id))?;
        Ok(id)
    }

    /// Makes sure that a cache read addresses the page from its column 0.
    /// Only the buffer-mode bit is changed; the OTP bits stay clear.
    pub fn setup(&mut self) -> Result<(), Error> {
        wait_ready()?;
        let c = get_feature(REG_CONFIG)?;
        if c & CONFIG_BUF == 0 {
            set_feature(REG_CONFIG, (c | CONFIG_BUF) & !CONFIG_OTP)?;
            let c = get_feature(REG_CONFIG)?;
            if c & CONFIG_BUF == 0 {
                return Err(Error::Config(c));
            }
        }
        Ok(())
    }

    fn load_page(&mut self, page: u32) -> Result<(), Error> {
        if self.cached == Some(page) {
            return Ok(());
        }
        self.cached = None;
        // A dummy byte then the 16-bit page address.
        exec(OP_PAGE_READ, page & 0xffff, 3, 0, Data::None)?;
        let s = wait_ready()?;
        if s & STATUS_ECC_MASK >= STATUS_ECC_FAIL {
            return Err(Error::Ecc(page));
        }
        // Column 0, then eight dummy clocks.
        exec(OP_READ_CACHE, 0, 2, 8, Data::In(&mut self.page))?;
        self.cached = Some(page);
        Ok(())
    }

    /// Reads `buf.len()` bytes from flash offset `offset`.
    pub fn read(&mut self, mut offset: u32, buf: &mut [u8]) -> Result<(), Error> {
        let mut done = 0;
        while done < buf.len() {
            let page = offset / PAGE_SIZE;
            let col = (offset % PAGE_SIZE) as usize;
            self.load_page(page)?;
            let n = (PAGE_SIZE as usize - col).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&self.page[col..col + n]);
            done += n;
            offset += n as u32;
        }
        Ok(())
    }
}
