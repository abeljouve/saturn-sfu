//! Serial loader, offered for one second after the banner, so that a test
//! stage can be sent over the console without writing the flash.
//!
//! The stage prints `CSLD>`. The host then sends `CSLD`, a little-endian
//! address A and length L, L bytes, and the 32-bit sum of those bytes. A
//! must be 4-aligned and A..A+L inside 0x98000000-0x98054fff, below this
//! stage. The reply is `OK` and a jump to A with a0 = A, or `E` and a new
//! prompt. Any other first byte, or none, resumes the normal boot.

use crate::console::{self, print, println};
use crate::rt;

const WINDOW: core::ops::Range<u32> = 0x9800_0000..0x9805_5000;
const WAIT_US: u32 = 1_000_000;

fn word() -> u32 {
    let mut b = [0u8; 4];
    for x in b.iter_mut() {
        *x = console::getb();
    }
    u32::from_le_bytes(b)
}

pub fn offer() {
    print!("CSLD>");
    console::flush();
    let first = console::getb_timeout(WAIT_US);
    println!("");
    if first != Some(b'C') {
        return;
    }
    let mut magic_ok = true;
    for want in [b'S', b'L', b'D'] {
        if console::getb_timeout(WAIT_US) != Some(want) {
            magic_ok = false;
        }
    }
    if !magic_ok {
        println!("serial loader: bad header, booting");
        return;
    }
    loop {
        let addr = word();
        let len = word();
        let end = addr.checked_add(len);
        let fits = addr % 4 == 0 && WINDOW.contains(&addr) && end.is_some_and(|e| e <= WINDOW.end);
        let mut sum = 0u32;
        // Uncached view of the SRAM: nothing to write back before the jump.
        for i in 0..len {
            let b = console::getb();
            sum = sum.wrapping_add(b as u32);
            if fits {
                // SAFETY: inside the window, below this stage.
                unsafe { core::ptr::write_volatile(((addr + i) | 0x2000_0000) as *mut u8, b) };
            }
        }
        let want = word();
        if fits && sum == want {
            print!("OK\n");
            console::flush();
            // SAFETY: the host sent a program for this address.
            unsafe { rt::jump_uncached_image(addr, addr) }
        }
        print!("E\n");
        print!("CSLD>");
        // Wait for the next header.
        while console::getb() != b'C' {}
        for _ in 0..3 {
            console::getb();
        }
    }
}
