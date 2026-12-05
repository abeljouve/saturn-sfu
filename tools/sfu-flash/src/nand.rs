//! Page-level view of a serial NAND dump, with or without the out-of-band
//! (spare) area of each page.
//!
//! A dump read through the on-die ECC holds the data area only, one page of
//! `page_size` bytes after the other. A raw dump, read with the on-die ECC
//! disabled, holds each page followed by its `oob_size` spare bytes. The two
//! are told apart by their size: the number of pages of a whole device is a
//! power of two.
//!
//! This module reads both, checks the factory bad-block markers and the bad
//! block table kept on the flash by the Linux NAND layer, compares two dumps
//! page by page, and builds an image to program onto a blank chip of the same
//! type.

use std::fmt::Write as _;

use crate::bail;
use crate::error::{Error, Result};

/// Organisation of the flash array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub page_size: usize,
    pub oob_size: usize,
    pub pages_per_block: usize,
    pub oob_layout: OobLayout,
}

/// How the bytes of the spare area are used by the chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OobLayout {
    /// Winbond 2048 + 64 layout, see [`Geometry::oob_field`].
    Winbond,
    /// Not interpreted. Some chips keep their ECC parity outside of the
    /// readable spare area.
    Unknown,
}

impl Geometry {
    /// Winbond W25N01GV: 2048-byte pages, 64 spare bytes, 64 pages per block.
    pub const W25N01GV: Geometry = Geometry {
        page_size: 2048,
        oob_size: 64,
        pages_per_block: 64,
        oob_layout: OobLayout::Winbond,
    };

    pub fn raw_page_size(&self) -> usize {
        self.page_size + self.oob_size
    }

    fn check(&self) -> Result<()> {
        if self.page_size == 0 || self.pages_per_block == 0 {
            bail!("page size and pages per block must not be zero");
        }
        Ok(())
    }

    /// Role of a byte of the spare area, for the Winbond 64-byte layout: four
    /// 16-byte sections, one per 512-byte sector, each holding a bad-block
    /// marker (0-1), unprotected user bytes (2-3), ECC-protected user bytes
    /// (4-7), the ECC of the sector (8-13) and the ECC of bytes 4-13 (14-15).
    /// Other layouts are not interpreted.
    pub fn oob_field(&self, offset: usize) -> OobField {
        if self.oob_layout != OobLayout::Winbond || self.oob_size != 64 || self.page_size != 2048 {
            return OobField::Unknown;
        }
        match offset % 16 {
            0 | 1 => OobField::Marker,
            2 | 3 => OobField::UserUnprotected,
            4..=7 => OobField::UserProtected,
            _ => OobField::Ecc,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OobField {
    Marker,
    UserUnprotected,
    UserProtected,
    Ecc,
    Unknown,
}

impl OobField {
    fn name(self) -> &'static str {
        match self {
            OobField::Marker => "bad-block marker",
            OobField::UserUnprotected => "user bytes, no ECC",
            OobField::UserProtected => "user bytes, ECC protected",
            OobField::Ecc => "ECC parity",
            OobField::Unknown => "unknown role",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Data area only, as read through the on-die ECC.
    DataOnly,
    /// Each page followed by its spare area, as read with the ECC disabled.
    WithOob,
}

/// A dump, viewed page by page.
pub struct Dump<'a> {
    pub geom: Geometry,
    pub layout: Layout,
    buf: &'a [u8],
    pages: usize,
}

fn is_ff(buf: &[u8]) -> bool {
    buf.iter().all(|&b| b == 0xff)
}

fn bit_diff(a: &[u8], b: &[u8]) -> u32 {
    a.iter().zip(b).map(|(x, y)| (x ^ y).count_ones()).sum()
}

impl<'a> Dump<'a> {
    /// Recognises the layout of a whole-device dump from its size.
    pub fn new(buf: &'a [u8], geom: Geometry) -> Result<Self> {
        geom.check()?;
        let whole = |unit: usize| {
            unit != 0
                && buf.len().is_multiple_of(unit)
                && (buf.len() / unit).is_power_of_two()
                && (buf.len() / unit).is_multiple_of(geom.pages_per_block)
        };
        let layout = if geom.oob_size != 0 && whole(geom.raw_page_size()) {
            Layout::WithOob
        } else if whole(geom.page_size) {
            Layout::DataOnly
        } else {
            bail!(
                "0x{:x} bytes is neither a whole number of {}-byte pages nor of {}-byte pages \
                 with their spare area",
                buf.len(),
                geom.page_size,
                geom.raw_page_size()
            );
        };
        let unit = match layout {
            Layout::DataOnly => geom.page_size,
            Layout::WithOob => geom.raw_page_size(),
        };
        Ok(Dump {
            geom,
            layout,
            buf,
            pages: buf.len() / unit,
        })
    }

    pub fn pages(&self) -> usize {
        self.pages
    }

    pub fn blocks(&self) -> usize {
        self.pages / self.geom.pages_per_block
    }

    pub fn has_oob(&self) -> bool {
        self.layout == Layout::WithOob
    }

    fn unit(&self) -> usize {
        match self.layout {
            Layout::DataOnly => self.geom.page_size,
            Layout::WithOob => self.geom.raw_page_size(),
        }
    }

    pub fn data(&self, page: usize) -> &'a [u8] {
        let start = page * self.unit();
        &self.buf[start..start + self.geom.page_size]
    }

    pub fn oob(&self, page: usize) -> Option<&'a [u8]> {
        if !self.has_oob() {
            return None;
        }
        let start = page * self.unit() + self.geom.page_size;
        Some(&self.buf[start..start + self.geom.oob_size])
    }

    fn first_page(&self, block: usize) -> usize {
        block * self.geom.pages_per_block
    }

    fn block_pages(&self, block: usize) -> std::ops::Range<usize> {
        let first = self.first_page(block);
        first..first + self.geom.pages_per_block
    }

    /// True when every data byte of the block is 0xFF, and every spare byte
    /// too when the dump has them.
    pub fn block_is_blank(&self, block: usize) -> bool {
        self.block_pages(block)
            .all(|p| is_ff(self.data(p)) && self.oob(p).is_none_or(is_ff))
    }

    /// Blocks whose factory marker is set: a byte other than 0xFF at the
    /// start of the spare area of the first page. `None` without spare area.
    pub fn factory_bad_blocks(&self) -> Option<Vec<usize>> {
        let oob = |b: usize| self.oob(self.first_page(b));
        self.has_oob().then(|| {
            (0..self.blocks())
                .filter(|&b| oob(b).is_some_and(|o| o.first() != Some(&0xff)))
                .collect()
        })
    }

    /// Bytes of the dump in Linux erase-block order: data only.
    pub fn data_image(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pages * self.geom.page_size);
        for p in 0..self.pages {
            out.extend_from_slice(self.data(p));
        }
        out
    }

    /// Concatenated spare areas. Empty without spare area.
    pub fn oob_image(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pages * self.geom.oob_size);
        for p in 0..self.pages {
            if let Some(o) = self.oob(p) {
                out.extend_from_slice(o);
            }
        }
        out
    }
}

// --- Bad block table --------------------------------------------------------

/// Signatures of the Linux NAND bad block table, main copy and mirror.
pub const BBT_MAIN: &[u8; 4] = b"Bbt0";
pub const BBT_MIRROR: &[u8; 4] = b"1tbB";
/// The Linux layer looks for its table in this many blocks at the end.
pub const BBT_SEARCH_BLOCKS: usize = 4;
/// Spare-area offset of the signature when the table is flagged in the
/// spare area (version byte right after it).
const BBT_OOB_OFFSET: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BbtWhere {
    /// Signature and version at the start of the data area, table after them.
    Data,
    /// Signature and version in the spare area, table at the start of the data.
    Oob,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockState {
    Good,
    /// Marked bad by software during use.
    Worn,
    /// Marked bad at the factory.
    FactoryBad,
}

#[derive(Clone, Debug)]
pub struct Bbt {
    pub mirror: bool,
    pub block: usize,
    pub version: u8,
    pub location: BbtWhere,
    /// Offset of the table in the data area of the first page of `block`.
    pub table_offset: usize,
    pub states: Vec<BlockState>,
}

impl Bbt {
    pub fn name(&self) -> &'static str {
        if self.mirror { "mirror" } else { "main" }
    }

    pub fn not_good(&self) -> Vec<(usize, BlockState)> {
        self.states
            .iter()
            .enumerate()
            .filter(|(_, s)| **s != BlockState::Good)
            .map(|(b, s)| (b, *s))
            .collect()
    }
}

/// Two bits per block, low bits first; 0b11 good, 0b00 factory bad, anything
/// else worn.
fn decode_table(table: &[u8], blocks: usize) -> Option<Vec<BlockState>> {
    (table.len() * 4 >= blocks).then(|| {
        (0..blocks)
            .map(|b| match (table[b / 4] >> ((b % 4) * 2)) & 3 {
                3 => BlockState::Good,
                0 => BlockState::FactoryBad,
                _ => BlockState::Worn,
            })
            .collect()
    })
}

/// Clears the two bits of `block`, marking it factory bad.
fn mark_factory_bad(table: &mut [u8], block: usize) {
    table[block / 4] &= !(3 << ((block % 4) * 2));
}

/// Finds the bad block tables in the last blocks of the device.
pub fn find_bbts(dump: &Dump) -> Vec<Bbt> {
    let blocks = dump.blocks();
    let table_len = blocks.div_ceil(4);
    let mut found = Vec::new();
    for block in (blocks.saturating_sub(BBT_SEARCH_BLOCKS)..blocks).rev() {
        let page = dump.first_page(block);
        let data = dump.data(page);
        let hit = |sig: &[u8]| {
            if data.starts_with(sig) {
                Some((BbtWhere::Data, data[4], 5))
            } else {
                dump.oob(page)
                    .filter(|o| o.get(BBT_OOB_OFFSET..BBT_OOB_OFFSET + 4) == Some(sig))
                    .map(|o| (BbtWhere::Oob, o[BBT_OOB_OFFSET + 4], 0))
            }
        };
        for (sig, mirror) in [(&BBT_MAIN[..], false), (&BBT_MIRROR[..], true)] {
            let Some((location, version, table_offset)) = hit(sig) else {
                continue;
            };
            let Some(states) = data
                .get(table_offset..table_offset + table_len)
                .and_then(|t| decode_table(t, blocks))
            else {
                continue;
            };
            found.push(Bbt {
                mirror,
                block,
                version,
                location,
                table_offset,
                states,
            });
        }
    }
    found
}

// --- Description ------------------------------------------------------------

fn ranges(items: &[usize]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < items.len() {
        let mut j = i;
        while j + 1 < items.len() && items[j + 1] == items[j] + 1 {
            j += 1;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        if i == j {
            let _ = write!(out, "{}", items[i]);
        } else {
            let _ = write!(out, "{}-{}", items[i], items[j]);
        }
        i = j + 1;
    }
    if out.is_empty() {
        out.push_str("none");
    }
    out
}

fn layout_line(dump: &Dump) -> String {
    let g = dump.geom;
    match dump.layout {
        Layout::DataOnly => format!(
            "data only: {} pages of {} bytes, {} blocks of {} pages",
            dump.pages(),
            g.page_size,
            dump.blocks(),
            g.pages_per_block
        ),
        Layout::WithOob => format!(
            "raw: {} pages of {} + {} spare bytes, {} blocks of {} pages",
            dump.pages(),
            g.page_size,
            g.oob_size,
            dump.blocks(),
            g.pages_per_block
        ),
    }
}

/// Statistics on the spare areas of a raw dump.
#[derive(Default, Debug)]
pub struct OobStats {
    /// Pages whose spare area holds anything but 0xFF.
    pub used: usize,
    /// Per spare-byte offset: pages where that byte is not 0xFF.
    pub per_offset: Vec<usize>,
    /// Pages with data but no ECC parity: written with the ECC disabled.
    pub data_without_ecc: Vec<usize>,
    /// Pages with blank data but ECC parity: blank data written with the ECC on.
    pub ecc_without_data: Vec<usize>,
    /// Pages with something in the user fields of the spare area, factory
    /// markers of the first page of a block excepted.
    pub user_bytes: Vec<usize>,
}

pub fn oob_stats(dump: &Dump) -> Option<OobStats> {
    if !dump.has_oob() {
        return None;
    }
    let g = dump.geom;
    let mut s = OobStats {
        per_offset: vec![0; g.oob_size],
        ..Default::default()
    };
    let known = g.oob_field(0) != OobField::Unknown;
    let bad = dump.factory_bad_blocks().unwrap_or_default();
    for p in 0..dump.pages() {
        if bad.contains(&(p / g.pages_per_block)) {
            continue;
        }
        let oob = dump.oob(p).unwrap_or_default();
        if is_ff(oob) {
            if known && !is_ff(dump.data(p)) {
                s.data_without_ecc.push(p);
            }
            continue;
        }
        s.used += 1;
        let mut ecc = false;
        let mut user = false;
        for (i, &b) in oob.iter().enumerate() {
            if b == 0xff {
                continue;
            }
            s.per_offset[i] += 1;
            match g.oob_field(i) {
                OobField::Ecc => ecc = true,
                OobField::Marker if i == 0 && p % g.pages_per_block == 0 => {}
                _ => user = true,
            }
        }
        if known {
            let blank = is_ff(dump.data(p));
            if ecc && blank {
                s.ecc_without_data.push(p);
            }
            if !ecc && !blank {
                s.data_without_ecc.push(p);
            }
        }
        if user {
            s.user_bytes.push(p);
        }
    }
    Some(s)
}

fn list_pages(out: &mut String, label: &str, pages: &[usize], limit: usize) {
    if pages.is_empty() {
        return;
    }
    let shown: Vec<String> = pages.iter().take(limit).map(|p| p.to_string()).collect();
    let more = if pages.len() > limit { ", ..." } else { "" };
    let _ = writeln!(
        out,
        "  {label}: {} pages ({}{more})",
        pages.len(),
        shown.join(", ")
    );
}

/// Text report on a dump: layout, used blocks, factory markers, spare-area
/// usage and bad block tables.
pub fn describe(dump: &Dump) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "layout: {}", layout_line(dump));

    let used: Vec<usize> = (0..dump.blocks())
        .filter(|&b| !dump.block_is_blank(b))
        .collect();
    let _ = writeln!(
        out,
        "blocks holding data: {} of {} ({})",
        used.len(),
        dump.blocks(),
        ranges(&used)
    );

    match dump.factory_bad_blocks() {
        Some(bad) => {
            let _ = writeln!(
                out,
                "factory bad-block markers: {} ({})",
                bad.len(),
                ranges(&bad)
            );
        }
        None => {
            let _ = writeln!(
                out,
                "factory bad-block markers: unknown, the dump has no spare area"
            );
        }
    }

    if let Some(s) = oob_stats(dump) {
        let _ = writeln!(
            out,
            "spare areas in use: {} pages, factory bad blocks excluded",
            s.used
        );
        let mut i = 0;
        while i < s.per_offset.len() {
            let field = dump.geom.oob_field(i);
            let mut j = i;
            while j + 1 < s.per_offset.len()
                && dump.geom.oob_field(j + 1) == field
                && s.per_offset[j + 1] == s.per_offset[i]
            {
                j += 1;
            }
            if s.per_offset[i] != 0 {
                let _ = writeln!(
                    out,
                    "  bytes 0x{i:02x}-0x{j:02x} ({}): not 0xFF in {} pages",
                    field.name(),
                    s.per_offset[i]
                );
            }
            i = j + 1;
        }
        list_pages(&mut out, "data without ECC parity", &s.data_without_ecc, 8);
        list_pages(&mut out, "ECC parity on blank data", &s.ecc_without_data, 8);
        list_pages(&mut out, "user bytes in the spare area", &s.user_bytes, 8);
        let written = (0..dump.pages()).filter(|&p| !is_ff(dump.data(p))).count();
        if dump.geom.oob_field(0) != OobField::Unknown
            && written > 0
            && s.data_without_ecc.len() == written
        {
            let _ = writeln!(
                out,
                "  no written page carries ECC parity: the spare layout is probably not the \
                 one assumed (try --oob-layout none), or the dump was written with the ECC off"
            );
        }
    }

    let bbts = find_bbts(dump);
    if bbts.is_empty() {
        let _ = writeln!(
            out,
            "bad block table: none in the last {BBT_SEARCH_BLOCKS} blocks"
        );
    }
    for t in &bbts {
        let bad = t.not_good();
        let _ = writeln!(
            out,
            "bad block table ({}): block {}, version {}, signature in the {} area, \
             {} blocks not good",
            t.name(),
            t.block,
            t.version,
            match t.location {
                BbtWhere::Data => "data",
                BbtWhere::Oob => "spare",
            },
            bad.len()
        );
        for (b, s) in bad {
            let _ = writeln!(out, "  block {b}: {s:?}");
        }
    }
    if let [a, b] = bbts.as_slice() {
        let same = a.states == b.states && a.version == b.version;
        let _ = writeln!(
            out,
            "bad block tables: {}",
            if same {
                "both copies agree"
            } else {
                "the copies DIFFER"
            }
        );
    }
    if let (Some(bad), Some(t)) = (dump.factory_bad_blocks(), bbts.first()) {
        let missing: Vec<usize> = bad
            .iter()
            .copied()
            .filter(|&b| t.states[b] == BlockState::Good)
            .collect();
        if !missing.is_empty() {
            let _ = writeln!(
                out,
                "factory-marked blocks the table calls good: {}",
                ranges(&missing)
            );
        }
        let unmarked: Vec<usize> = t
            .not_good()
            .into_iter()
            .map(|(b, _)| b)
            .filter(|b| !bad.contains(b))
            .collect();
        if !unmarked.is_empty() {
            let _ = writeln!(
                out,
                "blocks the table calls bad without a factory marker: {} (markers erased, \
                 worn blocks, or a table copied from another chip)",
                ranges(&unmarked)
            );
        }
    }
    out
}

// --- Comparison -------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct PageDiff {
    pub page: usize,
    /// Differing bits in each 512-byte sector of the data area.
    pub sector_bits: Vec<u32>,
    /// Differing bits in the spare area, when both dumps have one.
    pub oob_bits: Option<u32>,
    /// One side is blank (all 0xFF) and the other is not.
    pub blank_mismatch: bool,
}

impl PageDiff {
    pub fn data_bits(&self) -> u32 {
        self.sector_bits.iter().sum()
    }
}

#[derive(Debug, Default)]
pub struct Comparison {
    pub pages: usize,
    pub compared_oob: bool,
    pub diffs: Vec<PageDiff>,
}

const SECTOR: usize = 512;

/// Compares two dumps of the same device page by page. The data areas are
/// always compared; the spare areas when both dumps have them.
pub fn compare(a: &Dump, b: &Dump) -> Result<Comparison> {
    if a.geom.page_size != b.geom.page_size || a.pages() != b.pages() {
        bail!(
            "the dumps do not have the same geometry ({} and {} pages)",
            a.pages(),
            b.pages()
        );
    }
    let compared_oob = a.has_oob() && b.has_oob();
    let mut cmp = Comparison {
        pages: a.pages(),
        compared_oob,
        diffs: Vec::new(),
    };
    for p in 0..a.pages() {
        let (da, db) = (a.data(p), b.data(p));
        let oob_bits = match (a.oob(p), b.oob(p)) {
            (Some(x), Some(y)) => Some(bit_diff(x, y)),
            _ => None,
        };
        if da == db && oob_bits.unwrap_or(0) == 0 {
            continue;
        }
        let sector_bits = da
            .chunks(SECTOR)
            .zip(db.chunks(SECTOR))
            .map(|(x, y)| bit_diff(x, y))
            .collect();
        cmp.diffs.push(PageDiff {
            page: p,
            sector_bits,
            oob_bits,
            blank_mismatch: is_ff(da) != is_ff(db),
        });
    }
    Ok(cmp)
}

/// Largest number of differing bits in one sector that still looks like a
/// bit error corrected by an on-die ECC rather than different content.
pub const BITFLIP_LIMIT: u32 = 4;

impl Comparison {
    pub fn bitflip_pages(&self) -> impl Iterator<Item = &PageDiff> {
        self.diffs.iter().filter(|d| {
            !d.blank_mismatch
                && d.sector_bits.iter().all(|&b| b <= BITFLIP_LIMIT)
                && d.data_bits() > 0
        })
    }

    pub fn content_pages(&self) -> impl Iterator<Item = &PageDiff> {
        self.diffs
            .iter()
            .filter(|d| d.blank_mismatch || d.sector_bits.iter().any(|&b| b > BITFLIP_LIMIT))
    }

    pub fn report(&self, geom: &Geometry, limit: usize) -> String {
        let mut out = String::new();
        let data_pages = self.diffs.iter().filter(|d| d.data_bits() > 0).count();
        let oob_pages = self.diffs.iter().filter(|d| d.oob_bits > Some(0)).count();
        let _ = writeln!(out, "pages compared: {}", self.pages);
        let _ = writeln!(out, "pages whose data differ: {data_pages}");
        if self.compared_oob {
            let _ = writeln!(out, "pages whose spare area differ: {oob_pages}");
        } else {
            let _ = writeln!(out, "spare areas: not compared, one dump has none");
        }
        let flips = self.bitflip_pages().count();
        let content = self.content_pages().count();
        let _ = writeln!(
            out,
            "  data differing by at most {BITFLIP_LIMIT} bits per sector (bit errors): {flips}"
        );
        let _ = writeln!(out, "  data differing in content: {content}");
        if self.diffs.is_empty() {
            let _ = writeln!(out, "the dumps are identical");
            return out;
        }
        let _ = writeln!(
            out,
            "\n  page   block  offset     sector bits          spare bits  note"
        );
        for d in self.diffs.iter().take(limit) {
            let bits: Vec<String> = d.sector_bits.iter().map(|b| b.to_string()).collect();
            let note = if d.blank_mismatch {
                "blank on one side"
            } else if d.sector_bits.iter().any(|&b| b > BITFLIP_LIMIT) {
                "content"
            } else if d.data_bits() > 0 {
                "bit errors"
            } else {
                "spare only"
            };
            let _ = writeln!(
                out,
                "  {:<6} {:<6} 0x{:08x} {:<20} {:<11} {note}",
                d.page,
                d.page / geom.pages_per_block,
                d.page * geom.page_size,
                bits.join("/"),
                d.oob_bits.map_or("-".to_string(), |b| b.to_string()),
            );
        }
        if self.diffs.len() > limit {
            let _ = writeln!(out, "  ... {} more pages", self.diffs.len() - limit);
        }
        out
    }
}

// --- Clone image ------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneFormat {
    /// Data area only, to program with the on-die ECC enabled: the chip
    /// computes fresh ECC parity.
    Data,
    /// Data and spare area, to program with the on-die ECC disabled: every
    /// byte is copied, ECC parity and markers included.
    Raw,
}

pub struct CloneInput<'a> {
    pub source: &'a Dump<'a>,
    /// Dump read through the ECC whose data replaces that of `source`.
    pub ecc_data: Option<&'a Dump<'a>>,
    /// Factory bad blocks of the chip to program.
    pub target_bad: &'a [usize],
    pub format: CloneFormat,
}

pub struct CloneImage {
    pub image: Vec<u8>,
    pub report: String,
}

/// Builds the bytes to program onto a blank chip so that it reads back as
/// the source.
///
/// Refuses whenever the copy could not be faithful: source factory markers
/// that a data image cannot carry, user bytes in the spare area that a data
/// image would drop, a bad block of the target that holds data, or a bad
/// block table that would need an update the image cannot carry.
pub fn clone_image(input: &CloneInput) -> Result<CloneImage> {
    let src = input.source;
    let g = src.geom;
    let mut report = String::new();
    let _ = writeln!(report, "source: {}", layout_line(src));

    if input.format == CloneFormat::Raw && !src.has_oob() {
        bail!("a raw image needs a source dump with its spare areas");
    }

    // Data area: from the source, or from the dump read through the ECC.
    let mut data: Vec<Vec<u8>> = (0..src.pages()).map(|p| src.data(p).to_vec()).collect();
    if let Some(ecc) = input.ecc_data {
        let cmp = compare(src, ecc).map_err(|e| e.context("--ecc-data"))?;
        if let Some(d) = cmp.content_pages().next() {
            bail!(
                "--ecc-data: page {} differs in content from the source, not by bit errors: \
                 the two dumps are not of the same flash content",
                d.page
            );
        }
        let flips: Vec<usize> = cmp.bitflip_pages().map(|d| d.page).collect();
        for &p in &flips {
            data[p] = ecc.data(p).to_vec();
        }
        let _ = writeln!(
            report,
            "data area taken from the ECC-corrected dump; {} pages had bit errors in the raw read",
            flips.len()
        );
    }

    // Factory markers of the source.
    let src_bad = src.factory_bad_blocks();
    match (&src_bad, input.format) {
        (Some(bad), CloneFormat::Data) if !bad.is_empty() => bail!(
            "the source has factory bad blocks ({}): a data image cannot reproduce their \
             markers, use the raw format",
            ranges(bad)
        ),
        (Some(bad), CloneFormat::Raw) if !bad.is_empty() => {
            let _ = writeln!(
                report,
                "source factory bad blocks {} are copied with their markers",
                ranges(bad)
            );
        }
        (None, _) => {
            let _ = writeln!(
                report,
                "warning: the source has no spare area, its factory markers are unknown; \
                 a raw read of the original settles it"
            );
        }
        _ => {}
    }

    // Spare-area content that a data image would lose.
    if input.format == CloneFormat::Data
        && let Some(s) = oob_stats(src)
    {
        if !s.user_bytes.is_empty() {
            bail!(
                "{} pages carry user bytes in their spare area (first: page {}); a data image \
                 drops them, use the raw format",
                s.user_bytes.len(),
                s.user_bytes[0]
            );
        }
        if g.oob_field(0) == OobField::Unknown && s.used > 0 {
            bail!(
                "{} pages use their spare area and its layout is unknown for this geometry; \
                 use the raw format",
                s.used
            );
        }
        if !s.ecc_without_data.is_empty() {
            let _ = writeln!(
                report,
                "note: {} pages hold blank data with ECC parity; the data image leaves them \
                 erased, which reads back the same",
                s.ecc_without_data.len()
            );
        }
    }

    // Bad blocks of the target chip.
    let mut bbts = find_bbts(src);
    let mut target_bad: Vec<usize> = input.target_bad.to_vec();
    target_bad.sort_unstable();
    target_bad.dedup();
    let mut bbt_changed = false;
    for &b in &target_bad {
        if b >= src.blocks() {
            bail!("target bad block {b} is beyond the last block");
        }
        if src_bad.as_ref().is_some_and(|s| s.contains(&b)) {
            continue;
        }
        if bbts.iter().any(|t| t.block == b) {
            bail!("target block {b} is bad and the source keeps its bad block table there");
        }
        let blank = src
            .block_pages(b)
            .all(|p| is_ff(&data[p]) && src.oob(p).is_none_or(is_ff));
        if !blank {
            bail!("target block {b} is bad and the source holds data there; use another chip");
        }
        for t in bbts.iter_mut() {
            if t.states[b] == BlockState::Good {
                if input.format == CloneFormat::Raw || t.location == BbtWhere::Oob {
                    bail!(
                        "target block {b} is bad and must be added to the bad block table, \
                         which only a data image with the table in the data area can carry"
                    );
                }
                t.states[b] = BlockState::FactoryBad;
                let page = src.first_page(t.block);
                let table = &mut data[page][t.table_offset..];
                mark_factory_bad(table, b);
                bbt_changed = true;
            }
        }
    }
    if !target_bad.is_empty() {
        let _ = writeln!(
            report,
            "target factory bad blocks: {} (blank in the source, left unprogrammed)",
            ranges(&target_bad)
        );
    }
    if bbt_changed {
        let _ = writeln!(
            report,
            "bad block table: target bad blocks added as factory bad in {} copies",
            bbts.len()
        );
    }
    if bbts.is_empty() {
        let _ = writeln!(report, "bad block table: none in the source");
    }

    // Assemble.
    let unit = match input.format {
        CloneFormat::Data => g.page_size,
        CloneFormat::Raw => g.raw_page_size(),
    };
    let mut image = Vec::with_capacity(src.pages() * unit);
    for (p, page) in data.iter().enumerate() {
        image.extend_from_slice(page);
        if input.format == CloneFormat::Raw {
            image.extend_from_slice(src.oob(p).unwrap_or_default());
        }
    }
    let skipped = image.chunks(unit).filter(|c| is_ff(c)).count();
    let _ = writeln!(
        report,
        "image: {} format, {} pages of {} bytes, 0x{:x} bytes; {} pages are blank and \
         are not programmed",
        match input.format {
            CloneFormat::Data => "data",
            CloneFormat::Raw => "raw",
        },
        src.pages(),
        unit,
        image.len(),
        skipped
    );
    Ok(CloneImage { image, report })
}

/// Parses a list of block numbers: `12,345,1000-1003`.
pub fn parse_block_list(spec: &str) -> Result<Vec<usize>> {
    let num = |s: &str| {
        let s = s.trim();
        let v = match s.strip_prefix("0x") {
            Some(h) => usize::from_str_radix(h, 16),
            None => s.parse(),
        };
        v.map_err(|_| Error::new(format!("invalid block number '{s}'")))
    };
    let mut out = Vec::new();
    for item in spec.split(',').filter(|s| !s.trim().is_empty()) {
        match item.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (num(a)?, num(b)?);
                if a > b {
                    bail!("invalid block range '{item}'");
                }
                out.extend(a..=b);
            }
            None => out.push(num(item)?),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: Geometry = Geometry {
        page_size: 2048,
        oob_size: 64,
        pages_per_block: 4,
        oob_layout: OobLayout::Winbond,
    };
    const PAGES: usize = 64; // 16 blocks

    /// A raw dump: data in blocks 0-1, the rest blank, ECC parity on written
    /// pages, a Linux bad block table in blocks 15 and 14.
    fn raw() -> Vec<u8> {
        let mut d = vec![0xffu8; PAGES * G.raw_page_size()];
        for p in 0..8 {
            let at = p * G.raw_page_size();
            d[at..at + 2048].fill(p as u8);
            for s in 0..4 {
                d[at + 2048 + 16 * s + 8..at + 2048 + 16 * s + 16].fill(0x5a);
            }
        }
        for (block, sig) in [(15, BBT_MAIN), (14, BBT_MIRROR)] {
            let at = block * 4 * G.raw_page_size();
            d[at..at + 4].copy_from_slice(sig);
            d[at + 4] = 1;
            for s in 0..4 {
                d[at + 2048 + 16 * s + 8..at + 2048 + 16 * s + 16].fill(0x33);
            }
        }
        d
    }

    fn data_only(raw: &[u8]) -> Vec<u8> {
        Dump::new(raw, G).unwrap().data_image()
    }

    #[test]
    fn detects_layout() {
        let r = raw();
        let dump = Dump::new(&r, G).unwrap();
        assert_eq!(dump.layout, Layout::WithOob);
        assert_eq!(dump.pages(), PAGES);
        assert_eq!(dump.blocks(), 16);
        let d = data_only(&r);
        let dump = Dump::new(&d, G).unwrap();
        assert_eq!(dump.layout, Layout::DataOnly);
        assert_eq!(dump.data(5)[0], 5);
        assert!(Dump::new(&d[..d.len() - 1], G).is_err());
        // The full-size W25N01GV dumps.
        assert!((138412032 / 2112usize).is_power_of_two());
        assert!(!(138412032 / 2048usize).is_power_of_two());
    }

    #[test]
    fn split_round_trip() {
        let r = raw();
        let dump = Dump::new(&r, G).unwrap();
        let (data, oob) = (dump.data_image(), dump.oob_image());
        assert_eq!(data.len(), PAGES * 2048);
        assert_eq!(oob.len(), PAGES * 64);
        let mut rebuilt = Vec::new();
        for p in 0..PAGES {
            rebuilt.extend_from_slice(&data[p * 2048..(p + 1) * 2048]);
            rebuilt.extend_from_slice(&oob[p * 64..(p + 1) * 64]);
        }
        assert_eq!(rebuilt, r);
    }

    #[test]
    fn finds_bbt_and_markers() {
        let mut r = raw();
        // Factory marker on block 9, and the table saying so.
        r[9 * 4 * G.raw_page_size() + 2048] = 0;
        r.chunks_mut(G.raw_page_size())
            .skip(9 * 4)
            .take(4)
            .for_each(|c| c.fill(0));
        for block in [15, 14] {
            let at = block * 4 * G.raw_page_size();
            mark_factory_bad(&mut r[at + 5..at + 9], 9);
        }
        let dump = Dump::new(&r, G).unwrap();
        assert_eq!(dump.factory_bad_blocks(), Some(vec![9]));
        let bbts = find_bbts(&dump);
        assert_eq!(bbts.len(), 2);
        assert_eq!((bbts[0].block, bbts[0].mirror), (15, false));
        assert_eq!((bbts[1].block, bbts[1].mirror), (14, true));
        assert_eq!(bbts[0].not_good(), vec![(9, BlockState::FactoryBad)]);
        let text = describe(&dump);
        assert!(text.contains("factory bad-block markers: 1 (9)"), "{text}");
        assert!(text.contains("both copies agree"), "{text}");
    }

    #[test]
    fn table_encoding() {
        let mut t = [0xffu8; 4];
        mark_factory_bad(&mut t, 5);
        assert_eq!(t, [0xff, 0xf3, 0xff, 0xff]);
        let states = decode_table(&[0xff, 0xf7, 0xff, 0xff], 16).unwrap();
        assert_eq!(states[5], BlockState::Worn);
        assert_eq!(states[4], BlockState::Good);
    }

    #[test]
    fn oob_statistics() {
        let mut r = raw();
        // User byte on page 2, data without parity on page 20.
        r[2 * G.raw_page_size() + 2048 + 4] = 0x12;
        r[20 * G.raw_page_size()] = 0;
        let dump = Dump::new(&r, G).unwrap();
        let s = oob_stats(&dump).unwrap();
        assert_eq!(s.user_bytes, vec![2]);
        assert_eq!(s.data_without_ecc, vec![20]);
        // Blank data with parity: the two table pages carry data, so none.
        assert!(s.ecc_without_data.is_empty());
    }

    #[test]
    fn compares_pages() {
        let a = raw();
        let mut b = a.clone();
        b[3 * G.raw_page_size() + 700] ^= 0x01; // one bit flip, sector 1
        b[6 * G.raw_page_size() + 10] ^= 0xff; // eight bits, content
        b[7 * G.raw_page_size() + 2048 + 9] ^= 0x10; // spare only
        let (da, db) = (Dump::new(&a, G).unwrap(), Dump::new(&b, G).unwrap());
        let cmp = compare(&da, &db).unwrap();
        assert_eq!(cmp.diffs.len(), 3);
        assert_eq!(cmp.diffs[0].sector_bits, vec![0, 1, 0, 0]);
        assert_eq!(cmp.bitflip_pages().count(), 1);
        assert_eq!(cmp.content_pages().count(), 1);
        assert_eq!(cmp.diffs[2].oob_bits, Some(1));
        let text = cmp.report(&G, 10);
        assert!(text.contains("pages whose data differ: 2"), "{text}");
        // Raw against data only: spare areas are not compared.
        let d = data_only(&a);
        let dd = Dump::new(&d, G).unwrap();
        let cmp = compare(&da, &dd).unwrap();
        assert!(!cmp.compared_oob);
        assert!(cmp.diffs.is_empty());
    }

    #[test]
    fn clone_data_and_raw() {
        let r = raw();
        let src = Dump::new(&r, G).unwrap();
        let data = clone_image(&CloneInput {
            source: &src,
            ecc_data: None,
            target_bad: &[],
            format: CloneFormat::Data,
        })
        .unwrap();
        assert_eq!(data.image, src.data_image());
        let raw_img = clone_image(&CloneInput {
            source: &src,
            ecc_data: None,
            target_bad: &[],
            format: CloneFormat::Raw,
        })
        .unwrap();
        assert_eq!(raw_img.image, r);
    }

    #[test]
    fn clone_takes_corrected_data() {
        let clean = raw();
        let mut flipped = clean.clone();
        flipped[G.raw_page_size() + 3] ^= 0x04;
        let src = Dump::new(&flipped, G).unwrap();
        let ecc_bytes = data_only(&clean);
        let ecc = Dump::new(&ecc_bytes, G).unwrap();
        let out = clone_image(&CloneInput {
            source: &src,
            ecc_data: Some(&ecc),
            target_bad: &[],
            format: CloneFormat::Raw,
        })
        .unwrap();
        assert_eq!(out.image, clean);
        assert!(
            out.report.contains("1 pages had bit errors"),
            "{}",
            out.report
        );

        // Different content is refused.
        let mut other = ecc_bytes.clone();
        other[5 * 2048..5 * 2048 + 16].fill(0);
        let other = Dump::new(&other, G).unwrap();
        assert!(
            clone_image(&CloneInput {
                source: &src,
                ecc_data: Some(&other),
                target_bad: &[],
                format: CloneFormat::Raw,
            })
            .is_err()
        );
    }

    #[test]
    fn clone_target_bad_blocks() {
        let r = raw();
        let src = Dump::new(&r, G).unwrap();
        let input = |bad: &'static [usize], format| CloneInput {
            source: &src,
            ecc_data: None,
            target_bad: bad,
            format,
        };
        // A bad block where the source is blank: the tables are updated.
        let out = clone_image(&input(&[10], CloneFormat::Data)).unwrap();
        let img = Dump::new(&out.image, G).unwrap();
        let bbts = find_bbts(&img);
        assert_eq!(bbts.len(), 2);
        for t in &bbts {
            assert_eq!(t.not_good(), vec![(10, BlockState::FactoryBad)]);
        }
        // Not possible in raw format: the table page would lose its ECC.
        assert!(clone_image(&input(&[10], CloneFormat::Raw)).is_err());
        // A bad block where the source holds data, or holds the table.
        assert!(clone_image(&input(&[1], CloneFormat::Data)).is_err());
        assert!(clone_image(&input(&[15], CloneFormat::Data)).is_err());
    }

    #[test]
    fn clone_refuses_lossy_data_image() {
        let mut r = raw();
        r[2 * G.raw_page_size() + 2048 + 4] = 0x12; // user byte
        let src = Dump::new(&r, G).unwrap();
        let data = |src| CloneInput {
            source: src,
            ecc_data: None,
            target_bad: &[],
            format: CloneFormat::Data,
        };
        assert!(clone_image(&data(&src)).is_err());

        let mut r = raw();
        r[12 * 4 * G.raw_page_size() + 2048] = 0; // factory marker
        let src = Dump::new(&r, G).unwrap();
        assert!(clone_image(&data(&src)).is_err());
        let raw_out = clone_image(&CloneInput {
            format: CloneFormat::Raw,
            ..data(&src)
        })
        .unwrap();
        assert_eq!(raw_out.image, r);
    }

    #[test]
    fn block_lists() {
        assert_eq!(
            parse_block_list("3, 7-9,0x10").unwrap(),
            vec![3, 7, 8, 9, 16]
        );
        assert!(parse_block_list("9-7").is_err());
        assert!(parse_block_list("x").is_err());
        assert_eq!(ranges(&[1, 2, 3, 7, 9, 10]), "1-3, 7, 9-10");
    }
}
