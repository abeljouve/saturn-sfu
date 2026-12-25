// SPDX-License-Identifier: GPL-2.0-or-later
//! The serial flash controller at 0x12223000 and a W25N01GV behind it, at
//! the level of their registers, for the accesses the second stage makes.

const PAGE: usize = 2048;

/// Offsets of the registers of the controller.
pub const START: u32 = 0x10;
pub const ACCESS: u32 = 0x30;
pub const EXTENDED: u32 = 0x34;
pub const ADDRESS: u32 = 0x38;
pub const DATA: u32 = 0x3c;
/// Bits of ACCESS: a burst goes on over several starts, and its end.
const BURST: u32 = 1 << 13;
const TERMINATE: u32 = 1 << 12;
/// Bits of the configuration register of the chip.
const OTP_BITS: u32 = 0xc0;
const BUFFER_READ: u32 = 0x08;

pub struct SpiNand {
    image: Vec<u8>,
    /// Page held by the chip, with its spare area.
    cache: Vec<u8>,
    config: u32,
    stream: Option<usize>,
    access: u32,
    extended: u32,
    address: u32,
    pub data: u32,
    /// The OTP bits of the chip were set.
    pub otp: bool,
    /// First access that this model does not know.
    pub fault: Option<String>,
}

/// A count field of the extended register: all ones means none.
fn count(word: u32, shift: u32, mask: u32) -> u32 {
    let v = word >> shift & mask;
    if v == mask { 0 } else { v + 1 }
}

impl SpiNand {
    pub fn new(image: &[u8]) -> Self {
        SpiNand {
            image: image.to_vec(),
            cache: vec![0xff; PAGE + 64],
            // On-die ECC on, continuous read: the state the ROM may leave.
            config: 0x10,
            stream: None,
            access: 0,
            extended: 0,
            address: 0,
            data: 0,
            otp: false,
            fault: None,
        }
    }

    pub fn write(&mut self, register: u32, v: u32) {
        match register {
            ACCESS => {
                self.access = v;
                if v & TERMINATE != 0 {
                    self.stream = None;
                }
            }
            EXTENDED => self.extended = v,
            ADDRESS => self.address = v,
            DATA => self.data = v,
            START if v & 2 != 0 => self.start(),
            _ => {}
        }
    }

    fn start(&mut self) {
        let feature = self.address & 0xff;
        match self.extended & 0xff {
            0x9f => self.data = 0x0021_aaef,
            0x0f => self.data = if feature == 0xb0 { self.config } else { 0 },
            0x1f if feature == 0xb0 => {
                self.otp |= self.data & OTP_BITS != 0;
                self.config = self.data & 0xff;
            }
            0x1f => {}
            0x13 => {
                if self.config & BUFFER_READ == 0 {
                    self.fail("page read in continuous mode");
                }
                let at = (self.address & 0xffff) as usize * PAGE;
                self.cache.fill(0xff);
                if let Some(page) = self.image.get(at..at + PAGE) {
                    self.cache[..PAGE].copy_from_slice(page);
                }
            }
            0x03 => {
                let at = match self.stream {
                    Some(at) if self.access & BURST != 0 => at,
                    _ => {
                        if (count(self.extended, 21, 7), count(self.extended, 24, 0x3f)) != (2, 8) {
                            self.fail("read from cache: address or dummy clocks");
                        }
                        self.address as usize & 0xfff
                    }
                };
                match self.cache.get(at..at + 4) {
                    Some(b) => self.data = u32::from_le_bytes(b.try_into().unwrap()),
                    None => self.fail("read past the end of the page"),
                }
                self.stream = Some(at + 4);
            }
            op => self.fail(&format!("flash command {op:#04x}")),
        }
    }

    fn fail(&mut self, what: &str) {
        self.fault.get_or_insert(what.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// opcode, `address` bytes of address and `dummy` clocks, as the
    /// controller encodes them; no data count.
    fn command(chip: &mut SpiNand, op: u32, address: u32, dummy: u32, at: u32) {
        let none = |v: u32, mask: u32| if v == 0 { mask } else { v - 1 };
        chip.write(EXTENDED, op | none(address, 7) << 21 | none(dummy, 0x3f) << 24);
        chip.write(ADDRESS, at);
        chip.write(START, 2);
    }

    fn chip() -> SpiNand {
        SpiNand::new(&(0..2 * PAGE).map(|i| (i / PAGE * 16 + i % 7) as u8).collect::<Vec<_>>())
    }

    #[test]
    fn reads_a_page_in_a_burst() {
        let mut c = chip();
        c.data = BUFFER_READ | 0x10;
        command(&mut c, 0x1f, 1, 0, 0xb0);
        command(&mut c, 0x13, 3, 0, 1);
        c.write(ACCESS, BURST);
        let mut got = Vec::new();
        for _ in 0..PAGE / 4 {
            command(&mut c, 0x03, 2, 8, 0);
            got.extend(c.data.to_le_bytes());
        }
        assert_eq!(got, c.image[PAGE..]);
        assert!(c.fault.is_none() && !c.otp);
        c.write(ACCESS, TERMINATE);
        command(&mut c, 0x03, 2, 8, 4);
        assert_eq!(c.data.to_le_bytes(), c.image[PAGE + 4..PAGE + 8]);
    }

    #[test]
    fn refuses_what_the_chip_would_not_do() {
        let mut c = chip();
        command(&mut c, 0x13, 3, 0, 0);
        assert!(c.fault.is_some());
        let mut c = chip();
        command(&mut c, 0xd8, 3, 0, 0);
        assert!(c.fault.is_some());
        let mut c = chip();
        c.data = 0x80;
        command(&mut c, 0x1f, 1, 0, 0xb0);
        assert!(c.otp);
    }
}
