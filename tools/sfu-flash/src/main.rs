use std::fs;
use std::path::Path;
use std::process::ExitCode;

use sfu_flash::error::{Error, Result};
use sfu_flash::fdt::Fdt;
use sfu_flash::fip::Fip;
use sfu_flash::layout::{DEFAULT_MTDPARTS, parse_mtdparts};
use sfu_flash::nand::{self, CloneFormat, CloneInput, Dump, Geometry, OobLayout};
use sfu_flash::report::{self, Options};
use sfu_flash::resign::{self, KeySet, Replacements};
use sfu_flash::{bail, bootarea, certchain, cpio, pki, ubootkey};

const USAGE: &str = "\
Usage:
  sfu-flash info       [options] <dump>            describe the content of a flash dump
  sfu-flash extract    [options] <dump> <out-dir>  describe and unpack a flash dump
  sfu-flash dts        <blob>                      print a device tree blob as source
  sfu-flash cpio       <archive> <out-dir>         unpack a cpio archive without privileges
  sfu-flash uboot-keys <bl33.bin>                  find the RSA public keys embedded in U-Boot
  sfu-flash fip-resign <dump-or-fip> --out <fip> [options]
                                                   rebuild a re-signed firmware image package
  sfu-flash patch-dump <dump> --fip <fip> --out <dump>
                                                   replace fip0 and fip1 in a copy of a dump
  sfu-flash boot-area --bl2 <file> [--uboot <file>] --out <area>
                                                   build the bootloader area from nothing, for a
                                                   BL2 and a U-Boot without the vendor signature
  sfu-flash flash-image --out <image> <file>@<offset>...
                                                   lay files out in an image of a whole flash
  sfu-flash nand-info    [geometry] <dump>         describe a dump page by page: layout,
                                                   bad-block markers, spare areas, bad block table
  sfu-flash nand-split   [geometry] <raw-dump> --data <file> --oob <file>
                                                   separate the data and the spare areas
  sfu-flash nand-compare [geometry] [--limit <n>] <dump> <dump>
                                                   compare two dumps page by page
  sfu-flash nand-clone   [geometry] <source> --out <image> [options]
                                                   build an image to program onto a blank chip

Options of info and extract:
  --mtdparts <spec>  partition layout in the kernel mtdparts syntax
                     (default: the layout of the F-MDONU05A vendor firmware)
  --identity         print the serial number and MAC address of the unit
  --tag-key <file>   PEM or DER public key to verify the image tag signature
  --serial-key <file>  PEM or DER public key to verify the serial-data signature

Geometry (default: W25N01GV, 2048-byte pages, 64 spare bytes, 64 pages per block):
  --page-size <n>  --oob-size <n>  --pages-per-block <n>
  --oob-layout <winbond|none>  role of the spare bytes (default: winbond)

Options of nand-clone:
  --format <data|raw>  data: data area only, to program with the on-die ECC on
                       (default); raw: data and spare areas, ECC off
  --ecc-data <dump>    dump read through the ECC whose data replaces that of a
                       raw source, removing the bit errors of the raw read
  --target <dump>      raw dump of the blank chip to program, read before any
                       erase: its factory bad blocks are taken into account
  --target-bad <list>  factory bad blocks of the chip to program (12,40-41)

Options of fip-resign:
  --bl33 <file>      replace the U-Boot payload (default: keep the original)
  --bl2 <file>       replace the BL2 payload (requires --all)
  --all              also re-sign the trusted boot branch
  --keys <dir>       read the signing keys from this directory, generating and
                     saving any that are missing (default: generate, do not save)
";

fn read(path: &str) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| Error::from(e).context(path))
}

fn read_public_key(path: &str) -> Result<rsa::RsaPublicKey> {
    pki::read_public_key(&read(path)?).map_err(|e| e.context(path))
}

/// Refuses to write into a directory that already holds something.
fn fresh_directory(path: &str) -> Result<&Path> {
    let dir = Path::new(path);
    if dir.exists() && (!dir.is_dir() || fs::read_dir(dir)?.next().is_some()) {
        bail!("{path}: already exists and is not an empty directory");
    }
    Ok(dir)
}

fn dump_command(args: &[String], extract: bool) -> Result<()> {
    let mut mtdparts = DEFAULT_MTDPARTS.to_string();
    let mut identity = false;
    let mut tag_key = None;
    let mut serial_key = None;
    let mut positional = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let mut value = || {
            iter.next()
                .ok_or_else(|| Error::new(format!("{arg} needs a value")))
        };
        match arg.as_str() {
            "--identity" => identity = true,
            "--mtdparts" => mtdparts = value()?.clone(),
            "--tag-key" => tag_key = Some(read_public_key(value()?)?),
            "--serial-key" => serial_key = Some(read_public_key(value()?)?),
            option if option.starts_with("--") => bail!("unknown option {option}"),
            _ => positional.push(arg.as_str()),
        }
    }
    let (dump_path, out) = match (positional.as_slice(), extract) {
        ([dump], false) => (*dump, None),
        ([dump, out], true) => (*dump, Some(fresh_directory(out)?)),
        _ => bail!("wrong number of arguments\n\n{USAGE}"),
    };

    let dump = read(dump_path)?;
    let parts = parse_mtdparts(&mtdparts, dump.len())?;
    print!(
        "{}",
        report::run(
            &dump,
            &parts,
            &Options {
                identity,
                out,
                tag_key,
                serial_key,
            }
        )?
    );
    Ok(())
}

fn uboot_keys_command(path: &str) -> Result<()> {
    let keys = ubootkey::find_keys(&read(path)?);
    if keys.is_empty() {
        bail!("no RSA public key found in {path}");
    }
    for key in &keys {
        println!(
            "# key: modulus at 0x{:x}, R^2 at 0x{:x}, n0inv 0x{:08x}, e 0x{:x}",
            key.modulus_offset,
            key.rr_offset,
            key.n0inv,
            ubootkey::EXPONENT
        );
        print!("{}", key.to_pem());
    }
    Ok(())
}

/// Shared option parsing for the two commands that take `--out`.
struct TrailingOptions {
    out: Option<String>,
    fip: Option<String>,
    bl33: Option<String>,
    bl2: Option<String>,
    keys: Option<String>,
    all: bool,
    positional: Vec<String>,
}

fn parse_trailing(args: &[String]) -> Result<TrailingOptions> {
    let mut opts = TrailingOptions {
        out: None,
        fip: None,
        bl33: None,
        bl2: None,
        keys: None,
        all: false,
        positional: Vec::new(),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let mut value = || {
            iter.next()
                .cloned()
                .ok_or_else(|| Error::new(format!("{arg} needs a value")))
        };
        match arg.as_str() {
            "--out" => opts.out = Some(value()?),
            "--fip" => opts.fip = Some(value()?),
            "--bl33" => opts.bl33 = Some(value()?),
            "--bl2" => opts.bl2 = Some(value()?),
            "--keys" => opts.keys = Some(value()?),
            "--all" => opts.all = true,
            option if option.starts_with("--") => bail!("unknown option {option}"),
            _ => opts.positional.push(arg.clone()),
        }
    }
    Ok(opts)
}

fn fip_resign_command(args: &[String]) -> Result<()> {
    let opts = parse_trailing(args)?;
    let [input] = opts.positional.as_slice() else {
        bail!("fip-resign takes one input path\n\n{USAGE}");
    };
    let out = opts
        .out
        .ok_or_else(|| Error::new("fip-resign needs --out"))?;
    if opts.bl2.is_some() && !opts.all {
        bail!("--bl2 replaces the trusted boot payload and needs --all");
    }

    let package = resign::locate(&read(input)?)?;
    let fip =
        Fip::parse(&package)?.ok_or_else(|| Error::new("input holds no firmware image package"))?;
    let keys = KeySet::load_or_generate(opts.keys.as_deref().map(Path::new))?;
    let repl = Replacements {
        bl33: opts.bl33.as_deref().map(read).transpose()?,
        bl2: opts.bl2.as_deref().map(read).transpose()?,
    };
    let resigned = resign::resign(&package, &fip, &keys, &repl)?;
    fs::write(&out, &resigned).map_err(|e| Error::from(e).context(&out))?;

    // Report the result and re-verify the chain for reassurance.
    let new_fip = Fip::parse(&resigned)?.ok_or_else(|| Error::new("rebuilt package is invalid"))?;
    let result = certchain::verify(&new_fip, &resigned)?;
    eprintln!(
        "wrote {out}: 0x{:x} bytes (original 0x{:x}), chain {}",
        resigned.len(),
        package.len(),
        if result.all_ok {
            "consistent"
        } else {
            "INCONSISTENT"
        }
    );
    if !result.all_ok {
        for step in result.steps.iter().filter(|s| !s.ok) {
            eprintln!("  FAIL {}", step.text);
        }
    }
    Ok(())
}

fn patch_dump_command(args: &[String]) -> Result<()> {
    let opts = parse_trailing(args)?;
    let [dump_path] = opts.positional.as_slice() else {
        bail!("patch-dump takes one dump path\n\n{USAGE}");
    };
    let out = opts
        .out
        .ok_or_else(|| Error::new("patch-dump needs --out"))?;
    let fip_path = opts
        .fip
        .ok_or_else(|| Error::new("patch-dump needs --fip"))?;

    let dump = read(dump_path)?;
    let fip = read(&fip_path)?;
    let patched = resign::patch_dump(&dump, &fip)?;
    fs::write(&out, &patched).map_err(|e| Error::from(e).context(&out))?;
    eprintln!(
        "wrote {out}: fip0 and fip1 replaced with 0x{:x} bytes",
        fip.len()
    );
    Ok(())
}

fn boot_area_command(args: &[String]) -> Result<()> {
    let a = NandArgs::parse(args, &["--bl2", "--uboot", "--out"])?;
    let (Some(bl2), Some(out), []) = (
        a.value("--bl2"),
        a.value("--out"),
        a.positional.as_slice(),
    ) else {
        bail!("boot-area needs --bl2 and --out\n\n{USAGE}");
    };
    let uboot = a.value("--uboot").map(read).transpose()?;
    write_file(out, &bootarea::build(&read(bl2)?, uboot.as_deref())?)?;
    eprintln!("wrote {out}: program it on a cloned chip, never on the original one");
    Ok(())
}

fn flash_image_command(args: &[String]) -> Result<()> {
    let a = NandArgs::parse(args, &["--out"])?;
    let (Some(out), [_, ..]) = (a.value("--out"), a.positional.as_slice()) else {
        bail!("flash-image needs --out and at least one <file>@<offset>\n\n{USAGE}");
    };
    let mut parts = Vec::new();
    for part in &a.positional {
        let (path, offset) = part
            .rsplit_once('@')
            .ok_or_else(|| Error::new(format!("{part}: expected <file>@<offset>")))?;
        let offset = match offset.strip_prefix("0x") {
            Some(hex) => usize::from_str_radix(hex, 16),
            None => offset.parse(),
        }
        .map_err(|_| Error::new(format!("{part}: invalid offset")))?;
        parts.push((offset, read(path)?));
    }
    write_file(out, &bootarea::assemble(FLASH_SIZE, &parts)?)
}

/// Data size of the W25N01GV.
const FLASH_SIZE: usize = 128 << 20;

/// Options shared by the nand-* commands.
struct NandArgs {
    geom: Geometry,
    positional: Vec<String>,
    values: Vec<(String, String)>,
}

impl NandArgs {
    fn parse(args: &[String], valued: &[&str]) -> Result<Self> {
        let mut out = NandArgs {
            geom: Geometry::W25N01GV,
            positional: Vec::new(),
            values: Vec::new(),
        };
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            if !arg.starts_with("--") {
                out.positional.push(arg.clone());
                continue;
            }
            let value = iter
                .next()
                .ok_or_else(|| Error::new(format!("{arg} needs a value")))?;
            let number = || {
                value
                    .parse::<usize>()
                    .map_err(|_| Error::new(format!("{arg}: invalid number '{value}'")))
            };
            match arg.as_str() {
                "--page-size" => out.geom.page_size = number()?,
                "--oob-size" => out.geom.oob_size = number()?,
                "--pages-per-block" => out.geom.pages_per_block = number()?,
                "--oob-layout" => {
                    out.geom.oob_layout = match value.as_str() {
                        "winbond" => OobLayout::Winbond,
                        "none" => OobLayout::Unknown,
                        _ => bail!("--oob-layout: expected winbond or none"),
                    }
                }
                option if valued.contains(&option) => {
                    out.values.push((option.to_string(), value.clone()))
                }
                option => bail!("unknown option {option}"),
            }
        }
        Ok(out)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn open_dump<'a>(buf: &'a [u8], geom: Geometry, path: &str) -> Result<Dump<'a>> {
    Dump::new(buf, geom).map_err(|e| e.context(path))
}

fn write_file(path: &str, bytes: &[u8]) -> Result<()> {
    fs::write(path, bytes).map_err(|e| Error::from(e).context(path))
}

fn nand_command(name: &str, args: &[String]) -> Result<()> {
    match name {
        "nand-info" => {
            let a = NandArgs::parse(args, &[])?;
            let [path] = a.positional.as_slice() else {
                bail!("nand-info takes one dump path\n\n{USAGE}");
            };
            let buf = read(path)?;
            print!("{}", nand::describe(&open_dump(&buf, a.geom, path)?));
        }
        "nand-split" => {
            let a = NandArgs::parse(args, &["--data", "--oob"])?;
            let [path] = a.positional.as_slice() else {
                bail!("nand-split takes one dump path\n\n{USAGE}");
            };
            let buf = read(path)?;
            let dump = open_dump(&buf, a.geom, path)?;
            if !dump.has_oob() {
                bail!("{path}: the dump has no spare area");
            }
            if a.value("--data").is_none() && a.value("--oob").is_none() {
                bail!("nand-split needs --data, --oob or both");
            }
            if let Some(out) = a.value("--data") {
                write_file(out, &dump.data_image())?;
            }
            if let Some(out) = a.value("--oob") {
                write_file(out, &dump.oob_image())?;
            }
        }
        "nand-compare" => {
            let a = NandArgs::parse(args, &["--limit"])?;
            let [pa, pb] = a.positional.as_slice() else {
                bail!("nand-compare takes two dump paths\n\n{USAGE}");
            };
            let limit = match a.value("--limit") {
                Some(v) => v
                    .parse()
                    .map_err(|_| Error::new(format!("--limit: invalid number '{v}'")))?,
                None => 50,
            };
            let (ba, bb) = (read(pa)?, read(pb)?);
            let (da, db) = (open_dump(&ba, a.geom, pa)?, open_dump(&bb, a.geom, pb)?);
            println!("a: {pa}\nb: {pb}");
            print!("{}", nand::compare(&da, &db)?.report(&a.geom, limit));
        }
        "nand-clone" => {
            let a = NandArgs::parse(
                args,
                &[
                    "--out",
                    "--format",
                    "--ecc-data",
                    "--target",
                    "--target-bad",
                ],
            )?;
            let [path] = a.positional.as_slice() else {
                bail!("nand-clone takes one source dump\n\n{USAGE}");
            };
            let out = a
                .value("--out")
                .ok_or_else(|| Error::new("nand-clone needs --out"))?;
            let format = match a.value("--format").unwrap_or("data") {
                "data" => CloneFormat::Data,
                "raw" => CloneFormat::Raw,
                other => bail!("--format: expected data or raw, not '{other}'"),
            };
            let buf = read(path)?;
            let source = open_dump(&buf, a.geom, path)?;
            let ecc_buf = a.value("--ecc-data").map(read).transpose()?;
            let ecc = match (&ecc_buf, a.value("--ecc-data")) {
                (Some(b), Some(p)) => Some(open_dump(b, a.geom, p)?),
                _ => None,
            };
            let mut target_bad = match a.value("--target-bad") {
                Some(spec) => nand::parse_block_list(spec)?,
                None => Vec::new(),
            };
            if let Some(tpath) = a.value("--target") {
                let tbuf = read(tpath)?;
                let target = open_dump(&tbuf, a.geom, tpath)?;
                let bad = target.factory_bad_blocks().ok_or_else(|| {
                    Error::new(format!(
                        "{tpath}: the target dump has no spare area, its factory markers are unknown"
                    ))
                })?;
                if target.blocks() != source.blocks() {
                    bail!("{tpath}: not the same number of blocks as the source");
                }
                let written: Vec<usize> = (0..target.blocks())
                    .filter(|&b| !bad.contains(&b) && !target.block_is_blank(b))
                    .collect();
                if !written.is_empty() {
                    eprintln!(
                        "warning: {} good blocks of the target are not blank (first: {}); \
                         erase them, and only them, before programming",
                        written.len(),
                        written[0]
                    );
                }
                target_bad.extend(bad);
            }
            let result = nand::clone_image(&CloneInput {
                source: &source,
                ecc_data: ecc.as_ref(),
                target_bad: &target_bad,
                format,
            })?;
            write_file(out, &result.image)?;
            print!("{}", result.report);
            println!("wrote {out}");
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn run(args: &[String]) -> Result<()> {
    let rest = args.get(1..).unwrap_or_default();
    match (args.first().map(String::as_str), rest) {
        (Some("info"), rest) => dump_command(rest, false),
        (Some("extract"), rest) => dump_command(rest, true),
        (Some("dts"), [blob]) => {
            print!("{}", Fdt::parse(&read(blob)?)?.to_dts());
            Ok(())
        }
        (Some("cpio"), [archive, out]) => {
            let out = fresh_directory(out)?;
            let done = cpio::unpack(&read(archive)?, &out.join("rootfs"))?;
            fs::write(out.join("rootfs.manifest"), &done.manifest)?;
            println!(
                "{} files, {} directories, {} symlinks, {} special files, {} skipped",
                done.files,
                done.directories,
                done.symlinks,
                done.special,
                done.skipped.len()
            );
            Ok(())
        }
        (Some("uboot-keys"), [blob]) => uboot_keys_command(blob),
        (Some("fip-resign"), rest) => fip_resign_command(rest),
        (Some("patch-dump"), rest) => patch_dump_command(rest),
        (Some("boot-area"), rest) => boot_area_command(rest),
        (Some("flash-image"), rest) => flash_image_command(rest),
        (Some(name @ ("nand-info" | "nand-split" | "nand-compare" | "nand-clone")), rest) => {
            nand_command(name, rest)
        }
        (Some("help" | "--help" | "-h"), _) => {
            print!("{USAGE}");
            Ok(())
        }
        _ => bail!("invalid command line\n\n{USAGE}"),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sfu-flash: {e}");
            ExitCode::FAILURE
        }
    }
}
