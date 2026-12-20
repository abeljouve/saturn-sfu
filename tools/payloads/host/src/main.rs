//! `sfu-payload`: host side of the payloads.

use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use sfu_payload_host::isa::{self, Histogram};
use sfu_payload_host::{dumprx, netrx, xmodem};

const USAGE: &str = "\
usage:
  sfu-payload send <serial port> <file> [--baud <rate>]
      send a file with XMODEM-CRC to the U-Boot `loadx <addr>` command
  sfu-payload capture <serial port> <log> [--baud <rate>] [--command <text>] [--idle <seconds>]
      copy the console to <log> (and to the terminal) until it stays quiet
      for <seconds> (default 15); with --command, type <text> first
  sfu-payload dump <out-dir> <log>...
      check the lines of the `dump` payload (or `sfu-probe mem`) in the logs,
      write each range to <out-dir>, report what is missing and how to read it again
  sfu-payload netdump <listen address:port> <out-dir>
      receive the flash backup of `sfu-probe mtd <ip>:<port>`
  sfu-payload isa [--out <dir>] <elf>...
      instruction histogram, instruction-set check and store census of payloads
  sfu-payload info <file>...
      size, CRC-32 and SHA-256 of payload images, with the U-Boot command that
      checks them after loading
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("send") => send(&args[1..]),
        Some("capture") => capture(&args[1..]),
        Some("dump") => dump(&args[1..]),
        Some("netdump") => netdump(&args[1..]),
        Some("isa") => isa_cmd(&args[1..]),
        Some("info") => info(&args[1..]),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}

/// Splits `--name value` options from positional arguments.
fn options(args: &[String], names: &[&str]) -> Result<(Vec<String>, Vec<(String, String)>), String> {
    let mut pos = Vec::new();
    let mut opts = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(n) = a.strip_prefix("--") {
            if !names.contains(&n) {
                return Err(format!("unknown option --{n}\n{USAGE}"));
            }
            let v = it.next().ok_or(format!("--{n} needs a value"))?;
            opts.push((n.to_string(), v.clone()));
        } else {
            pos.push(a.clone());
        }
    }
    Ok((pos, opts))
}

fn opt<'a>(opts: &'a [(String, String)], name: &str) -> Option<&'a str> {
    opts.iter().find(|o| o.0 == name).map(|o| o.1.as_str())
}

fn open_port(path: &str, baud: u32) -> Result<Box<dyn serialport::SerialPort>, String> {
    serialport::new(path, baud).timeout(Duration::from_millis(100)).open().map_err(|e| format!("{path}: {e}"))
}

fn send(args: &[String]) -> Result<bool, String> {
    let (pos, opts) = options(args, &["baud"])?;
    let [port, file] = pos.as_slice() else { return Err(USAGE.into()) };
    let baud = opt(&opts, "baud").map(|b| b.parse().map_err(|_| "bad --baud")).transpose()?.unwrap_or(115_200);
    let data = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let mut p = open_port(port, baud)?;
    eprintln!("waiting for the XMODEM poll of `loadx`...");
    let t0 = Instant::now();
    xmodem::send(&mut p, &data, &mut io::stderr()).map_err(|e| e.to_string())?;
    eprintln!("\nsent {} bytes in {:.1} s, CRC-32 {:08x}", data.len(), t0.elapsed().as_secs_f32(), sfu_payload_common::crc32::crc32(&data));
    Ok(true)
}

fn capture(args: &[String]) -> Result<bool, String> {
    let (pos, opts) = options(args, &["baud", "command", "idle"])?;
    let [port, log] = pos.as_slice() else { return Err(USAGE.into()) };
    let baud = opt(&opts, "baud").map(|b| b.parse().map_err(|_| "bad --baud")).transpose()?.unwrap_or(115_200);
    let idle: u64 = opt(&opts, "idle").map(|b| b.parse().map_err(|_| "bad --idle")).transpose()?.unwrap_or(15);
    let mut p = open_port(port, baud)?;
    let mut out = std::fs::OpenOptions::new().create(true).append(true).open(log).map_err(|e| format!("{log}: {e}"))?;
    if let Some(c) = opt(&opts, "command") {
        // Typed slowly: the U-Boot line editor echoes each character.
        for b in c.bytes().chain(std::iter::once(b'\r')) {
            p.write_all(&[b]).map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let mut last = Instant::now();
    let mut total = 0usize;
    let mut buf = [0u8; 4096];
    while last.elapsed() < Duration::from_secs(idle) {
        match p.read(&mut buf) {
            Ok(n) if n > 0 => {
                out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                io::stdout().write_all(&buf[..n]).ok();
                io::stdout().flush().ok();
                total += n;
                last = Instant::now();
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    eprintln!("\n{total} bytes appended to {log} (quiet for {idle} s)");
    Ok(true)
}

fn dump(args: &[String]) -> Result<bool, String> {
    let [dir, logs @ ..] = args else { return Err(USAGE.into()) };
    if logs.is_empty() {
        return Err(USAGE.into());
    }
    let mut c = dumprx::Collected::default();
    for l in logs {
        c.add_log(&std::fs::read(l).map_err(|e| format!("{l}: {e}"))?);
    }
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut report = String::new();
    report += &format!("{} damaged record lines dropped\n", c.rejected);
    if !c.conflicts.is_empty() {
        report += &format!(
            "{} lines read twice with different contents (registers or changing memory?), first at {:08x}; the last copy is kept\n",
            c.conflicts.len(),
            c.conflicts[0]
        );
    }
    let mut all_ok = true;
    for (&start, &len) in &c.ranges {
        let r = c.range(start, len);
        let name = format!("{start:08x}-{len:x}.bin");
        std::fs::write(dir.join(&name), &r.bytes).map_err(|e| e.to_string())?;
        report += &format!("\n{name}\n{}", r.report());
        if !r.complete() {
            all_ok = false;
            report += "  read the missing parts again with:\n";
            for a in r.retry_args() {
                if start >= 0x8000_0000 {
                    report += &format!("    go a2030000 {a}\n");
                } else {
                    report += &format!("    sfu-probe mem {a}\n");
                }
            }
        }
        if r.end_check == Some(false) {
            all_ok = false;
        }
    }
    if c.ranges.is_empty() {
        report += "no dump record found\n";
        all_ok = false;
    }
    std::fs::write(dir.join("report.txt"), &report).map_err(|e| e.to_string())?;
    print!("{report}");
    Ok(all_ok)
}

fn netdump(args: &[String]) -> Result<bool, String> {
    let [addr, dir] = args else { return Err(USAGE.into()) };
    let l = TcpListener::bind(addr).map_err(|e| format!("{addr}: {e}"))?;
    eprintln!("listening on {addr}; on the board: sfu-probe mtd <this host ip>:<port>");
    let (s, peer) = l.accept().map_err(|e| e.to_string())?;
    eprintln!("connection from {peer}");
    let mut last = Instant::now();
    let b = netrx::receive(io::BufReader::with_capacity(1 << 20, s), |b| {
        if last.elapsed() > Duration::from_secs(2) {
            let got: usize = b.parts.values().map(|p| p.received.iter().filter(|&&r| r).count()).sum();
            eprintln!("  {} MiB received", got >> 20);
            last = Instant::now();
        }
    })
    .map_err(|e| e.to_string())?;
    let rep = netrx::write(&b, Path::new(dir)).map_err(|e| e.to_string())?;
    print!("{rep}");
    Ok(b.ended && b.parts.values().all(|p| p.complete()))
}

/// Load address of each bare-metal payload, by file name (`memwin` and
/// `smpprobe` share the slot of `hello`).
const LOAD: [(&str, u32); 7] = [
    ("hello", 0xa200_0000),
    ("cpuinfo", 0xa201_0000),
    ("isaprobe", 0xa202_0000),
    ("dump", 0xa203_0000),
    ("wdt", 0xa204_0000),
    ("memwin", 0xa200_0000),
    ("smpprobe", 0xa200_0000),
];

fn info(args: &[String]) -> Result<bool, String> {
    if args.is_empty() {
        return Err(USAGE.into());
    }
    for f in args {
        let d = std::fs::read(f).map_err(|e| format!("{f}: {e}"))?;
        let crc = sfu_payload_common::crc32::crc32(&d);
        let stem = Path::new(f).file_stem().unwrap().to_string_lossy().to_string();
        let sha: String = sfu_payload_common::sha256::sha256(&d).iter().map(|b| format!("{b:02x}")).collect();
        print!("{f}: {:#x} bytes, crc32 {crc:08x}, sha256 {sha}", d.len());
        if let Some((_, a)) = LOAD.iter().find(|l| l.0 == stem) {
            print!("; after `loadx {a:08x}`: `crc32 {a:08x} {:x}` must print {crc:08x}", d.len());
        }
        println!();
    }
    Ok(true)
}

fn isa_cmd(args: &[String]) -> Result<bool, String> {
    let (pos, opts) = options(args, &["out"])?;
    if pos.is_empty() {
        return Err(USAGE.into());
    }
    let mut ok = true;
    for path in &pos {
        let elf = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let name = Path::new(path).file_name().unwrap().to_string_lossy().to_string();
        let sections = isa::elf_sections(&elf).map_err(|e| format!("{path}: {e}"))?;
        let mut text = Histogram::default();
        let mut probes = Histogram::default();
        let mut report = format!("{name}\n");
        let mut bad = Vec::new();
        let mut census = isa::Census::default();
        for s in sections.iter().filter(|s| s.exec && !s.data.is_empty()) {
            if s.name == ".isaprobe" {
                for c in s.data.chunks_exact(4) {
                    probes.add(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                }
            } else {
                for (k, c) in s.data.chunks_exact(4).enumerate() {
                    let w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                    text.add(w);
                    let d = isa::decode(w);
                    if !isa::harness_allowed(&d) {
                        bad.push((s.addr + 4 * k as u32, w, d.mnemonic));
                    }
                }
            }
            // The census covers the instructions under test too.
            let c = isa::census(s.addr, &s.data);
            census.const_stores.extend(c.const_stores);
            census.dynamic_stores += c.dynamic_stores;
            census.io_constants.extend(c.io_constants);
        }
        report += &text.render("code (instruction set of the vendor firmware required)");
        if probes.words > 0 {
            report += &probes.render(".isaprobe (instructions under test, not checked)");
        }
        if bad.is_empty() {
            report += "instruction-set check: PASS\n";
        } else {
            ok = false;
            report += "instruction-set check: FAIL\n";
            for (a, w, m) in &bad {
                report += &format!("  {a:08x}: {w:08x} {m}\n");
            }
        }
        report += &format!(
            "store census: {} stores through a constant address, {} through a computed one\n",
            census.const_stores.len(),
            census.dynamic_stores
        );
        let mut census_ok = true;
        for &(pc, a, m) in &census.const_stores {
            let p = a & 0x1fff_ffff;
            let io = a >= 0xa000_0000 && p >= 0x1000_0000;
            let forbidden = isa::FORBIDDEN_STORE.iter().find(|f| (f.0..f.1).contains(&p));
            let image = name.split('.').next().unwrap_or("");
            let allowed = isa::io_store_allowed(image, p);
            if let Some(f) = forbidden {
                census_ok = false;
                report += &format!("  {pc:08x}: {m} to {a:08x}: FORBIDDEN ({})\n", f.2);
            } else if io && !allowed {
                census_ok = false;
                report += &format!("  {pc:08x}: {m} to {a:08x}: I/O store outside the allowed registers\n");
            }
        }
        let mut io: Vec<u32> = census.io_constants.iter().map(|c| c.1).collect();
        io.sort();
        io.dedup();
        report += &format!(
            "I/O addresses formed by the code (loads, arguments of the checked write helpers): {}\n",
            io.iter().map(|a| format!("{a:08x}")).collect::<Vec<_>>().join(" ")
        );
        report += if census_ok { "store census: PASS\n" } else { "store census: FAIL\n" };
        ok &= census_ok;
        print!("{report}\n");
        if let Some(dir) = opt(&opts, "out") {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            std::fs::write(Path::new(dir).join(format!("{name}.txt")), &report).map_err(|e| e.to_string())?;
        }
    }
    Ok(ok)
}

