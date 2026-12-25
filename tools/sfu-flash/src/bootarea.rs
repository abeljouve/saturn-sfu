//! Builds the bootloader area of the flash (`ssb`) from nothing: partition
//! table, and one firmware image package with a BL2, its certificate and a
//! U-Boot, in two copies.
//!
//! The boot ROM (BL1) only starts a BL2 whose certificate chains to the key
//! digest in the one-time-programmable memory. It also has two defects in
//! the way it reads the partition table: no bound on the number of entries,
//! and no check of a signature or a CRC. The table made here uses them on
//! the reference unit:
//!
//! - BL1 stores each entry of the firmware package type in an array of three
//!   slots of 0x58 bytes, and the entry counter follows the array. The
//!   fourth entry of the table (slot 3) replaces the counter with its start
//!   offset, a multiple of 512 of our choice, plus one.
//! - The next entries go to `array + counter * 0x58`, modulo 2^32. The
//!   counter is chosen so that they walk through a page of the SRAM that
//!   nothing uses, seen through the uncached segment, just below the copy
//!   of the OTP that BL1 made there.
//! - The last entry has another type: BL1 copies its name and nothing else.
//!   The name falls on bytes 0x80 to 0x89 of that copy and sets the flag
//!   that makes BL1 accept a certificate signed with any key.
//!
//! The OTP itself is never written. Two rules keep it so, and nothing here
//! lets a caller break them: the name never sets the bit next to the flag,
//! which allows BL1 to raise the anti-rollback counters, and the counter of
//! the certificate is zero.

use crate::error::{Error, Result};
use crate::{bail, crc32, der, fip, pki, x509};

const SECTOR: usize = 0x200;
const BLOCK: usize = 0x20000;
/// Size of the bootloader area.
pub const AREA_SIZE: usize = 0x40_0000;
/// First and last sector of the two packages, as in the vendor layout.
const FIP0: (u64, u64) = (0x100, 0x43e);
const FIP1: (u64, u64) = (0x800, 0xb3e);
/// Attributes of the vendor table: both copies valid, the first preferred.
const FIP0_ATTR: u64 = 0x0015_0000_0000_0000;
const FIP1_ATTR: u64 = 0x0014_0000_0000_0000;
/// BL1 loads at most this many bytes of BL2.
pub const BL2_MAX: usize = 0x20000;

/// Partition type of a firmware image package, as stored.
const FIP_TYPE: [u8; 16] = [
    0x00, 0x70, 0x77, 0xca, 0x90, 0xf1, 0x9b, 0xb6, 0x81, 0x36, 0xde, 0xa2, 0x83, 0x5d, 0x41, 0x78,
];

/// Where BL1 keeps its array of partitions, and the size of a slot.
const ARRAY: u32 = 0x9807_62b0;
const SLOT: u32 = 0x58;
/// Byte 0x80 of the copy of the OTP, through the uncached segment.
const FLAGS_AT: u32 = 0xb807_fc80;
/// Offset of the name in a slot.
const NAME_IN_SLOT: u32 = 0x30;
/// Start sector of the entry in slot 3, and number of entries that walk.
const STEER_LBA: u64 = 0x8e8bb;
const WALK: u32 = 27;
/// Sectors whose start and length are both stored as zero on 32 bits.
const EMPTY: (u64, u64) = (0x80_0000, 0xff_ffff);
/// Name of the last entry: a password nothing uses any more at that point,
/// then the flags. Bit 4 alone: accept any key. Never bit 3.
const FLAGS_NAME: [u8; 9] = [1, 1, 1, 1, 1, 1, 1, 1, 0x10];

const NV_COUNTER_OID: &str = "1.3.6.1.4.1.4128.2100.1";
const BL2_HASH_OID: &str = "1.3.6.1.4.1.4128.2100.201";

/// BL1 accepts any key, so this one is no secret: a fixed key makes the
/// images reproducible.
const KEY: &str = include_str!("bootarea-key.pem");

/// Address of the slot BL1 uses for a value of its entry counter.
const fn slot(counter: u32) -> u32 {
    ARRAY.wrapping_add(counter.wrapping_mul(SLOT))
}

// The last entry lands on the flags and nowhere else, and only sets the one
// that makes BL1 accept any key.
const _: () = {
    let counter = ((STEER_LBA << 9) as u32).wrapping_add(1);
    assert!(slot(counter + WALK) + NAME_IN_SLOT == FLAGS_AT);
    assert!(FLAGS_NAME[8] == 0x10);
};

fn entry(kind: &[u8; 16], sectors: (u64, u64), attributes: u64, name: &[u8], id: u8) -> Vec<u8> {
    let mut e = vec![0u8; 128];
    e[..16].copy_from_slice(kind);
    // Unique identifier: only has to differ between entries.
    e[16..32].copy_from_slice(&pki::sha256(&[b's', b'f', b'u', id])[..16]);
    e[32..40].copy_from_slice(&sectors.0.to_le_bytes());
    e[40..48].copy_from_slice(&sectors.1.to_le_bytes());
    e[48..56].copy_from_slice(&attributes.to_le_bytes());
    for (i, byte) in name.iter().enumerate() {
        e[56 + 2 * i] = *byte;
    }
    e
}

fn entries() -> Vec<Vec<u8>> {
    let mut all = vec![
        entry(&FIP_TYPE, FIP0, FIP0_ATTR, b"fip0", 0),
        entry(&FIP_TYPE, FIP1, FIP1_ATTR, b"fip1", 1),
        entry(&FIP_TYPE, (STEER_LBA, STEER_LBA + 0x7f_ffff), 0, b"", 2),
    ];
    for i in 0..WALK as u8 {
        all.push(entry(&FIP_TYPE, EMPTY, 0, b"", 3 + i));
    }
    let mut other = FIP_TYPE;
    other[0] ^= 1;
    all.push(entry(&other, (1, 1), 0, &FLAGS_NAME, 0xff));
    all
}

/// Protective MBR, table header and entries: the first erase block.
fn partition_table() -> Vec<u8> {
    const COUNT: usize = 128;
    let sectors = (AREA_SIZE / SECTOR) as u64;
    let mut array: Vec<u8> = entries().concat();
    array.resize(COUNT * 128, 0);

    let mut header = vec![0u8; SECTOR];
    header[..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x1_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&(sectors - 1).to_le_bytes());
    header[40..48].copy_from_slice(&34u64.to_le_bytes());
    header[48..56].copy_from_slice(&(sectors - 34).to_le_bytes());
    header[56..72].copy_from_slice(&pki::sha256(b"sfu-flash")[..16]);
    header[72..80].copy_from_slice(&2u64.to_le_bytes());
    header[80..84].copy_from_slice(&(COUNT as u32).to_le_bytes());
    header[84..88].copy_from_slice(&128u32.to_le_bytes());
    header[88..92].copy_from_slice(&crc32::ieee(&array).to_le_bytes());
    let crc = crc32::ieee(&header[..92]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());

    let mut block = vec![0u8; SECTOR];
    block[0x1be..0x1c6].copy_from_slice(&[0, 0, 2, 0, 0xee, 0xff, 0xff, 0xff]);
    block[0x1c6..0x1ca].copy_from_slice(&1u32.to_le_bytes());
    block[0x1ca..0x1ce].copy_from_slice(&(sectors as u32 - 1).to_le_bytes());
    block[0x1fe..].copy_from_slice(&[0x55, 0xaa]);
    block.extend(header);
    block.extend(array);
    block.resize(BLOCK, 0xff);
    block
}

/// The certificate BL1 reads: digest of BL2, anti-rollback counter zero.
fn certificate(bl2: &[u8]) -> Result<Vec<u8>> {
    let key = pki::read_private_key(KEY.as_bytes())?;
    let subject = key.to_public_key();
    let digest = der::sequence(&[
        der::sequence(&[der::oid("2.16.840.1.101.3.4.2.1")?, der::null()]),
        der::octet_string(&pki::sha256(bl2)),
    ]);
    x509::build(
        &[0x53, 0x46, 0x55],
        "Trusted Boot FW Certificate",
        &der::sequence(&[
            der::encode(der::UTC_TIME, b"250101000000Z"),
            der::encode(der::UTC_TIME, b"450101000000Z"),
        ]),
        &subject,
        &[
            x509::subject_key_id(&subject)?,
            x509::authority_key_id(&subject)?,
            x509::basic_constraints()?,
            x509::extension(NV_COUNTER_OID, true, der::integer(&[0]))?,
            x509::extension(BL2_HASH_OID, true, digest)?,
        ],
        &key,
    )
}

fn padded(payload: &[u8]) -> Vec<u8> {
    let mut out = payload.to_vec();
    out.resize(payload.len().next_multiple_of(8), 0);
    out
}

/// The bootloader area: partition table and two copies of the package.
/// Without a U-Boot, BL2 brings the DDR up, reports that the package has none
/// and stops; its serial loader works.
pub fn build(bl2: &[u8], uboot: Option<&[u8]>) -> Result<Vec<u8>> {
    let (bl2, uboot) = (padded(bl2), uboot.map(padded));
    if bl2.is_empty() || uboot.as_ref().is_some_and(Vec::is_empty) {
        bail!("BL2 and U-Boot must not be empty");
    }
    if bl2.len() > BL2_MAX {
        bail!(
            "BL2 is 0x{:x} bytes, the boot ROM loads at most 0x{BL2_MAX:x}",
            bl2.len()
        );
    }
    let uuid =
        |stem| fip::uuid_of(stem).ok_or_else(|| Error::new(format!("no identifier for {stem}")));
    let certificate = padded(&certificate(&bl2)?);
    let mut items = vec![
        (uuid("bl2")?, &bl2[..]),
        (uuid("tb-fw-cert")?, &certificate[..]),
    ];
    if let Some(uboot) = &uboot {
        items.push((uuid("bl33")?, &uboot[..]));
    }
    let package = fip::build(0x1234_5678, 0, &items);
    let mut area = partition_table();
    area.resize(AREA_SIZE, 0xff);
    for (first, last) in [FIP0, FIP1] {
        let start = first as usize * SECTOR;
        let room = (last - first + 1) as usize * SECTOR;
        if package.len() > room {
            bail!(
                "the package is 0x{:x} bytes, 0x{:x} too large for its partition",
                package.len(),
                package.len() - room
            );
        }
        area[start..start + package.len()].copy_from_slice(&package);
    }
    Ok(area)
}

/// Lays files out in an erased flash of `size` bytes, each at the start of
/// an erase block.
pub fn assemble(size: usize, parts: &[(usize, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut image = vec![0xffu8; size];
    let mut used: Vec<(usize, usize)> = Vec::new();
    for (offset, data) in parts {
        let end = offset
            .checked_add(data.len())
            .filter(|end| *end <= size)
            .ok_or_else(|| Error::new(format!("part at 0x{offset:x} goes past the flash")))?;
        if offset % BLOCK != 0 {
            bail!("part at 0x{offset:x} does not start on an erase block");
        }
        let end_block = end.next_multiple_of(BLOCK);
        if used.iter().any(|(a, b)| *offset < *b && *a < end_block) {
            bail!("part at 0x{offset:x} overlaps another one");
        }
        used.push((*offset, end_block));
        image[*offset..end].copy_from_slice(data);
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fip::Fip;
    use crate::gpt;
    use crate::x509::Certificate;

    /// What BL1 does with the table: (address, bytes) of every write past
    /// the first three slots.
    fn replay(area: &[u8]) -> (u32, Vec<(u32, usize)>) {
        let mut counter = 1u32;
        let mut writes = Vec::new();
        for e in area[0x400..].chunks(128) {
            let word = |at: usize| u64::from_le_bytes(e[at..at + 8].try_into().unwrap());
            let (first, last) = (word(32), word(40));
            if first == 0 && last == 0 {
                break;
            }
            let name = (0..36).take_while(|i| e[56 + 2 * i] != 0).count();
            assert!((0..36).all(|i| e[57 + 2 * i] == 0));
            let base = slot(counter);
            if e[..16] != FIP_TYPE {
                writes.push((base + NAME_IN_SLOT, name + 1));
                continue;
            }
            if counter == 3 {
                // The start of slot 3 is the counter itself.
                counter = (first << 9) as u32;
            } else if counter > 3 {
                writes.push((base, SLOT as usize));
            }
            counter = counter.wrapping_add(1);
        }
        (counter, writes)
    }

    #[test]
    fn table_only_reaches_the_unused_page_and_the_flags() {
        let area = build(&[0xa5; 100], Some(&[0x5a; 100])).unwrap();
        let (counter, writes) = replay(&area);
        assert!((counter as i32) > 0);
        assert_eq!(writes.len(), 28);
        assert_eq!(writes[0].0, 0xb807_f308);
        // Up to bytes 0x10 to 0x28 of the copy, which BL1 does not read.
        for (at, len) in &writes[..27] {
            assert!(*at >= 0xb807_f308 && *at + *len as u32 <= 0xb807_fc50);
        }
        assert_eq!(writes[27], (FLAGS_AT, 10));
        assert_eq!(FLAGS_NAME[8], 0x10);
    }

    #[test]
    fn area_holds_both_packages() {
        let (bl2, uboot) = (vec![0xa5; 0x4321], vec![0x5a; 0x54321]);
        let area = build(&bl2, Some(&uboot)).unwrap();
        assert_eq!(area.len(), AREA_SIZE);
        assert_eq!(area, build(&bl2, Some(&uboot)).unwrap());
        let table = gpt::parse(&area).unwrap().unwrap();
        for name in ["fip0", "fip1"] {
            let e = table.iter().find(|e| e.name == name).unwrap();
            let package = &area[e.offset..e.offset + e.size];
            let fip = Fip::parse(package).unwrap().unwrap();
            assert_eq!(&fip.payload_of(package, "bl2").unwrap()[..0x4321], &bl2);
            assert_eq!(&fip.payload_of(package, "bl33").unwrap()[..0x54321], &uboot);
        }
    }

    #[test]
    fn certificate_has_a_zero_counter() {
        let cert = Certificate::parse(&certificate(b"bl2").unwrap()).unwrap();
        assert!(crate::certchain::nv_counter_is_zero(&cert, NV_COUNTER_OID).unwrap());
        let key = pki::read_private_key(KEY.as_bytes()).unwrap();
        assert!(cert.signed_by(&key.to_public_key()));
    }

    #[test]
    fn refuses_what_does_not_fit() {
        assert!(build(&vec![0; BL2_MAX + 1], Some(&[0])).is_err());
        assert!(build(&[0], Some(&vec![0; 0x68000])).is_err());
        assert!(build(&[], Some(&[0])).is_err());
        assert!(build(&[0], Some(&[])).is_err());
    }

    #[test]
    fn area_without_a_uboot() {
        let area = build(&[0xa5; 100], None).unwrap();
        let table = gpt::parse(&area).unwrap().unwrap();
        let e = table.iter().find(|e| e.name == "fip0").unwrap();
        let package = &area[e.offset..e.offset + e.size];
        let fip = Fip::parse(package).unwrap().unwrap();
        assert!(fip.payload_of(package, "bl2").is_some());
        assert!(fip.payload_of(package, "bl33").is_none());
    }

    #[test]
    fn assembles_parts() {
        let image = assemble(4 * BLOCK, &[(0, vec![1; 10]), (BLOCK, vec![2; 10])]).unwrap();
        assert_eq!((image[0], image[10], image[BLOCK]), (1, 0xff, 2));
        assert!(assemble(BLOCK, &[(0, vec![1; BLOCK + 1])]).is_err());
        assert!(assemble(4 * BLOCK, &[(5, vec![1])]).is_err());
        assert!(assemble(4 * BLOCK, &[(0, vec![1; BLOCK + 1]), (BLOCK, vec![2])]).is_err());
    }
}
