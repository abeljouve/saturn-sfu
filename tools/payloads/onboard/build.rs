//! Linker scripts per binary, and the register table derived from `regs/`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Bare-metal payloads and their load addresses (KSEG1, 64 KiB slots).
/// `memwin` and `smpprobe` share the slot of `hello`.
const BARE: [(&str, u32); 7] = [
    ("hello", 0xa200_0000),
    ("cpuinfo", 0xa201_0000),
    ("isaprobe", 0xa202_0000),
    ("dump", 0xa203_0000),
    ("wdt", 0xa204_0000),
    ("memwin", 0xa200_0000),
    ("smpprobe", 0xa200_0000),
];

/// Blocks never read by the register snapshot: data and FIFO registers of
/// these controllers can have read side effects, and their layout is only
/// partly known.
const SKIP_BLOCKS: [&str; 5] = ["flash_ctrl", "spi_nand", "i2c", "spi", "mdio"];

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    let template = std::fs::read_to_string(manifest.join("bare.ld")).unwrap();
    for (name, origin) in BARE {
        let script = out.join(format!("{name}.ld"));
        std::fs::write(&script, template.replace("__ORIGIN__", &format!("{origin:#010x}"))).unwrap();
        println!("cargo:rustc-link-arg-bin={name}=-T{}", script.display());
        println!("cargo:rustc-link-arg-bin={name}=--no-check-sections");
    }
    println!("cargo:rerun-if-changed=bare.ld");

    let user = manifest.join("user.ld");
    println!("cargo:rustc-link-arg-bin=sfu-probe=-T{}", user.display());
    println!("cargo:rustc-link-arg-bin=sfu-probe=-znoexecstack");
    println!("cargo:rerun-if-changed=user.ld");

    let regs = manifest.join("../../../regs/ca8271a");
    let mut table = String::new();
    let mut n = 0;
    for file in ["global.json", "per.json", "interrupts.json"] {
        let path = regs.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        n += emit(&path, &mut table);
    }
    let code = format!(
        "/// Generated from `regs/ca8271a/` by `build.rs`.\npub static REGS: [Reg; {n}] = [\n{table}];\n"
    );
    std::fs::write(out.join("regs_table.rs"), code).unwrap();
}

fn hex(v: &serde_json::Value) -> Option<u32> {
    let s = v.as_str()?;
    u32::from_str_radix(s.trim_start_matches("0x"), 16).ok()
}

fn readable(r: &serde_json::Value) -> bool {
    let access = r["access"].as_str().unwrap_or("");
    let name = r["name"].as_str().unwrap_or("");
    access != "W" && !name.contains("DATA") && !name.contains("FIFO")
}

fn emit(path: &Path, out: &mut String) -> usize {
    let text = std::fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut n = 0;
    let Some(blocks) = doc["blocks"].as_array() else { return 0 };
    for b in blocks {
        let bname = b["name"].as_str().unwrap();
        if b["access_type"].as_str() != Some("mmio") || SKIP_BLOCKS.contains(&bname) {
            continue;
        }
        let regs = b["registers"].as_array().cloned().unwrap_or_default();
        // (label, base) for each instance or stride unit.
        let mut units: Vec<(String, u32)> = Vec::new();
        if let Some(inst) = b["instances"].as_array() {
            for i in inst {
                if let Some(k) = hex(&i["kseg1"]) {
                    units.push((i["name"].as_str().unwrap().to_string(), k));
                }
            }
        } else if let Some(base) = hex(&b["kseg1"]) {
            if let Some(stride) = b["stride"].as_object() {
                let bytes = stride["bytes"].as_u64().unwrap() as u32;
                let count = stride["count"].as_u64().unwrap() as u32;
                let var = stride["var"].as_str().unwrap();
                for i in 0..count {
                    units.push((format!("{bname}.{var}{i}"), base + i * bytes));
                }
            } else {
                units.push((bname.to_string(), base));
            }
        }
        for (label, base) in &units {
            for r in &regs {
                if !readable(r) {
                    continue;
                }
                let off = hex(&r["offset"]).unwrap();
                let count = r["count"].as_u64().unwrap_or(1) as u32;
                let width = r["width"].as_u64().unwrap_or(32);
                if width != 32 {
                    continue;
                }
                for k in 0..count {
                    let name = if count > 1 {
                        format!("{}{}", r["name"].as_str().unwrap(), k)
                    } else {
                        r["name"].as_str().unwrap().to_string()
                    };
                    writeln!(out, "    Reg {{ block: {label:?}, name: {name:?}, addr: {:#010x} }},", base + off + 4 * k)
                        .unwrap();
                    n += 1;
                }
            }
        }
    }
    n
}
