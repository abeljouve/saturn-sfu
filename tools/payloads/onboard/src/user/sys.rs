//! Linux o32 system calls, without a C library.
//!
//! Only what `sfu-probe` needs, and in a form that cannot modify a device:
//!
//! - [`open_ro`] opens read-only; there is no other way to open a file;
//! - [`ioctl`] takes a [`ReadIoctl`], an enumeration of requests that only
//!   read (MTD geometry, bad block query, ECC counters, I2C transfers);
//! - [`mmap_ro`] maps with `PROT_READ` only;
//! - [`Sink`] writes only to standard output, standard error, or a socket
//!   this program connected.

use core::arch::global_asm;

// `__sys(a0, a1, a2, a3, a4, a5, nr)`: a4..a5 and nr are on the stack at
// 16, 20 and 24(sp), where the o32 convention puts the fifth and sixth
// system call arguments. Returns the result, or -errno.
global_asm!(
    ".pushsection .text.sys,\"ax\",@progbits",
    ".set push",
    ".set noreorder",
    ".globl __sys",
    "__sys:",
    "lw $2, 24($29)",
    "nop",
    "syscall",
    "beq $7, $0, 1f",
    "nop",
    "subu $2, $0, $2",
    "1: jr $31",
    "nop",
    ".set pop",
    ".popsection",
);

unsafe extern "C" {
    fn __sys(a0: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, nr: usize) -> isize;
}

const NR_READ: usize = 4003;
const NR_WRITE: usize = 4004;
const NR_OPEN: usize = 4005;
const NR_CLOSE: usize = 4006;
const NR_LSEEK: usize = 4019;
const NR_IOCTL: usize = 4054;
const NR_MUNMAP: usize = 4091;
const NR_UNAME: usize = 4122;
const NR_NANOSLEEP: usize = 4166;
const NR_CONNECT: usize = 4170;
const NR_SOCKET: usize = 4183;
const NR_RT_SIGACTION: usize = 4194;
const NR_MMAP2: usize = 4210;
const NR_EXIT_GROUP: usize = 4246;
const NR_CLOCK_GETTIME: usize = 4263;
const NR_SET_THREAD_AREA: usize = 4283;

fn sys(nr: usize, a: [usize; 6]) -> isize {
    unsafe { __sys(a[0], a[1], a[2], a[3], a[4], a[5], nr) }
}

pub fn exit(code: i32) -> ! {
    sys(NR_EXIT_GROUP, [code as usize, 0, 0, 0, 0, 0]);
    loop {}
}

const O_RDONLY: usize = 0;
const O_SYNC: usize = 0x4010;
const O_LARGEFILE: usize = 0x2000;

/// Opens a NUL-terminated path read-only. `sync` asks for uncached
/// mappings of `/dev/mem`.
pub fn open_ro(path: &[u8], sync: bool) -> Result<i32, i32> {
    if path.last() != Some(&0) {
        return Err(22);
    }
    let flags = O_RDONLY | O_LARGEFILE | if sync { O_SYNC } else { 0 };
    let r = sys(NR_OPEN, [path.as_ptr() as usize, flags, 0, 0, 0, 0]);
    if r < 0 { Err(-r as i32) } else { Ok(r as i32) }
}

pub fn close(fd: i32) {
    sys(NR_CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
}

pub fn read(fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
    let r = sys(NR_READ, [fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0]);
    if r < 0 { Err(-r as i32) } else { Ok(r as usize) }
}

/// Reads a whole small file (at most `buf.len()` bytes).
pub fn read_file(path: &[u8], buf: &mut [u8]) -> Result<usize, i32> {
    let fd = open_ro(path, false)?;
    let mut n = 0;
    while n < buf.len() {
        match read(fd, &mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => {
                close(fd);
                return Err(e);
            }
        }
    }
    close(fd);
    Ok(n)
}

pub fn lseek(fd: i32, off: u32) -> Result<u32, i32> {
    let r = sys(NR_LSEEK, [fd as usize, off as usize, 0, 0, 0, 0]);
    if r < 0 { Err(-r as i32) } else { Ok(r as u32) }
}

/// Size of a file: offset of its end.
pub fn lseek_end(fd: i32) -> Result<u32, i32> {
    let r = sys(NR_LSEEK, [fd as usize, 0, 2, 0, 0, 0]);
    if r < 0 { Err(-r as i32) } else { Ok(r as u32) }
}

/// Requests that only read.
#[derive(Clone, Copy)]
pub enum ReadIoctl {
    /// `MEMGETINFO`, `struct mtd_info_user` (32 bytes).
    MtdInfo,
    /// `MEMGETBADBLOCK`, argument a pointer to the 64-bit offset.
    MtdBadBlock,
    /// `ECCGETSTATS`, `struct mtd_ecc_stats` (16 bytes).
    MtdEccStats,
    /// `I2C_RDWR`. The messages are built by `user::i2c`, whose only write
    /// message carries the one-byte EEPROM offset.
    I2cRdwr,
}

impl ReadIoctl {
    /// Request numbers with the MIPS encoding (direction bits 31..29:
    /// read = 2, write = 4).
    fn code(self) -> usize {
        match self {
            ReadIoctl::MtdInfo => 0x4020_4d01,
            ReadIoctl::MtdBadBlock => 0x8008_4d0b,
            ReadIoctl::MtdEccStats => 0x4010_4d12,
            ReadIoctl::I2cRdwr => 0x0707,
        }
    }
}

pub fn ioctl(fd: i32, req: ReadIoctl, arg: usize) -> Result<isize, i32> {
    let r = sys(NR_IOCTL, [fd as usize, req.code(), arg, 0, 0, 0]);
    if r < 0 { Err(-r as i32) } else { Ok(r) }
}

const PROT_READ: usize = 1;
const MAP_SHARED: usize = 1;

/// Maps `len` bytes of `fd` at page-aligned offset `off`, read only.
pub fn mmap_ro(fd: i32, off: u32, len: usize) -> Result<usize, i32> {
    let r = sys(NR_MMAP2, [0, len, PROT_READ, MAP_SHARED, fd as usize, (off >> 12) as usize]);
    if (-4095..0).contains(&r) { Err(-r as i32) } else { Ok(r as usize) }
}

pub fn munmap(addr: usize, len: usize) {
    sys(NR_MUNMAP, [addr, len, 0, 0, 0, 0]);
}

pub fn uname(buf: &mut [u8; 390]) -> bool {
    sys(NR_UNAME, [buf.as_mut_ptr() as usize, 0, 0, 0, 0, 0]) == 0
}

pub fn set_thread_area(v: u32) {
    sys(NR_SET_THREAD_AREA, [v as usize, 0, 0, 0, 0, 0]);
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Timespec {
    pub sec: i32,
    pub nsec: i32,
}

pub fn monotonic() -> Timespec {
    let mut t = Timespec::default();
    sys(NR_CLOCK_GETTIME, [1, &mut t as *mut Timespec as usize, 0, 0, 0, 0]);
    t
}

pub fn ns_between(a: Timespec, b: Timespec) -> u64 {
    ((b.sec - a.sec) as i64 * 1_000_000_000 + (b.nsec - a.nsec) as i64).max(0) as u64
}

pub fn sleep_ms(ms: u32) {
    let t = Timespec { sec: (ms / 1000) as i32, nsec: ((ms % 1000) * 1_000_000) as i32 };
    sys(NR_NANOSLEEP, [&t as *const Timespec as usize, 0, 0, 0, 0, 0]);
}

/// Kernel `struct sigaction` of MIPS.
#[repr(C)]
struct KSigaction {
    flags: u32,
    handler: usize,
    mask: [u32; 4],
}

const SA_SIGINFO: u32 = 0x8;
const SA_NODEFER: u32 = 0x4000_0000;

pub fn sigaction(sig: u32, handler: extern "C" fn(i32, usize, usize)) {
    let sa = KSigaction { flags: SA_SIGINFO | SA_NODEFER, handler: handler as usize, mask: [0; 4] };
    sys(NR_RT_SIGACTION, [sig as usize, &sa as *const KSigaction as usize, 0, 16, 0, 0]);
}

/// Where output may go.
#[derive(Clone, Copy)]
pub struct Sink(i32);

pub const STDOUT: Sink = Sink(1);
pub const STDERR: Sink = Sink(2);

impl Sink {
    /// Writes everything; returns false on error.
    pub fn write_all(self, mut b: &[u8]) -> bool {
        while !b.is_empty() {
            let r = sys(NR_WRITE, [self.0 as usize, b.as_ptr() as usize, b.len(), 0, 0, 0]);
            if r <= 0 {
                if r == -4 {
                    continue; // EINTR
                }
                return false;
            }
            b = &b[r as usize..];
        }
        true
    }

    pub fn close(self) {
        if self.0 > 2 {
            close(self.0);
        }
    }
}

const AF_INET: usize = 2;
/// `SOCK_STREAM` is 2 on MIPS.
const SOCK_STREAM: usize = 2;

/// Connects a TCP socket to `ip:port` (host byte order).
pub fn tcp_connect(ip: [u8; 4], port: u16) -> Result<Sink, i32> {
    let fd = sys(NR_SOCKET, [AF_INET, SOCK_STREAM, 0, 0, 0, 0]);
    if fd < 0 {
        return Err(-fd as i32);
    }
    let mut sa = [0u8; 16];
    sa[0..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
    sa[2..4].copy_from_slice(&port.to_be_bytes());
    sa[4..8].copy_from_slice(&ip);
    let r = sys(NR_CONNECT, [fd as usize, sa.as_ptr() as usize, 16, 0, 0, 0]);
    if r < 0 {
        close(fd as i32);
        return Err(-r as i32);
    }
    Ok(Sink(fd as i32))
}
