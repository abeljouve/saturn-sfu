//! Receiver of the network flash backup sent by `sfu-probe mtd`.
//!
//! Writes one file per partition, `mtd<n>-<name>.bin`, and, when the board
//! reported the offset of every partition, `flash.bin`: the partitions at
//! their offsets, 0xff elsewhere (the reference dump format: data area only,
//! no out-of-band bytes). `report.txt` lists bad blocks, ECC events, read
//! errors and the digests, checked against those computed on the board.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use sfu_payload_common::crc32::Crc32;
use sfu_payload_common::netdump::{self, FrameType, HEADER_LEN, word};
use sfu_payload_common::sha256::Sha256;

#[derive(Default, Debug)]
pub struct Partition {
    pub index: u32,
    pub name: String,
    pub size: u32,
    pub erasesize: u32,
    pub writesize: u32,
    pub oobsize: u32,
    pub mtd_type: u32,
    pub offset: Option<u32>,
    pub data: Vec<u8>,
    pub received: Vec<bool>,
    pub bad_blocks: Vec<u32>,
    /// (offset, length, corrected, failed)
    pub ecc: Vec<(u32, u32, u32, u32)>,
    /// (offset, length, errno)
    pub read_errors: Vec<(u32, u32, u32)>,
    /// (bytes, crc32, sha256) announced by the board.
    pub end: Option<(u32, u32, [u8; 32])>,
}

impl Partition {
    /// Digests of the received bytes, in offset order, as the board
    /// computes them over what it sent.
    pub fn digests(&self) -> (u32, [u8; 32]) {
        let mut c = Crc32::new();
        let mut s = Sha256::new();
        let mut k = 0;
        while k < self.data.len() {
            if self.received[k] {
                let start = k;
                while k < self.data.len() && self.received[k] {
                    k += 1;
                }
                c.update(&self.data[start..k]);
                s.update(&self.data[start..k]);
            } else {
                k += 1;
            }
        }
        (c.finish(), s.finish())
    }

    pub fn verified(&self) -> bool {
        match self.end {
            Some((_, crc, sha)) => self.digests() == (crc, sha),
            None => false,
        }
    }

    pub fn complete(&self) -> bool {
        self.received.iter().all(|&r| r) && self.verified()
    }
}

#[derive(Default, Debug)]
pub struct Backup {
    pub hello: String,
    pub parts: BTreeMap<u32, Partition>,
    pub ended: bool,
    pub bad_frames: u32,
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads frames until the end frame or the end of the stream.
pub fn receive(mut r: impl Read, mut progress: impl FnMut(&Backup)) -> io::Result<Backup> {
    let mut b = Backup::default();
    loop {
        let mut h = [0u8; HEADER_LEN];
        match r.read_exact(&mut h) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
        let Some(hd) = netdump::parse_header(&h) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad frame magic: stream out of sync"));
        };
        if hd.len as usize > netdump::MAX_PAYLOAD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
        }
        let mut p = vec![0u8; hd.len as usize];
        r.read_exact(&mut p)?;
        if sfu_payload_common::crc32::crc32(&p) != hd.crc {
            b.bad_frames += 1;
            continue;
        }
        let w = |i| word(&p, i).unwrap_or(0);
        match FrameType::from_u32(hd.frame_type) {
            Some(FrameType::Hello) => b.hello = String::from_utf8_lossy(&p).into_owned(),
            Some(FrameType::PartBegin) if p.len() >= 28 => {
                let size = w(1);
                let part = Partition {
                    index: w(0),
                    size,
                    erasesize: w(2),
                    writesize: w(3),
                    oobsize: w(4),
                    mtd_type: w(5),
                    offset: if w(6) == u32::MAX { None } else { Some(w(6)) },
                    name: String::from_utf8_lossy(&p[28..]).into_owned(),
                    data: vec![0xff; size as usize],
                    received: vec![false; size as usize],
                    ..Default::default()
                };
                b.parts.insert(part.index, part);
            }
            Some(FrameType::Data) if p.len() >= 8 => {
                if let Some(part) = b.parts.get_mut(&w(0)) {
                    let off = w(1) as usize;
                    let d = &p[8..];
                    if off + d.len() <= part.data.len() {
                        part.data[off..off + d.len()].copy_from_slice(d);
                        part.received[off..off + d.len()].iter_mut().for_each(|x| *x = true);
                    } else {
                        b.bad_frames += 1;
                    }
                }
                progress(&b);
            }
            Some(FrameType::BadBlock) => {
                if let Some(part) = b.parts.get_mut(&w(0)) {
                    part.bad_blocks.push(w(1));
                }
            }
            Some(FrameType::Ecc) => {
                if let Some(part) = b.parts.get_mut(&w(0)) {
                    part.ecc.push((w(1), w(2), w(3), w(4)));
                }
            }
            Some(FrameType::ReadError) => {
                if let Some(part) = b.parts.get_mut(&w(0)) {
                    part.read_errors.push((w(1), w(2), w(3)));
                }
            }
            Some(FrameType::PartEnd) if p.len() >= 44 => {
                if let Some(part) = b.parts.get_mut(&w(0)) {
                    let mut sha = [0u8; 32];
                    sha.copy_from_slice(&p[12..44]);
                    part.end = Some((w(1), w(2), sha));
                }
            }
            Some(FrameType::End) => {
                b.ended = true;
                break;
            }
            _ => b.bad_frames += 1,
        }
    }
    Ok(b)
}

fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Writes the files of a backup into `dir` (which must be empty or absent)
/// and returns the report text.
pub fn write(b: &Backup, dir: &Path) -> io::Result<String> {
    if dir.exists() && fs::read_dir(dir)?.next().is_some() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "output directory is not empty"));
    }
    fs::create_dir_all(dir)?;
    let mut rep = String::new();
    rep += &format!("board: {}\n", b.hello.trim());
    rep += &format!("backup {}\n", if b.ended { "complete (end frame received)" } else { "INTERRUPTED" });
    if b.bad_frames > 0 {
        rep += &format!("frames with a bad CRC or out of range: {}\n", b.bad_frames);
    }
    for p in b.parts.values() {
        let file = format!("mtd{}-{}.bin", p.index, safe_name(&p.name));
        fs::File::create(dir.join(&file))?.write_all(&p.data)?;
        let (crc, sha) = p.digests();
        rep += &format!(
            "\nmtd{} {:?}: {} bytes, erase block {:#x}, page {:#x}, oob {}, offset {}\n  file {}\n",
            p.index,
            p.name,
            p.size,
            p.erasesize,
            p.writesize,
            p.oobsize,
            p.offset.map(|o| format!("{o:#x}")).unwrap_or_else(|| "unknown".into()),
            file
        );
        rep += &format!("  crc32 {crc:08x}, sha256 {}\n", hex(&sha));
        rep += match (p.end, p.verified()) {
            (None, _) => "  NO END FRAME: partition incomplete\n".to_string(),
            (Some(_), true) => "  digests match those computed on the board\n".to_string(),
            (Some((_, c, s)), false) => format!("  DIGESTS DIFFER from the board: crc32 {c:08x}, sha256 {}\n", hex(&s)),
        }
        .as_str();
        let missing = p.received.iter().filter(|&&r| !r).count();
        if missing > 0 {
            rep += &format!("  {missing} bytes not received (0xff in the file)\n");
        }
        for bb in &p.bad_blocks {
            rep += &format!("  bad block at {bb:#x}\n");
        }
        for (o, l, c, f) in &p.ecc {
            rep += &format!("  ECC at {o:#x}+{l:#x}: {c} corrected, {f} uncorrectable\n");
        }
        for (o, l, e) in &p.read_errors {
            rep += &format!("  read error at {o:#x}+{l:#x}: errno {e}\n");
        }
    }
    let all_offsets = !b.parts.is_empty() && b.parts.values().all(|p| p.offset.is_some());
    if all_offsets {
        let end = b.parts.values().map(|p| p.offset.unwrap() as usize + p.data.len()).max().unwrap();
        let mut img = vec![0xffu8; end];
        for p in b.parts.values() {
            let o = p.offset.unwrap() as usize;
            img[o..o + p.data.len()].copy_from_slice(&p.data);
        }
        fs::File::create(dir.join("flash.bin"))?.write_all(&img)?;
        let sha = sfu_payload_common::sha256::sha256(&img);
        rep += &format!(
            "\nflash.bin: {end:#x} bytes, partitions at their offsets, 0xff elsewhere; sha256 {}\n",
            hex(&sha)
        );
        rep += "  bytes after the last partition are not covered: a full-size image needs another source\n";
    } else {
        rep += "\nflash.bin not written: partition offsets unknown (sysfs offset missing)\n";
    }
    fs::write(dir.join("report.txt"), &rep)?;
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sfu_payload_common::netdump::header2;

    fn frame(out: &mut Vec<u8>, t: FrameType, words: &[u32], data: &[u8]) {
        let fixed: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        out.extend_from_slice(&header2(t, &fixed, data));
        out.extend_from_slice(&fixed);
        out.extend_from_slice(data);
    }

    #[test]
    fn stream_round_trip_with_a_damaged_frame() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i * 13 >> 3) as u8).collect();
        let mut s = Vec::new();
        frame(&mut s, FrameType::Hello, &[], b"test");
        let mut begin: Vec<u8> = [3u32, data.len() as u32, 0x20000, 0x800, 64, 4, 0x500000]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        begin.extend_from_slice(b"image0");
        s.extend_from_slice(&netdump::header(FrameType::PartBegin, &begin));
        s.extend_from_slice(&begin);
        let mut sha = Sha256::new();
        let mut crc = Crc32::new();
        for (k, chunk) in data.chunks(65536).enumerate() {
            sha.update(chunk);
            crc.update(chunk);
            frame(&mut s, FrameType::Data, &[3, (k * 65536) as u32], chunk);
        }
        frame(&mut s, FrameType::BadBlock, &[3, 0x20000], &[]);
        frame(&mut s, FrameType::Ecc, &[3, 0, 65536, 2, 0], &[]);
        let digest = sha.finish();
        frame(&mut s, FrameType::PartEnd, &[3, data.len() as u32, crc.finish()], &digest);
        frame(&mut s, FrameType::End, &[1], &[]);

        let b = receive(&s[..], |_| {}).unwrap();
        assert!(b.ended);
        let p = &b.parts[&3];
        assert!(p.complete());
        assert_eq!(p.data, data);
        assert_eq!(p.bad_blocks, vec![0x20000]);

        // Damage one data byte: the frame is dropped, the partition is
        // reported incomplete, and the digests no longer match.
        let mut bad = s.clone();
        let pos = s.len() / 2;
        bad[pos] ^= 0x40;
        let b = receive(&bad[..], |_| {}).unwrap();
        assert_eq!(b.bad_frames, 1);
        assert!(!b.parts[&3].complete());

        let dir = std::env::temp_dir().join(format!("netrx-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let rep = write(&receive(&s[..], |_| {}).unwrap(), &dir).unwrap();
        assert!(rep.contains("digests match"));
        let flash = fs::read(dir.join("flash.bin")).unwrap();
        assert_eq!(&flash[0x500000..], &data[..]);
        assert!(flash[..0x500000].iter().all(|&b| b == 0xff));
        fs::remove_dir_all(&dir).unwrap();
    }
}
