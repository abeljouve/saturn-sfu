//! Text output without `core::fmt`, which would triple the size of a payload.

use sfu_payload_common::HEX;

pub trait Out {
    /// Writes bytes as they are.
    fn bytes(&mut self, b: &[u8]);

    /// End of line: `\r\n` on a raw UART, `\n` on Linux.
    fn nl(&mut self) {
        self.bytes(b"\r\n");
    }

    fn s(&mut self, s: &str) -> &mut Self
    where
        Self: Sized,
    {
        self.bytes(s.as_bytes());
        self
    }

    /// Eight hexadecimal digits, no prefix.
    fn hex(&mut self, v: u32) -> &mut Self
    where
        Self: Sized,
    {
        self.hexn(v, 8)
    }

    /// `digits` hexadecimal digits.
    fn hexn(&mut self, v: u32, digits: u32) -> &mut Self
    where
        Self: Sized,
    {
        let mut b = [0u8; 8];
        let d = digits.min(8) as usize;
        for i in 0..d {
            b[d - 1 - i] = HEX[((v >> (4 * i)) & 15) as usize];
        }
        self.bytes(&b[..d]);
        self
    }

    /// `0x` and eight digits.
    fn x(&mut self, v: u32) -> &mut Self
    where
        Self: Sized,
    {
        self.bytes(b"0x");
        self.hex(v)
    }

    fn dec(&mut self, v: u32) -> &mut Self
    where
        Self: Sized,
    {
        self.dec64(v as u64)
    }

    fn dec64(&mut self, mut v: u64) -> &mut Self
    where
        Self: Sized,
    {
        let mut b = [0u8; 20];
        let mut i = b.len();
        loop {
            i -= 1;
            b[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.bytes(&b[i..]);
        self
    }

    /// Decimal, right-aligned in `width` columns.
    fn decw(&mut self, v: u32, width: usize) -> &mut Self
    where
        Self: Sized,
    {
        let mut n = 1;
        let mut t = v;
        while t >= 10 {
            t /= 10;
            n += 1;
        }
        for _ in n..width {
            self.bytes(b" ");
        }
        self.dec(v)
    }

    /// `s` padded with spaces to `width` columns.
    fn pad(&mut self, s: &str, width: usize) -> &mut Self
    where
        Self: Sized,
    {
        self.bytes(s.as_bytes());
        for _ in s.len()..width {
            self.bytes(b" ");
        }
        self
    }

    fn ln(&mut self) -> &mut Self
    where
        Self: Sized,
    {
        self.nl();
        self
    }
}
