// SPDX-License-Identifier: GPL-2.0-or-later
//! Checks that a flash image starts, before it is programmed: the boot ROM
//! of the SoC runs on it, then the second stage that the ROM loaded, up to
//! the jump into U-Boot.
//!
//! The boot ROM is not part of this repository. It is read from a board (see
//! README.md) and given as a file.

mod bl1;
mod bl2;
mod spinand;

use std::process::ExitCode;

use sfu_flash::fip::Fip;
use sfu_flash::{gpt, pki};

const USAGE: &str = "\
usage: boot-sim --rom <bl1.bin> [options] <flash.bin>

  --rom <file>     boot ROM read from a board, 128 KiB or its first 96 KiB
  --otp <file>     copy of the fuses BL1 works on, 0x3e0 bytes; the default
                   holds a root key digest that no certificate matches
  --no-uboot       expect a second stage that finds no U-Boot and stops
  --quiet          only the verdict";

struct Args {
    rom: String,
    otp: Option<String>,
    no_uboot: bool,
    quiet: bool,
    flash: String,
}

fn parse() -> Option<Args> {
    let (mut rom, mut otp, mut flash) = (None, None, None);
    let (mut no_uboot, mut quiet) = (false, false);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--rom" => rom = Some(args.next()?),
            "--otp" => otp = Some(args.next()?),
            "--no-uboot" => no_uboot = true,
            "--quiet" => quiet = true,
            _ if a.starts_with('-') || flash.is_some() => return None,
            _ => flash = Some(a),
        }
    }
    Some(Args { rom: rom?, otp, no_uboot, quiet, flash: flash? })
}

/// The BL2 and the U-Boot of the first firmware package of the image.
fn expected(flash: &[u8]) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let table = gpt::parse(flash).ok()??;
    let entry = table.iter().find(|e| e.name == "fip0")?;
    let package = flash.get(entry.offset..entry.offset + entry.size)?;
    let fip = Fip::parse(package).ok()??;
    let part = |stem| fip.payload_of(package, stem).map(<[u8]>::to_vec);
    Some((part("bl2")?, part("bl33")))
}

struct Report(bool);

impl Report {
    fn check(&mut self, what: &str, ok: bool) {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        self.0 &= ok;
    }
}

fn run(args: &Args) -> Result<bool, String> {
    let read = |p: &str| std::fs::read(p).map_err(|e| format!("{p}: {e}"));
    let rom = read(&args.rom)?;
    let rom = rom.get(..bl1::ROM_SIZE).ok_or("the boot ROM is too short")?;
    let digest: String = pki::sha256(rom).iter().map(|b| format!("{b:02x}")).collect();
    if digest != bl1::ROM_SHA256 {
        return Err(format!("not the boot ROM this program knows (sha256 {digest})"));
    }
    let otp = match &args.otp {
        Some(p) => read(p)?.get(..bl1::OTP_SIZE).ok_or("the OTP copy is too short")?.to_vec(),
        None => bl1::default_otp(),
    };
    let flash = read(&args.flash)?;
    let (want_bl2, want_uboot) = expected(&flash).ok_or("no firmware package fip0 in the image")?;

    let mut report = Report(true);
    let first = bl1::run(rom, &otp, &flash);
    if !args.quiet {
        println!("--- boot ROM\n{}\n--- {}", first.console.trim(), first.end);
    }
    report.check("the boot ROM starts the second stage", first.started_bl2);
    report.check("the boot ROM leaves the OTP alone", !first.otp_touched);
    if !first.started_bl2 {
        return Ok(false);
    }
    let at = bl1::BL2_ENTRY as usize & 0x7_ffff;
    report.check("the second stage is loaded unchanged", first.sram[at..].starts_with(&want_bl2));

    let second = bl2::run(&first.sram, &flash);
    if !args.quiet {
        println!("--- second stage\n{}\n--- {}", second.console.trim(), second.end);
    }
    report.check("the second stage leaves the OTP bits of the flash alone", !second.flash_otp);
    match (&want_uboot, args.no_uboot) {
        (Some(uboot), false) => {
            report.check("the second stage enters U-Boot", second.entered_uboot);
            report.check("U-Boot is loaded unchanged", second.uboot(uboot.len()) == *uboot);
        }
        (None, true) => {
            report.check("the second stage stops without U-Boot", second.stopped && !second.entered_uboot)
        }
        (Some(_), true) => report.check("the package has no U-Boot", false),
        (None, false) => report.check("the package has a U-Boot", false),
    }
    Ok(report.0)
}

fn main() -> ExitCode {
    let Some(args) = parse() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("boot-sim: {e}");
            ExitCode::from(2)
        }
    }
}
