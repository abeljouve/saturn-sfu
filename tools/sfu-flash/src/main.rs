use std::fs;
use std::path::Path;
use std::process::ExitCode;

use sfu_flash::error::{Error, Result};
use sfu_flash::fdt::Fdt;
use sfu_flash::layout::{DEFAULT_MTDPARTS, parse_mtdparts};
use sfu_flash::report::{self, Options};
use sfu_flash::{bail, cpio};

const USAGE: &str = "\
Usage:
  sfu-flash info    [options] <dump>            describe the content of a flash dump
  sfu-flash extract [options] <dump> <out-dir>  describe and unpack a flash dump
  sfu-flash dts     <blob>                      print a device tree blob as source
  sfu-flash cpio    <archive> <out-dir>         unpack a cpio archive without privileges

Options:
  --mtdparts <spec>  partition layout in the kernel mtdparts syntax
                     (default: the layout of the F-MDONU05A vendor firmware)
  --identity         print the serial number and MAC address of the unit
";

fn read(path: &str) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| Error::from(e).context(path))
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
    let mut positional = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--identity" => identity = true,
            "--mtdparts" => match iter.next() {
                Some(spec) => mtdparts = spec.clone(),
                None => bail!("--mtdparts needs a value"),
            },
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
        report::run(&dump, &parts, &Options { identity, out })?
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
