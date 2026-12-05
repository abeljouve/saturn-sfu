//! Walks a flash dump, describes what it holds and optionally unpacks it.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use rsa::RsaPublicKey;

use crate::bytes::{is_blank, slice, used_len};
use crate::embedded::{self, StreamKind};
use crate::error::Result;
use crate::fbxserial::{self, FbxSerial};
use crate::fdt::Fdt;
use crate::fip::Fip;
use crate::imagetag::{self, ImageTag};
use crate::layout::Partition;
use crate::uimage::UImage;
use crate::{bytes, certchain, cpio, gpt};

/// Smallest decompressed size for an embedded stream to be reported.
const MIN_STREAM_LEN: usize = 4096;

pub struct Options<'a> {
    /// Print the serial number and MAC address of the unit.
    pub identity: bool,
    /// Directory receiving the unpacked content, if any.
    pub out: Option<&'a Path>,
    /// Public key that verifies the image tag signature, if given.
    pub tag_key: Option<RsaPublicKey>,
    /// Public key that verifies the serial-data signature, if given.
    pub serial_key: Option<RsaPublicKey>,
}

struct Walk<'a> {
    text: String,
    options: &'a Options<'a>,
}

macro_rules! line {
    ($walk:expr, $depth:expr, $($arg:tt)*) => {{
        let _ = writeln!($walk.text, "{}{}", "  ".repeat($depth), format_args!($($arg)*));
    }};
}

fn check(ok: bool) -> &'static str {
    if ok { "OK" } else { "MISMATCH" }
}

/// Converts days since the Unix epoch to a year, month and day of the
/// proleptic Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// Formats seconds since the Unix epoch as a UTC date and time.
fn utc(timestamp: u32) -> String {
    let (year, month, day) = civil_from_days(i64::from(timestamp / 86_400));
    let seconds = timestamp % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

impl Walk<'_> {
    /// Writes `data` to `relative` under the output directory, if there is one.
    fn save(&self, relative: &str, data: &[u8]) -> Result<()> {
        if let Some(out) = self.options.out {
            let path = out.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, data)
                .map_err(|e| crate::error::Error::from(e).context(path.display()))?;
        }
        Ok(())
    }

    fn partition(&mut self, dump: &[u8], part: &Partition) -> Result<()> {
        let data = slice(dump, part.offset, part.size)?;
        let access = if part.read_only { "ro" } else { "rw" };
        let state = if is_blank(data) {
            "blank".to_string()
        } else {
            format!("0x{:x} bytes used", used_len(data))
        };
        line!(
            self,
            0,
            "{:<10} 0x{:07x}-0x{:07x}  {access}  {state}",
            part.name,
            part.offset,
            part.end()
        );
        if is_blank(data) {
            return Ok(());
        }
        self.save(&format!("partitions/{}.bin", part.name), data)?;

        if let Some(entries) = gpt::parse(data)? {
            self.bootloader(data, &part.name, &entries)
        } else if bytes::be32(data, 4)? == imagetag::MAGIC {
            self.image(data, &part.name)
        } else if bytes::be32(data, 4)? == fbxserial::MAGIC {
            self.serial(data)
        } else {
            line!(self, 1, "content not recognised");
            Ok(())
        }
    }

    fn bootloader(&mut self, data: &[u8], name: &str, entries: &[gpt::GptEntry]) -> Result<()> {
        line!(self, 1, "GUID partition table, {} entries", entries.len());
        let mut first: Option<(&str, &[u8])> = None;
        for entry in entries {
            line!(
                self,
                2,
                "{:<6} 0x{:06x}-0x{:06x}",
                entry.name,
                entry.offset,
                entry.offset + entry.size
            );
            let area = slice(
                data,
                entry.offset,
                entry.size.min(data.len().saturating_sub(entry.offset)),
            )?;
            let Some(fip) = Fip::parse(area)? else {
                line!(self, 3, "no firmware image package");
                continue;
            };
            let package = slice(area, 0, fip.size)?;
            if let Some((other, _)) = first.filter(|(_, bytes)| *bytes == package) {
                line!(self, 3, "firmware image package identical to {other}");
                continue;
            }
            first.get_or_insert((&entry.name, package));
            line!(
                self,
                3,
                "firmware image package, 0x{:x} bytes, serial 0x{:08x}",
                fip.size,
                fip.serial_number
            );
            for item in &fip.entries {
                line!(
                    self,
                    4,
                    "0x{:06x} +0x{:05x}  {}",
                    entry.offset + item.offset,
                    item.size,
                    item.title()
                );
                self.save(
                    &format!("{name}/{}/{}", entry.name, item.file_name()),
                    fip.payload(area, item)?,
                )?;
            }
            self.chain(&fip, package)?;
        }
        Ok(())
    }

    /// Verifies and reports the certificate chain of trust of a package.
    fn chain(&mut self, fip: &Fip, package: &[u8]) -> Result<()> {
        let result = match certchain::verify(fip, package) {
            Ok(result) => result,
            Err(e) => {
                line!(self, 3, "chain of trust: {e}");
                return Ok(());
            }
        };
        line!(
            self,
            3,
            "chain of trust: {}",
            if result.all_ok {
                "consistent"
            } else {
                "INCONSISTENT"
            }
        );
        for step in &result.steps {
            line!(
                self,
                4,
                "{} {}",
                if step.ok { "OK  " } else { "FAIL" },
                step.text
            );
        }
        Ok(())
    }

    fn image(&mut self, bank: &[u8], name: &str) -> Result<()> {
        let tag = ImageTag::parse(bank)?;
        let computed = tag.compute_crc32(bank)?;
        line!(self, 1, "signed image tag, version 0x{:08x}", tag.version);
        line!(self, 2, "name        {}", tag.name);
        line!(
            self,
            2,
            "built       {} by {}",
            tag.build_date,
            tag.build_user
        );
        line!(self, 2, "total size  0x{:x}", tag.total_size);
        line!(self, 2, "flags       0x{:x}", tag.flags);
        line!(
            self,
            2,
            "CRC-32      0x{:08x}, computed 0x{computed:08x}: {}",
            tag.crc32,
            check(computed == tag.crc32)
        );
        match &self.options.tag_key {
            Some(key) => line!(
                self,
                2,
                "signature   {} bytes, RSA PKCS#1 v1.5 SHA-256: {}",
                tag.signature.len(),
                check(tag.verify_signature(bank, key)?)
            ),
            None => line!(
                self,
                2,
                "signature   {} bytes, not verified (pass --tag-key to check)",
                tag.signature.len()
            ),
        }
        for (what, section) in [
            ("device tree", tag.device_tree),
            ("kernel     ", tag.kernel),
            ("rootfs     ", tag.rootfs),
        ] {
            line!(
                self,
                2,
                "{what} 0x{:x} +0x{:x}",
                section.offset,
                section.size
            );
        }
        self.save(&format!("{name}/tag.bin"), &bank[..imagetag::HEADER_LEN])?;

        if !tag.device_tree.is_empty() {
            let blob = tag.section(bank, tag.device_tree)?;
            self.save(&format!("{name}/devicetree.dtb"), blob)?;
            self.device_tree(blob, name)?;
        }
        if !tag.kernel.is_empty() {
            let kernel = tag.section(bank, tag.kernel)?;
            self.save(&format!("{name}/kernel.uImage"), kernel)?;
            self.kernel(kernel, name)?;
        }
        if !tag.rootfs.is_empty() {
            self.save(
                &format!("{name}/rootfs.bin"),
                tag.section(bank, tag.rootfs)?,
            )?;
        }
        Ok(())
    }

    fn device_tree(&mut self, blob: &[u8], name: &str) -> Result<()> {
        let fdt = match Fdt::parse(blob) {
            Ok(fdt) => fdt,
            Err(e) => {
                line!(self, 1, "device tree: {e}");
                return Ok(());
            }
        };
        line!(
            self,
            1,
            "device tree, version {}, 0x{:x} bytes",
            fdt.version,
            fdt.total_size
        );
        for prop in ["model", "compatible"] {
            if let Some(values) = fdt.root.prop_strings(prop) {
                line!(self, 2, "{prop:<11} {}", values.join(", "));
            }
        }
        if let Some(bootargs) = fdt.node("/chosen").and_then(|n| n.prop_str("bootargs")) {
            line!(self, 2, "bootargs    {bootargs}");
        }
        self.save(&format!("{name}/devicetree.dts"), fdt.to_dts().as_bytes())
    }

    fn kernel(&mut self, image: &[u8], name: &str) -> Result<()> {
        let header = match UImage::parse(image) {
            Ok(header) => header,
            Err(e) => {
                line!(self, 1, "kernel: {e}");
                return Ok(());
            }
        };
        let payload = header.payload(image)?;
        line!(self, 1, "kernel uImage \"{}\"", header.name);
        line!(self, 2, "created     {}", utc(header.time));
        line!(
            self,
            2,
            "type        {} {} {}, compression {}",
            header.arch_name(),
            header.os_name(),
            header.kind_name(),
            header.compression_name()
        );
        line!(
            self,
            2,
            "load        0x{:08x}, entry 0x{:08x}",
            header.load,
            header.entry
        );
        line!(self, 2, "payload     0x{:x} bytes", header.size);
        line!(
            self,
            2,
            "CRC-32      header {}, data {}",
            check(header.header_crc_ok),
            check(header.data_crc_ok(image)?)
        );
        self.save(&format!("{name}/kernel.bin"), payload)?;

        for stream in embedded::scan_gzip(payload, MIN_STREAM_LEN) {
            line!(
                self,
                2,
                "gzip stream at payload offset 0x{:x}: 0x{:x} -> {} bytes, {}",
                stream.offset,
                stream.compressed_len,
                stream.data.len(),
                stream.kind.title()
            );
            match stream.kind {
                StreamKind::KernelConfig => {
                    self.save(&format!("{name}/kernel-config.txt"), &stream.data)?
                }
                StreamKind::Unknown => self.save(
                    &format!("{name}/stream-{:x}.bin", stream.offset),
                    &stream.data,
                )?,
                StreamKind::Initramfs => self.initramfs(&stream.data, name)?,
            }
        }
        Ok(())
    }

    fn initramfs(&mut self, archive: &[u8], name: &str) -> Result<()> {
        self.save(&format!("{name}/initramfs.cpio"), archive)?;
        let Some(out) = self.options.out else {
            match cpio::entries(archive) {
                Ok(entries) => line!(self, 3, "{} archive members", entries.len()),
                Err(e) => line!(self, 3, "archive not readable: {e}"),
            }
            return Ok(());
        };
        let done = cpio::unpack(archive, &out.join(name).join("rootfs"))?;
        line!(
            self,
            3,
            "unpacked {} files, {} directories, {} symlinks; {} special files in the manifest only",
            done.files,
            done.directories,
            done.symlinks,
            done.special
        );
        for skipped in &done.skipped {
            line!(self, 3, "skipped unsafe member {skipped:?}");
        }
        self.save(&format!("{name}/rootfs.manifest"), done.manifest.as_bytes())
    }

    fn serial(&mut self, data: &[u8]) -> Result<()> {
        let serial = FbxSerial::parse(data)?;
        let hidden = |value: String| {
            if self.options.identity {
                value
            } else {
                "(hidden)".into()
            }
        };
        let (number, mac) = (hidden(serial.number.to_string()), hidden(serial.mac_text()));
        line!(
            self,
            1,
            "serial data, structure version {}, {} bytes",
            serial.struct_version,
            serial.len
        );
        line!(
            self,
            2,
            "CRC-32        0x{:08x}, computed 0x{:08x}: {}",
            serial.crc32,
            serial.computed_crc32,
            check(serial.crc_ok())
        );
        line!(
            self,
            2,
            "board         type {}, version {}",
            serial.board_type,
            serial.board_version
        );
        line!(
            self,
            2,
            "manufactured  by '{}', year {}, week {}",
            serial.manufacturer,
            serial.year,
            serial.week
        );
        line!(self, 2, "number        {number}");
        line!(self, 2, "flags         0x{:x}", serial.flags);
        line!(self, 2, "MAC addresses {} from {mac}", serial.mac_count);
        if let Some(count) = serial.extinfo_count {
            let mut types = serial.slot_types(data)?;
            if let Some(last) = types.iter().rposition(|&t| t != 0) {
                types.truncate(last + 1);
            } else {
                types.clear();
            }
            line!(self, 2, "ext-info      {count} blocks, types {types:?}");
        }
        match &self.options.serial_key {
            Some(key) => match serial.verify_signature(data, key)? {
                Some(ok) => line!(
                    self,
                    2,
                    "signature     RSA PKCS#1 v1.5 SHA-256: {}",
                    check(ok)
                ),
                None => line!(self, 2, "signature     none present"),
            },
            None => {
                if serial.signature(data)?.is_some() {
                    line!(
                        self,
                        2,
                        "signature     present, not verified (pass --serial-key)"
                    );
                }
            }
        }
        Ok(())
    }
}

/// Describes the dump partition by partition. With an output directory in
/// `options`, the recognised content is unpacked there as well.
pub fn run(dump: &[u8], parts: &[Partition], options: &Options) -> Result<String> {
    let mut walk = Walk {
        text: String::new(),
        options,
    };
    line!(walk, 0, "flash dump, 0x{:x} bytes", dump.len());
    for part in parts {
        if let Err(e) = walk.partition(dump, part) {
            line!(walk, 1, "error: {e}");
        }
    }
    walk.save("report.txt", walk.text.as_bytes())?;
    Ok(walk.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::parse_mtdparts;

    #[test]
    fn formats_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(59), (1970, 3, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(11_017), (2000, 3, 1));
        assert_eq!(civil_from_days(47_540), (2100, 2, 28));
        assert_eq!(civil_from_days(47_541), (2100, 3, 1));
        assert!(utc(86_400 + 3_661).ends_with(" 01:01:01 UTC"));
    }

    /// A dump holding one image bank and the serial data.
    fn dump() -> Vec<u8> {
        let kernel = crate::uimage::tests::build(&[0x42; 0x800]);
        let bank =
            crate::imagetag::tests::build(&crate::fdt::tests::build("console=ttyS0"), &kernel);
        let serial = crate::fbxserial::tests::build();
        let mut dump = vec![0xffu8; 0x10000];
        dump[0x4000..0x4000 + bank.len()].copy_from_slice(&bank);
        dump[0xc000..0xc000 + serial.len()].copy_from_slice(&serial);
        dump
    }

    #[test]
    fn describes_a_dump() {
        let dump = dump();
        let parts = parse_mtdparts("16k(env),32k(image0),16k(fbxserial)ro", dump.len()).unwrap();
        let text = run(
            &dump,
            &parts,
            &Options {
                identity: false,
                out: None,
                tag_key: None,
                serial_key: None,
            },
        )
        .unwrap();
        assert!(text.contains("env        0x0000000-0x0004000  rw  blank"));
        assert!(text.contains("name        test-bank0-01"));
        assert!(text.contains(": OK"));
        assert!(text.contains("bootargs    console=ttyS0"));
        assert!(text.contains("CRC-32      header OK, data OK"));
        assert!(text.contains("number        (hidden)"));
        assert!(text.contains("from (hidden)"));
        assert!(!text.contains("MISMATCH"));

        let text = run(
            &dump,
            &parts,
            &Options {
                identity: true,
                out: None,
                tag_key: None,
                serial_key: None,
            },
        )
        .unwrap();
        assert!(text.contains("number        42"));
        assert!(text.contains("from 00:00:5e:00:53:10"));
    }

    #[test]
    fn reports_corruption() {
        let mut dump = dump();
        dump[0x4000 + 0x1004] ^= 1;
        let parts = parse_mtdparts("16k(env),32k(image0),16k(fbxserial)ro", dump.len()).unwrap();
        let text = run(
            &dump,
            &parts,
            &Options {
                identity: false,
                out: None,
                tag_key: None,
                serial_key: None,
            },
        )
        .unwrap();
        assert!(text.contains("MISMATCH"));
    }

    #[test]
    fn unpacks_to_a_directory() {
        let dump = dump();
        let parts = parse_mtdparts("16k(env),32k(image0),16k(fbxserial)ro", dump.len()).unwrap();
        let out = std::env::temp_dir().join(format!("sfu-flash-report-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        run(
            &dump,
            &parts,
            &Options {
                identity: false,
                out: Some(&out),
                tag_key: None,
                serial_key: None,
            },
        )
        .unwrap();

        assert!(!out.join("partitions/env.bin").exists());
        assert_eq!(
            fs::read(out.join("partitions/image0.bin")).unwrap().len(),
            0x8000
        );
        assert_eq!(
            fs::read(out.join("image0/tag.bin")).unwrap().len(),
            imagetag::HEADER_LEN
        );
        assert_eq!(
            fs::read(out.join("image0/kernel.bin")).unwrap(),
            vec![0x42; 0x800]
        );
        assert!(
            fs::read_to_string(out.join("image0/devicetree.dts"))
                .unwrap()
                .contains("bootargs")
        );
        assert!(
            fs::read_to_string(out.join("report.txt"))
                .unwrap()
                .contains("serial data")
        );
        fs::remove_dir_all(&out).unwrap();
    }
}
