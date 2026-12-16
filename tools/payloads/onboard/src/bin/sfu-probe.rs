//! `sfu-probe`: the user-space counterparts of the bare-metal payloads, as
//! one static program for the vendor Linux system (no C library needed).
//!
//! ```text
//! sfu-probe isa [--no-mips16]           instruction probes, in user mode
//! sfu-probe mem <phys> <len> | <preset>  physical memory in checked lines (/dev/mem)
//! sfu-probe memraw <phys> <len> | <preset>   the same, raw bytes on standard output
//! sfu-probe regs                         readable SoC registers of regs/ (/dev/mem)
//! sfu-probe sfp [--identity]             SFP module EEPROMs (sysfs or /dev/i2c-*)
//! sfu-probe mtd <ip>:<port> [<n>...]     flash partitions to a TCP receiver (/dev/mtd*)
//! ```
//!
//! Presets (physical): rom 0x1fc00000+0x20000, otp 0x1a000000+0x400,
//! otpcopy 0x1807fc00+0x400, sram 0x18040000+0x40000, global 0x1c100000+0x200.
//!
//! Nothing is opened for writing: see `user::sys`.

#![no_std]
#![no_main]

use sfu_onboard::isa::{self, Arg, Expect, PROBES, Verdict, Where};
use sfu_onboard::out::Out;
use sfu_onboard::regs::REGS;
use sfu_onboard::user::{self, Args, Stdout, sys};
use sfu_payload_common::byte_wide;
use sfu_payload_common::crc32::{Crc32, crc32};
use sfu_payload_common::dumpline::{LINE_BYTES, LineBuf};
use sfu_payload_common::netdump::{self, FrameType};
use sfu_payload_common::parse_hex_u32;
use sfu_payload_common::sha256::Sha256;

const PRESETS: [(&[u8], u32, u32); 5] = [
    (b"rom", 0x1fc0_0000, 0x2_0000),
    (b"otp", 0x1a00_0000, 0x400),
    (b"otpcopy", 0x1807_fc00, 0x400),
    (b"sram", 0x1804_0000, 0x4_0000),
    (b"global", 0x1c10_0000, 0x200),
];

fn usage() -> i32 {
    let mut o = Stdout;
    for l in [
        "usage: sfu-probe isa [--no-mips16]",
        "       sfu-probe mem <phys> <len> | rom|otp|otpcopy|sram|global",
        "       sfu-probe memraw <phys> <len> | <preset>     (raw bytes on stdout)",
        "       sfu-probe regs",
        "       sfu-probe sfp [--identity]",
        "       sfu-probe mtd <ip>:<port> [<mtd number>...]",
    ] {
        o.s(l).ln();
    }
    2
}

fn main(args: Args) -> i32 {
    user::install_signal_handlers();
    match args.get(1) {
        Some(b"isa") => isa_cmd(args.get(2) == Some(b"--no-mips16")),
        Some(b"mem") => mem_cmd(args, false),
        Some(b"memraw") => mem_cmd(args, true),
        Some(b"regs") => regs_cmd(),
        Some(b"sfp") => sfp_cmd(args.get(2) == Some(b"--identity")),
        Some(b"mtd") => mtd_cmd(args),
        _ => usage(),
    }
}

// ---- isa ----------------------------------------------------------------

static mut WORD: u32 = 0;
static mut BYTES: isa::ByteBuf = isa::BYTE_BUF;

/// `--no-mips16` skips the last probe, which QEMU user mode cannot survive
/// on a core without MIPS16 (a real kernel sends SIGBUS).
fn isa_cmd(no_mips16: bool) -> i32 {
    let mut o = Stdout;
    // Known thread pointer, compared with rdhwr $29 and mflxc0 $8.
    sys::set_thread_area(0x1234_5670);
    o.s("sfu-probe isa: instruction support in user mode").ln();
    o.s("instruction       ISA              result      value       expected    verdict").ln();
    let mut bad = 0;
    for p in PROBES.iter() {
        if p.mode == Where::Bare || (no_mips16 && p.isa == "MIPS16") {
            continue;
        }
        unsafe {
            core::ptr::write_volatile(&raw mut WORD, isa::word_init(p));
            core::ptr::write_volatile(&raw mut BYTES, isa::BYTE_BUF);
        }
        let a0 = match p.a0 {
            Arg::Value(v) => v,
            Arg::Word => &raw mut WORD as u32,
            Arg::Bytes => &raw mut BYTES as u32,
        };
        let r = user::probe(p.f, [a0, p.a1, p.a2, p.a3]);
        let (code, value) = match r {
            Ok(v) => (None, v),
            Err(s) => (Some(user::signal_code(s)), 0),
        };
        let v = isa::verdict(p.expect, code, value);
        o.pad(p.name, 18).pad(p.isa, 17);
        match r {
            Ok(_) => o.pad("executed", 12),
            Err(s) => o.pad(user::signal_name(s), 12),
        };
        o.x(value).s("  ");
        match p.expect {
            Expect::Value(e) => {
                o.x(e);
            }
            Expect::Any => {
                o.pad("(any)", 10);
            }
            Expect::Trap(_) => {
                o.pad("SIGTRAP", 10);
            }
        }
        o.s("  ").s(v.text());
        if p.name == "ll/sc" && r.is_ok() {
            o.s("  (mem ").dec(unsafe { core::ptr::read_volatile(&raw const WORD) }).s(")");
        }
        o.ln();
        if v != Verdict::Ok && v != Verdict::OkAny {
            bad += 1;
        }
    }
    o.ln().s("timing (a trap and an emulation by the kernel cost microseconds, hardware a few ns):").ln();
    for (name, f) in [
        ("nop loop", isa::p_nop_loop as unsafe extern "C" fn(u32, u32, u32, u32) -> u32),
        ("rdhwr $29 loop", isa::p_rdhwr29_loop),
        ("mflxc0 $8 loop", isa::p_mflxc0_8_loop),
    ] {
        let n = 100_000;
        let t0 = sys::monotonic();
        let r = user::probe(f, [n, 0, 0, 0]);
        let t1 = sys::monotonic();
        o.pad(name, 18);
        match r {
            Ok(v) => {
                o.dec64(sys::ns_between(t0, t1) / n as u64).s(" ns per iteration, last value ").x(v);
            }
            Err(s) => {
                o.s(user::signal_name(s));
            }
        }
        o.ln();
    }
    o.s("done, ").dec(bad).s(" probes not OK").ln();
    0
}

// ---- mem ----------------------------------------------------------------

fn parse_ranges(args: Args, from: usize, out: &mut [(u32, u32); 8]) -> Option<usize> {
    let mut n = 0;
    let mut i = from;
    while let Some(a) = args.get(i) {
        i += 1;
        if let Some(&(_, s, l)) = PRESETS.iter().find(|p| p.0 == a) {
            if n == 8 {
                return None;
            }
            out[n] = (s, l);
            n += 1;
            continue;
        }
        let s = parse_hex_u32(a)?;
        let l = parse_hex_u32(args.get(i)?)?;
        i += 1;
        if s & 3 != 0 || l & 3 != 0 || l == 0 || n == 8 {
            return None;
        }
        out[n] = (s, l);
        n += 1;
    }
    if n == 0 { None } else { Some(n) }
}

/// A read-only window on physical memory through `/dev/mem`.
struct PhysMap {
    fd: i32,
    base: u32,
    addr: usize,
    len: usize,
}

impl PhysMap {
    fn open() -> Result<i32, i32> {
        sys::open_ro(b"/dev/mem\0", true)
    }

    fn map(fd: i32, phys: u32, len: u32) -> Result<PhysMap, i32> {
        let base = phys & !0xfff;
        let len = (((phys + len - base) + 0xfff) & !0xfff) as usize;
        let addr = sys::mmap_ro(fd, base, len)?;
        Ok(PhysMap { fd, base, addr, len })
    }

    /// Reads the word at `phys`; byte by byte where the memory is addressed
    /// by byte.
    fn read(&self, phys: u32) -> Result<u32, u32> {
        let at = self.addr + (phys - self.base) as usize;
        if !byte_wide(phys) {
            return user::read32(at);
        }
        let mut b = [0u8; 4];
        for (k, x) in b.iter_mut().enumerate() {
            *x = user::read8(at + k)?;
        }
        Ok(u32::from_le_bytes(b))
    }
}

impl Drop for PhysMap {
    fn drop(&mut self) {
        let _ = self.fd;
        sys::munmap(self.addr, self.len);
    }
}

fn mem_cmd(args: Args, raw: bool) -> i32 {
    let mut ranges = [(0u32, 0u32); 8];
    let Some(n) = parse_ranges(args, 2, &mut ranges) else { return usage() };
    let mut o = Stdout;
    let fd = match PhysMap::open() {
        Ok(fd) => fd,
        Err(e) => {
            sys::STDERR.write_all(b"cannot open /dev/mem (root needed)\n");
            return e;
        }
    };
    let mut lb = LineBuf::new();
    let mut total_bad = 0;
    for &(start, len) in &ranges[..n] {
        let map = match PhysMap::map(fd, start, len) {
            Ok(m) => m,
            Err(e) => {
                sys::STDERR.write_all(b"mmap of /dev/mem refused\n");
                return e;
            }
        };
        if !raw {
            o.bytes(lb.range_start(start, len));
        }
        let mut crc = Crc32::new();
        let mut bad = 0;
        let mut off = 0;
        while off < len {
            let a = start + off;
            let k = (len - off).min(LINE_BYTES as u32);
            let mut buf = [0u8; LINE_BYTES];
            let mut fault = None;
            let mut i = 0;
            while i < k {
                match map.read(a + i) {
                    Ok(w) => buf[i as usize..i as usize + 4].copy_from_slice(&w.to_le_bytes()),
                    Err(s) => {
                        fault = Some(s);
                        break;
                    }
                }
                i += 4;
            }
            match (fault, raw) {
                (None, false) => {
                    crc.update(&buf[..k as usize]);
                    o.bytes(lb.data(a, &buf[..k as usize]));
                }
                (None, true) => o.bytes(&buf[..k as usize]),
                (Some(s), false) => {
                    o.bytes(lb.unreadable(a, k, s, 0));
                    bad += k;
                }
                (Some(_), true) => {
                    // Raw output keeps offsets: unreadable bytes become 0xff,
                    // and the summary on standard error lists them.
                    o.bytes(&[0xff; LINE_BYTES][..k as usize]);
                    bad += k;
                }
            }
            off += k;
        }
        if !raw {
            o.bytes(lb.range_end(start, len, crc.finish(), bad));
        }
        total_bad += bad;
    }
    o.flush();
    sys::close(fd);
    if total_bad != 0 {
        sys::STDERR.write_all(b"some words were unreadable (SIGBUS)\n");
        return 1;
    }
    0
}

// ---- regs ---------------------------------------------------------------

fn regs_cmd() -> i32 {
    let mut o = Stdout;
    let fd = match PhysMap::open() {
        Ok(fd) => fd,
        Err(e) => {
            sys::STDERR.write_all(b"cannot open /dev/mem (root needed)\n");
            return e;
        }
    };
    o.s("SoC registers (regs/ca8271a), physical address, value").ln();
    for r in REGS.iter() {
        let phys = r.addr & 0x1fff_ffff;
        o.s("  ").pad(r.block, 15).pad(r.name, 12).x(phys).s("  ");
        match PhysMap::map(fd, phys, 4) {
            Ok(m) => match m.read(phys) {
                Ok(v) => {
                    o.x(v);
                }
                Err(s) => {
                    o.s(user::signal_name(s));
                }
            },
            Err(e) => {
                o.s("mmap error ").dec(e as u32);
            }
        }
        o.ln();
    }
    sys::close(fd);
    0
}

// ---- sfp ----------------------------------------------------------------

#[repr(C)]
struct I2cMsg {
    addr: u16,
    flags: u16,
    len: u16,
    buf: *mut u8,
}

#[repr(C)]
struct I2cRdwr {
    msgs: *mut I2cMsg,
    nmsgs: u32,
}

const I2C_M_RD: u16 = 1;

/// Reads 256 bytes of an EEPROM through `I2C_RDWR`: for each 32-byte block,
/// a one-byte write that sets the EEPROM address pointer, then a read. No
/// data byte is ever written to the device.
fn i2c_read_eeprom(bus: u32, addr: u16, out: &mut [u8; 256]) -> Result<(), i32> {
    let mut path = *b"/dev/i2c-0\0\0";
    let n = if bus < 10 {
        path[9] = b'0' + bus as u8;
        11
    } else {
        path[9] = b'1';
        path[10] = b'0' + (bus - 10) as u8;
        12
    };
    let fd = sys::open_ro(&path[..n], false)?;
    for block in 0..8 {
        let mut offset = [(block * 32) as u8];
        let mut msgs = [
            I2cMsg { addr, flags: 0, len: 1, buf: offset.as_mut_ptr() },
            I2cMsg { addr, flags: I2C_M_RD, len: 32, buf: out[block * 32..].as_mut_ptr() },
        ];
        let mut data = I2cRdwr { msgs: msgs.as_mut_ptr(), nmsgs: 2 };
        if let Err(e) = sys::ioctl(fd, sys::ReadIoctl::I2cRdwr, &mut data as *mut I2cRdwr as usize) {
            sys::close(fd);
            return Err(e);
        }
    }
    sys::close(fd);
    Ok(())
}

fn sysfs_eeprom(bus: u32, addr: u16, out: &mut [u8; 256]) -> bool {
    // /sys/bus/i2c/devices/<bus>-00<addr>/eeprom
    let mut p = [0u8; 64];
    let mut n = 0;
    for &c in b"/sys/bus/i2c/devices/" {
        p[n] = c;
        n += 1;
    }
    if bus >= 10 {
        p[n] = b'0' + (bus / 10) as u8;
        n += 1;
    }
    p[n] = b'0' + (bus % 10) as u8;
    n += 1;
    for &c in b"-00" {
        p[n] = c;
        n += 1;
    }
    p[n] = sfu_payload_common::HEX[(addr >> 4) as usize];
    p[n + 1] = sfu_payload_common::HEX[(addr & 15) as usize];
    n += 2;
    for &c in b"/eeprom\0" {
        p[n] = c;
        n += 1;
    }
    matches!(sys::read_file(&p[..n], out), Ok(256))
}

/// SFF-8472 fields of the identification page (address 0x50).
fn sff_text(o: &mut Stdout, name: &str, b: &[u8]) {
    o.s("    ").pad(name, 10);
    for &c in b {
        o.bytes(&[if (0x20..0x7f).contains(&c) { c } else { b'.' }]);
    }
    o.ln();
}

fn sfp_cmd(identity: bool) -> i32 {
    let mut o = Stdout;
    let mut found = 0;
    for bus in 0..16u32 {
        for addr in [0x50u16, 0x51] {
            let mut e = [0u8; 256];
            let via = if sysfs_eeprom(bus, addr, &mut e) {
                "sysfs"
            } else if i2c_read_eeprom(bus, addr, &mut e).is_ok() {
                "i2c-dev"
            } else {
                continue;
            };
            found += 1;
            // Serial number (68..84) and date code (84..92) of the
            // identification page identify the module: hidden unless asked.
            if addr == 0x50 && !identity {
                e[68..84].fill(b'X');
            }
            o.s("bus ").dec(bus).s(" address 0x").hexn(addr as u32, 2).s(" (").s(via).s("), crc32 ");
            o.hex(crc32(&e)).ln();
            if addr == 0x50 {
                o.s("    identifier 0x").hexn(e[0] as u32, 2).ln();
                sff_text(&mut o, "vendor", &e[20..36]);
                sff_text(&mut o, "part", &e[40..56]);
                sff_text(&mut o, "revision", &e[56..60]);
                sff_text(&mut o, "serial", &e[68..84]);
                sff_text(&mut o, "date", &e[84..92]);
            }
            for row in 0..16 {
                o.s("    ").hexn(row * 16, 2).s(":");
                for c in 0..16 {
                    o.s(" ").hexn(e[(row * 16 + c) as usize] as u32, 2);
                }
                o.ln();
            }
        }
    }
    if found == 0 {
        o.s("no EEPROM found at 0x50/0x51 on /dev/i2c-0..15").ln();
        return 1;
    }
    0
}

// ---- mtd ----------------------------------------------------------------

fn parse_endpoint(s: &[u8]) -> Option<([u8; 4], u16)> {
    let colon = s.iter().position(|&c| c == b':')?;
    let (ip, port) = (&s[..colon], &s[colon + 1..]);
    let mut out = [0u8; 4];
    let mut parts = ip.split(|&c| c == b'.');
    for o in out.iter_mut() {
        let p = parts.next()?;
        let mut v: u32 = 0;
        if p.is_empty() || p.len() > 3 {
            return None;
        }
        for &c in p {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as u32;
        }
        if v > 255 {
            return None;
        }
        *o = v as u8;
    }
    if parts.next().is_some() {
        return None;
    }
    let mut pv: u32 = 0;
    for &c in port {
        if !c.is_ascii_digit() {
            return None;
        }
        pv = pv * 10 + (c - b'0') as u32;
    }
    if pv == 0 || pv > 65535 {
        return None;
    }
    Some((out, pv as u16))
}

fn dec_path(prefix: &[u8], n: u32, suffix: &[u8], buf: &mut [u8; 64]) -> usize {
    let mut k = 0;
    for &c in prefix {
        buf[k] = c;
        k += 1;
    }
    if n >= 10 {
        buf[k] = b'0' + (n / 10) as u8;
        k += 1;
    }
    buf[k] = b'0' + (n % 10) as u8;
    k += 1;
    for &c in suffix {
        buf[k] = c;
        k += 1;
    }
    buf[k] = 0;
    k + 1
}

struct Net {
    sink: sys::Sink,
    ok: bool,
}

impl Net {
    fn frame(&mut self, t: FrameType, fixed: &[u8], data: &[u8]) {
        if !self.ok {
            return;
        }
        let h = netdump::header2(t, fixed, data);
        self.ok = self.sink.write_all(&h) && self.sink.write_all(fixed) && self.sink.write_all(data);
    }
}

fn words(v: &[u32]) -> ([u8; 32], usize) {
    let mut b = [0u8; 32];
    for (i, w) in v.iter().enumerate() {
        b[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    (b, 4 * v.len())
}

static mut CHUNK: [u8; netdump::CHUNK] = [0; netdump::CHUNK];

fn send_partition(o: &mut Stdout, net: &mut Net, index: u32) -> bool {
    let mut path = [0u8; 64];
    let n = dec_path(b"/dev/mtd", index, b"", &mut path);
    let fd = match sys::open_ro(&path[..n], false) {
        Ok(fd) => fd,
        Err(_) => return false,
    };
    let mut info = [0u8; 32];
    let (mtd_type, size, erasesize, writesize, oobsize) =
        if sys::ioctl(fd, sys::ReadIoctl::MtdInfo, info.as_mut_ptr() as usize).is_ok() {
            let w = |i: usize| u32::from_le_bytes([info[i], info[i + 1], info[i + 2], info[i + 3]]);
            (info[0] as u32, w(8), w(12), w(16), w(20))
        } else {
            // Not an MTD device (a plain file standing in for one): size from
            // the end of file, no geometry.
            match sys::lseek_end(fd) {
                Ok(sz) if sz > 0 => {
                    let _ = sys::lseek(fd, 0);
                    (0xff, sz, 0, 0, 0)
                }
                _ => {
                    sys::close(fd);
                    return false;
                }
            }
        };
    // Offset of the partition on the device, from sysfs when the kernel
    // exports it; the name from sysfs as well.
    let mut buf = [0u8; 64];
    let mut sp = [0u8; 64];
    let k = dec_path(b"/sys/class/mtd/mtd", index, b"/offset", &mut sp);
    let offset = match sys::read_file(&sp[..k], &mut buf) {
        Ok(m) => {
            let mut v: u32 = 0;
            let mut any = false;
            for &c in &buf[..m] {
                if c.is_ascii_digit() {
                    v = v.wrapping_mul(10).wrapping_add((c - b'0') as u32);
                    any = true;
                } else {
                    break;
                }
            }
            if any { v } else { u32::MAX }
        }
        Err(_) => u32::MAX,
    };
    let mut name = [0u8; 64];
    let k = dec_path(b"/sys/class/mtd/mtd", index, b"/name", &mut sp);
    let mut name_len = sys::read_file(&sp[..k], &mut name).unwrap_or(0);
    while name_len > 0 && (name[name_len - 1] == b'\n' || name[name_len - 1] == 0) {
        name_len -= 1;
    }
    o.s("mtd").dec(index).s(" ").bytes(&name[..name_len]);
    o.s(": ").dec(size).s(" bytes, erase block ").dec(erasesize).s(", page ").dec(writesize).s(", offset ");
    if offset == u32::MAX { o.s("unknown") } else { o.x(offset) };
    o.ln();

    let (fixed, fl) = words(&[index, size, erasesize, writesize, oobsize, mtd_type, offset]);
    net.frame(FrameType::PartBegin, &fixed[..fl], &name[..name_len]);

    let mut sha = Sha256::new();
    let mut crc = Crc32::new();
    let mut stats = [0u8; 16];
    let have_stats = sys::ioctl(fd, sys::ReadIoctl::MtdEccStats, stats.as_mut_ptr() as usize).is_ok();
    let mut off = 0u32;
    let mut bad_blocks = 0;
    let mut ecc_events = 0;
    let mut errors = 0;
    let chunk = netdump::CHUNK as u32;
    while off < size && net.ok {
        if erasesize != 0 && off % erasesize == 0 {
            let pos: u64 = off as u64;
            if let Ok(1) = sys::ioctl(fd, sys::ReadIoctl::MtdBadBlock, &pos as *const u64 as usize) {
                let (f, l) = words(&[index, off]);
                net.frame(FrameType::BadBlock, &f[..l], &[]);
                bad_blocks += 1;
            }
        }
        let want = (size - off).min(chunk) as usize;
        let all: &mut [u8; netdump::CHUNK] = unsafe { &mut *(&raw mut CHUNK) };
        let data = &mut all[..want];
        let mut got = 0;
        let mut err = 0;
        while got < want {
            match sys::read(fd, &mut data[got..]) {
                Ok(0) => break,
                Ok(k) => got += k,
                Err(4) => continue,
                Err(e) => {
                    err = e;
                    break;
                }
            }
        }
        if have_stats {
            let mut now = [0u8; 16];
            if sys::ioctl(fd, sys::ReadIoctl::MtdEccStats, now.as_mut_ptr() as usize).is_ok() {
                let g = |b: &[u8; 16], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
                let dc = g(&now, 0).wrapping_sub(g(&stats, 0));
                let df = g(&now, 4).wrapping_sub(g(&stats, 4));
                if dc != 0 || df != 0 {
                    let (f, l) = words(&[index, off, want as u32, dc, df]);
                    net.frame(FrameType::Ecc, &f[..l], &[]);
                    ecc_events += 1;
                }
                stats = now;
            }
        }
        if got > 0 {
            sha.update(&data[..got]);
            crc.update(&data[..got]);
            let (f, l) = words(&[index, off]);
            net.frame(FrameType::Data, &f[..l], &data[..got]);
        }
        if got < want {
            let (f, l) = words(&[index, off + got as u32, (want - got) as u32, err as u32]);
            net.frame(FrameType::ReadError, &f[..l], &[]);
            errors += 1;
            // Skip the failed range.
            if sys::lseek(fd, off + want as u32).is_err() {
                break;
            }
        }
        off += want as u32;
        if off % (1 << 20) == 0 {
            o.s(".");
            o.flush();
        }
    }
    sys::close(fd);
    let digest = sha.finish();
    let (f, l) = words(&[index, off, crc.finish()]);
    net.frame(FrameType::PartEnd, &f[..l], &digest);
    o.ln().s("  sent ").dec(off).s(" bytes, ").dec(bad_blocks).s(" bad blocks, ").dec(ecc_events);
    o.s(" ECC events, ").dec(errors).s(" read errors, sha256 ");
    for b in digest {
        o.hexn(b as u32, 2);
    }
    o.ln();
    true
}

fn mtd_cmd(args: Args) -> i32 {
    let mut o = Stdout;
    let Some((ip, port)) = args.get(2).and_then(parse_endpoint) else { return usage() };
    let mut list = [0u32; 32];
    let mut n = 0;
    let mut i = 3;
    while let Some(a) = args.get(i) {
        let mut v = 0u32;
        for &c in a {
            if !c.is_ascii_digit() {
                return usage();
            }
            v = v * 10 + (c - b'0') as u32;
        }
        if n < 32 && v < 32 {
            list[n] = v;
            n += 1;
        }
        i += 1;
    }
    if n == 0 {
        for k in 0..32 {
            list[k as usize] = k;
        }
        n = 32;
    }
    let sink = match sys::tcp_connect(ip, port) {
        Ok(s) => s,
        Err(e) => {
            o.s("cannot connect, errno ").dec(e as u32).ln();
            return 1;
        }
    };
    let mut net = Net { sink, ok: true };
    let mut uts = [0u8; 390];
    let mut hello = [0u8; 160];
    let mut h = 0;
    for &c in b"sfu-probe mtd; kernel " {
        hello[h] = c;
        h += 1;
    }
    if sys::uname(&mut uts) {
        // release (field 2) and version (field 3), 65 bytes each.
        for field in [2usize, 3] {
            for &c in uts[field * 65..field * 65 + 65].iter().take_while(|&&c| c != 0) {
                if h < hello.len() - 1 {
                    hello[h] = c;
                    h += 1;
                }
            }
            if h < hello.len() - 1 {
                hello[h] = b' ';
                h += 1;
            }
        }
    }
    net.frame(FrameType::Hello, &hello[..h], &[]);
    let mut sent = 0;
    for &idx in &list[..n] {
        if send_partition(&mut o, &mut net, idx) {
            sent += 1;
        }
        if !net.ok {
            break;
        }
    }
    let (f, l) = words(&[sent]);
    net.frame(FrameType::End, &f[..l], &[]);
    let ok = net.ok;
    net.sink.close();
    o.dec(sent).s(" partitions sent").s(if ok { "" } else { ", CONNECTION LOST" }).ln();
    if ok { 0 } else { 1 }
}

sfu_onboard::user_main!(main);
