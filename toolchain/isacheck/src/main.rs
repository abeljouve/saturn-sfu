//! isacheck: instruction set histogram and gate for little-endian MIPS32 ELF
//! files, aware of the Lexra extensions of the Realtek Taroko core.

mod decode;
mod elf;
mod scan;

use std::fmt::Write as _;
use std::fs;
use std::process::ExitCode;

use decode::Class;
use elf::Elf;
use scan::{PROFILES, Profile, Rules, Stats};

const USAGE: &str = "\
Usage:
  isacheck check [options] <elf>...    fail if an instruction is outside the profile
  isacheck hist  [options] <elf>...    histogram by instruction set class
  isacheck raw   <file> <start> <end> <vaddr>
                                       histogram of the file range [start, end)
                                       loaded at vaddr (numbers in hex)
  isacheck profiles                    list the profiles

Options:
  --profile <name>        profile for check (default: user)
  --allow <insn>          accept a mnemonic or a qualified key (\"rdhwr $29\")
  --deny <insn>           reject a mnemonic or a qualified key
  --skip-section <name>   ignore an executable section (repeatable)
  --json <file>           write the counters as JSON (hist)
  -q, --quiet             print only failures (check)

Exit status: 0 accepted, 1 rejected, 2 usage or input error.";

struct Opts {
    profile: &'static Profile,
    allow: Vec<String>,
    deny: Vec<String>,
    skip: Vec<String>,
    json: Option<String>,
    quiet: bool,
    files: Vec<String>,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        profile: Profile::find("user").unwrap(),
        allow: vec![],
        deny: vec![],
        skip: vec![],
        json: None,
        quiet: false,
        files: vec![],
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--profile" => {
                let n = val()?;
                o.profile = Profile::find(&n).ok_or(format!("unknown profile {n}"))?;
            }
            "--allow" => o.allow.push(val()?),
            "--deny" => o.deny.push(val()?),
            "--skip-section" => o.skip.push(val()?),
            "--json" => o.json = Some(val()?),
            "-q" | "--quiet" => o.quiet = true,
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            _ => o.files.push(a.clone()),
        }
    }
    if o.files.is_empty() {
        return Err("no input file".into());
    }
    Ok(o)
}

fn load(path: &str) -> Result<Elf, String> {
    let data = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let elf = Elf::parse(data).map_err(|e| format!("{path}: {e}"))?;
    if elf.machine != elf::EM_MIPS {
        return Err(format!("{path}: not a MIPS ELF file (machine {})", elf.machine));
    }
    if elf.exec.is_empty() {
        return Err(format!("{path}: no executable section"));
    }
    Ok(elf)
}

fn print_hist(title: &str, st: &Stats) {
    println!(
        "== {title}: {} words ({} data or padding words)",
        st.words, st.data_words
    );
    for (class, list) in st.by_class() {
        if class == Class::Mips1 {
            let n: u64 = list.iter().map(|x| x.1).sum();
            println!("  [{class}] {n}");
            continue;
        }
        let items: Vec<String> = list.iter().map(|(k, n)| format!("{k} {n}")).collect();
        println!("  [{class}] {}", items.join(", "));
    }
    println!(
        "  loads {}, load-use adjacent {}, mfhi/mflo then mult/div within 2: {}",
        st.loads, st.load_use, st.hilo
    );
}

fn json_escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o
}

fn to_json(st: &Stats) -> String {
    let mut s = String::from("{\n");
    let _ = writeln!(s, "  \"words\": {},", st.words);
    let _ = writeln!(s, "  \"data_words\": {},", st.data_words);
    let _ = writeln!(s, "  \"loads\": {},", st.loads);
    let _ = writeln!(s, "  \"load_use_adjacent\": {},", st.load_use);
    let _ = writeln!(s, "  \"hilo_hazards\": {},", st.hilo);
    s.push_str("  \"instructions\": {\n");
    let n = st.by_key.len();
    for (i, (k, e)) in st.by_key.iter().enumerate() {
        let class = e.class.map(Class::name).unwrap_or("unknown");
        let _ = writeln!(
            s,
            "    \"{}\": {{\"count\": {}, \"class\": \"{}\"}}{}",
            json_escape(k),
            e.count,
            class,
            if i + 1 < n { "," } else { "" }
        );
    }
    s.push_str("  }\n}\n");
    s
}

fn cmd_hist(o: &Opts) -> Result<bool, String> {
    let mut total = Stats::default();
    for f in &o.files {
        let elf = load(f)?;
        total.scan_elf(&elf, &o.skip);
    }
    let title = if o.files.len() > 3 {
        format!("{} and {} more files", o.files[..3].join(" "), o.files.len() - 3)
    } else {
        o.files.join(" ")
    };
    print_hist(&title, &total);
    if let Some(p) = &o.json {
        fs::write(p, to_json(&total)).map_err(|e| format!("{p}: {e}"))?;
    }
    Ok(true)
}

fn cmd_check(o: &Opts) -> Result<bool, String> {
    let rules = Rules {
        profile: o.profile,
        allow: o.allow.clone(),
        deny: o.deny.clone(),
    };
    let mut all_ok = true;
    for f in &o.files {
        let elf = load(f)?;
        let mut st = Stats::default();
        st.scan_elf(&elf, &o.skip);
        let mut bad = Vec::new();
        for (key, e) in &st.by_key {
            let insn = decode::decode_key(key, e.class.unwrap_or(Class::Unknown));
            if !rules.accepts(&insn) {
                bad.push((key, e));
            }
        }
        if bad.is_empty() {
            if !o.quiet {
                println!(
                    "isacheck: {f}: OK, profile {}, {} words, {} distinct instructions",
                    o.profile.name,
                    st.words,
                    st.by_key.len()
                );
            }
            continue;
        }
        all_ok = false;
        println!(
            "isacheck: {f}: FAIL, profile {}, {} instruction(s) outside the profile",
            o.profile.name,
            bad.len()
        );
        for (key, e) in bad {
            let class = e.class.unwrap_or(Class::Unknown);
            println!("  {key} [{class}]: {} occurrence(s)", e.count);
            for a in &e.examples {
                println!("    {a:#010x} {}", elf.describe(*a));
            }
        }
    }
    Ok(all_ok)
}

fn hex(s: &str) -> Result<u64, String> {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).map_err(|_| format!("bad number {s}"))
}

fn cmd_raw(args: &[String]) -> Result<bool, String> {
    let [file, start, end, vaddr] = args else {
        return Err("raw needs <file> <start> <end> <vaddr>".into());
    };
    let data = fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let (a, b, v) = (hex(start)? as usize, hex(end)? as usize, hex(vaddr)? as u32);
    if a > b || b > data.len() {
        return Err("range out of the file".into());
    }
    let words: Vec<(u32, u32)> = data[a..a + (b - a) / 4 * 4]
        .chunks_exact(4)
        .enumerate()
        .map(|(i, c)| (v + 4 * i as u32, u32::from_le_bytes([c[0], c[1], c[2], c[3]])))
        .collect();
    let mut st = Stats::default();
    st.scan(&words);
    print_hist(&format!("{file} [{a:#x},{b:#x})"), &st);
    Ok(true)
}

fn run(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("check") => cmd_check(&parse(&args[1..])?),
        Some("hist") => cmd_hist(&parse(&args[1..])?),
        Some("raw") => cmd_raw(&args[1..]),
        Some("profiles") => {
            for p in PROFILES {
                println!("{:<12} {}", p.name, p.summary);
            }
            Ok(true)
        }
        Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            Ok(true)
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("isacheck: {e}");
            ExitCode::from(2)
        }
    }
}
