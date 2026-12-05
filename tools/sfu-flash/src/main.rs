use std::fs;
use std::path::Path;
use std::process::ExitCode;

use sfu_flash::error::{Error, Result};
use sfu_flash::fdt::Fdt;
use sfu_flash::fip::Fip;
use sfu_flash::layout::{DEFAULT_MTDPARTS, parse_mtdparts};
use sfu_flash::report::{self, Options};
use sfu_flash::resign::{self, KeySet, Replacements};
use sfu_flash::{bail, certchain, cpio, pki, ubootkey};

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

Options of info and extract:
  --mtdparts <spec>  partition layout in the kernel mtdparts syntax
                     (default: the layout of the F-MDONU05A vendor firmware)
  --identity         print the serial number and MAC address of the unit
  --tag-key <file>   PEM or DER public key to verify the image tag signature
  --serial-key <file>  PEM or DER public key to verify the serial-data signature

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
