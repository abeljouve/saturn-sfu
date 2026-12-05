//! Rebuilds memory ranges from the console output of the `dump` payload.
//!
//! Any number of logs can be given, for instance the log of a first dump
//! and the log of a second, narrower one that read again what the first
//! missed. Damaged lines are dropped (their CRC fails); what each range still
//! lacks is reported, with the `go` command lines that would read it again.

use std::collections::BTreeMap;

use sfu_payload_common::crc32::Crc32;
use sfu_payload_common::dumpline::{LINE_BYTES, Record, decode_hex, parse_line};

/// Everything decoded from the logs.
#[derive(Default)]
pub struct Collected {
    /// Data records: address to bytes.
    pub data: BTreeMap<u32, Vec<u8>>,
    /// Unreadable records: address to (length, cause, epc).
    pub unreadable: BTreeMap<u32, (u32, u32, u32)>,
    /// Ranges announced by `#R` or `#E`: start to length.
    pub ranges: BTreeMap<u32, u32>,
    /// `#E` records: start to (length, crc, unreadable bytes).
    pub ends: BTreeMap<u32, Vec<(u32, u32, u32)>>,
    /// Addresses at which a dump was interrupted.
    pub aborted: Vec<u32>,
    /// Lines that looked like records but failed their check.
    pub rejected: usize,
    /// Addresses read twice with different contents.
    pub conflicts: Vec<u32>,
}

impl Collected {
    /// Adds the lines of one log. Lines may end in `\n` or `\r\n`, and
    /// carry console noise before the record.
    pub fn add_log(&mut self, log: &[u8]) {
        for line in log.split(|&c| c == b'\n') {
            let rec = parse_line(line);
            match rec {
                Some(Record::Data { addr, hex }) => {
                    let mut buf = [0u8; LINE_BYTES];
                    let n = decode_hex(hex, &mut buf);
                    let bytes = buf[..n].to_vec();
                    if let Some(old) = self.data.get(&addr) {
                        if *old != bytes {
                            self.conflicts.push(addr);
                        }
                    }
                    self.data.insert(addr, bytes);
                }
                Some(Record::Unreadable { addr, len, cause, epc }) => {
                    self.unreadable.insert(addr, (len, cause, epc));
                }
                Some(Record::RangeStart { start, len }) => {
                    self.ranges.insert(start, len);
                }
                Some(Record::RangeEnd { start, len, crc, bad }) => {
                    self.ranges.insert(start, len);
                    self.ends.entry(start).or_default().push((len, crc, bad));
                }
                Some(Record::Aborted { addr }) => self.aborted.push(addr),
                None => {
                    // Count damaged records: lines with a marker and a
                    // plausible length that did not decode.
                    if looks_like_record(trim(line)) {
                        self.rejected += 1;
                    }
                }
            }
        }
    }

    /// Assembles one range.
    pub fn range(&self, start: u32, len: u32) -> RangeImage {
        let mut bytes = vec![0xffu8; len as usize];
        let mut have = vec![false; len as usize];
        let mut bad = vec![false; len as usize];
        let end = start as u64 + len as u64;
        for (&a, d) in self.data.range(start..) {
            if a as u64 >= end {
                break;
            }
            let o = (a - start) as usize;
            let n = d.len().min(len as usize - o);
            bytes[o..o + n].copy_from_slice(&d[..n]);
            have[o..o + n].iter_mut().for_each(|h| *h = true);
        }
        for (&a, &(l, _, _)) in self.unreadable.range(start..) {
            if a as u64 >= end {
                break;
            }
            let o = (a - start) as usize;
            let n = (l as usize).min(len as usize - o);
            for k in o..o + n {
                if !have[k] {
                    bad[k] = true;
                }
            }
        }
        let missing = intervals(start, &have, &bad, |h, b| !h && !b);
        let unreadable = intervals(start, &have, &bad, |_, b| b);
        // CRC of the readable bytes, in address order, as the payload
        // computes it.
        let mut crc = Crc32::new();
        for k in 0..len as usize {
            if have[k] {
                crc.update(&bytes[k..k + 1]);
            }
        }
        let crc = crc.finish();
        let bad_bytes = bad.iter().filter(|&&b| b).count() as u32;
        let end_check = self.ends.get(&start).map(|v| {
            v.iter().any(|&(l, c, b)| l == len && c == crc && b == bad_bytes)
        });
        RangeImage { start, len, bytes, missing, unreadable, crc, end_check }
    }
}

/// A line shaped like a record (marker, then a CRC field at the end) that
/// failed to decode: a damaged record, as opposed to console text.
fn looks_like_record(l: &[u8]) -> bool {
    let hex = |c: &u8| c.is_ascii_hexdigit();
    if l.len() < 18 || l[l.len() - 9] != b' ' || !l[l.len() - 8..].iter().all(hex) {
        return false;
    }
    l.windows(3).any(|w| matches!(w, [b'#', b'R' | b'E' | b'A', b' ']) || (matches!(w[0], b':' | b'!') && hex(&w[1]) && hex(&w[2])))
}

fn trim(l: &[u8]) -> &[u8] {
    let mut l = l;
    while let [rest @ .., b'\r' | b' '] = l {
        l = rest;
    }
    l
}

fn intervals(start: u32, have: &[bool], bad: &[bool], f: impl Fn(bool, bool) -> bool) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut k = 0;
    while k < have.len() {
        if f(have[k], bad[k]) {
            let s = k;
            while k < have.len() && f(have[k], bad[k]) {
                k += 1;
            }
            out.push((start + s as u32, (k - s) as u32));
        } else {
            k += 1;
        }
    }
    out
}

pub struct RangeImage {
    pub start: u32,
    pub len: u32,
    /// Missing and unreadable bytes are 0xff.
    pub bytes: Vec<u8>,
    pub missing: Vec<(u32, u32)>,
    pub unreadable: Vec<(u32, u32)>,
    pub crc: u32,
    /// `Some(true)` when an end record of the payload matches the assembled
    /// range (length, CRC and unreadable count); `None` without end record.
    pub end_check: Option<bool>,
}

impl RangeImage {
    pub fn complete(&self) -> bool {
        self.missing.is_empty()
    }

    /// `go` argument lists that would read the missing parts again.
    pub fn retry_args(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut n = 0;
        for &(a, l) in &self.missing {
            // Round to whole words.
            let a4 = a & !3;
            let l4 = ((a + l + 3) & !3) - a4;
            cur += &format!(" {a4:08x} {l4:x}");
            n += 1;
            if n == 8 {
                out.push(cur.trim().to_string());
                cur.clear();
                n = 0;
            }
        }
        if !cur.is_empty() {
            out.push(cur.trim().to_string());
        }
        out
    }

    pub fn report(&self) -> String {
        let mut s = format!(
            "range {:08x} + {:#x}: {} bytes read, crc32 {:08x}",
            self.start,
            self.len,
            self.len as usize
                - self.missing.iter().map(|m| m.1 as usize).sum::<usize>()
                - self.unreadable.iter().map(|m| m.1 as usize).sum::<usize>(),
            self.crc
        );
        s += match self.end_check {
            Some(true) => ", matches the end record of the payload\n",
            Some(false) => ", DOES NOT match any end record of the payload\n",
            None => ", no end record (dump interrupted?)\n",
        };
        for &(a, l) in &self.unreadable {
            s += &format!("  unreadable {a:08x} + {l:#x} (read raised an exception)\n");
        }
        for &(a, l) in &self.missing {
            s += &format!("  missing    {a:08x} + {l:#x}\n");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sfu_payload_common::dumpline::LineBuf;

    fn make_log(start: u32, data: &[u8], unreadable: Option<u32>) -> Vec<u8> {
        let mut lb = LineBuf::new();
        let mut log = Vec::new();
        log.extend_from_slice(b"Oscar# go a2030000 x\r\n## Starting application at 0xA2030000 ...\r\n");
        log.extend_from_slice(lb.range_start(start, data.len() as u32));
        let mut crc = Crc32::new();
        let mut bad = 0;
        for (k, chunk) in data.chunks(LINE_BYTES).enumerate() {
            let a = start + (k * LINE_BYTES) as u32;
            if Some(a) == unreadable {
                log.extend_from_slice(lb.unreadable(a, chunk.len() as u32, 0x1c, 0xa203_0100));
                bad += chunk.len() as u32;
            } else {
                crc.update(chunk);
                log.extend_from_slice(lb.data(a, chunk));
            }
        }
        log.extend_from_slice(lb.range_end(start, data.len() as u32, crc.finish(), bad));
        log
    }

    /// Simple deterministic generator for the noise.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
    }

    #[test]
    fn clean_log() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let mut c = Collected::default();
        c.add_log(&make_log(0xbfc0_0000, &data, None));
        let r = c.range(0xbfc0_0000, 1000);
        assert!(r.complete());
        assert_eq!(r.bytes, data);
        assert_eq!(r.end_check, Some(true));
        assert_eq!(c.rejected, 0);
    }

    #[test]
    fn transmission_errors_then_retry() {
        let data: Vec<u8> = (0..4096u32).map(|i| (i ^ (i >> 5)) as u8).collect();
        let log = make_log(0xba00_0000, &data, Some(0xba00_0040));
        // Corrupt the stream: flipped bits, dropped bytes, inserted noise,
        // a truncated line, as a noisy serial link would.
        let mut rng = Lcg(42);
        let mut noisy = Vec::new();
        for &b in &log {
            let r = rng.next() % 1000;
            match r {
                0..=2 => noisy.push(b ^ (1 << (rng.next() % 8))),
                3 => {}
                4 => {
                    noisy.push(b);
                    noisy.push(b'~');
                }
                _ => noisy.push(b),
            }
        }
        let mut c = Collected::default();
        c.add_log(&noisy);
        let r = c.range(0xba00_0000, 4096);
        assert!(!r.complete(), "the noise should have destroyed some lines");
        assert!(c.rejected > 0);
        // Whatever was accepted is right.
        for (k, (&got, &want)) in r.bytes.iter().zip(&data).enumerate() {
            let a = 0xba00_0000 + k as u32;
            let missing = r.missing.iter().any(|&(s, l)| (s..s + l).contains(&a));
            let bad = r.unreadable.iter().any(|&(s, l)| (s..s + l).contains(&a));
            if !missing && !bad {
                assert_eq!(got, want, "wrong byte accepted at {a:#x}");
            }
        }
        assert_eq!(r.unreadable, vec![(0xba00_0040, 32)]);
        // Read again what is missing, on a clean link this time.
        let args = r.retry_args();
        assert!(!args.is_empty());
        for a in &args {
            let parts: Vec<&str> = a.split(' ').collect();
            for pair in parts.chunks(2) {
                let s = u32::from_str_radix(pair[0], 16).unwrap();
                let l = u32::from_str_radix(pair[1], 16).unwrap();
                let o = (s - 0xba00_0000) as usize;
                c.add_log(&make_log(s, &data[o..o + l as usize], None));
            }
        }
        let r = c.range(0xba00_0000, 4096);
        assert!(r.complete(), "{}", r.report());
        let mut expect = data.clone();
        expect[0x40..0x60].fill(0xff);
        assert_eq!(r.bytes, expect);
        assert!(c.conflicts.is_empty());
    }
}
