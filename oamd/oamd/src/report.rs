//! What `ponctl json` tells of the line: the port, the optical module, the
//! temperature of the SoC and the counters, as the members of one JSON object.
//! `pon-line json` puts the state of its service and its history around them.

use crate::epon::{STAT_NAMES, Status};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

/// Appends `text` as a JSON string.
fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The members of one object.
#[derive(Default)]
struct Object(String);

impl Object {
    fn key(&mut self, key: &str) -> &mut String {
        if !self.0.is_empty() {
            self.0.push(',');
        }
        quote(&mut self.0, key);
        self.0.push(':');
        &mut self.0
    }

    fn text(&mut self, key: &str, value: &str) {
        quote(self.key(key), value);
    }

    fn raw(&mut self, key: &str, value: impl std::fmt::Display) {
        let _ = write!(self.key(key), "{value}");
    }

    fn object(&mut self, key: &str, value: Object) {
        self.raw(key, format_args!("{{{}}}", value.0));
    }
}

/// Bytes of the diagnostics of the module, big-endian.
fn word(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

/// A power in tenths of a microwatt, in dBm; nothing at the floor of the
/// scale, which is what a module reads without light.
fn dbm(power: u16) -> String {
    if power <= 1 { String::new() } else { format!("{:.2}", 10.0 * (f64::from(power) / 10_000.0).log10()) }
}

/// A name of the identification of the module: 16 characters, padded.
fn name(id: &[u8], at: usize) -> Option<String> {
    let b = id.get(at..at + 16)?;
    let s: String = b.iter().filter(|b| (b' '..=b'~').contains(b)).map(|&b| char::from(b)).collect();
    Some(s.trim_end_matches(' ').to_owned())
}

/// The module, from its two EEPROMs. A module without supply answers nothing.
fn module(id: Option<&[u8]>, diagnostics: Option<&[u8]>) -> Object {
    let mut o = Object::default();
    if let Some(id) = id {
        for (key, at) in [("vendor", 20), ("model", 40)] {
            if let Some(n) = name(id, at) {
                o.text(key, &n);
            }
        }
    }
    // Internally calibrated: 1/256 degree, 100 uV, 2 uA, 0.1 uW.
    let d = diagnostics.unwrap_or(&[]);
    if let (Some(temperature), Some(supply), Some(bias), Some(tx), Some(rx)) =
        (word(d, 96), word(d, 98), word(d, 100), word(d, 102), word(d, 104))
    {
        o.text("temperature", &format!("{:.1}", f64::from(temperature.cast_signed()) / 256.0));
        o.text("supply", &format!("{:.2}", f64::from(supply) / 10_000.0));
        o.text("bias", &format!("{:.2}", f64::from(bias) / 500.0));
        o.text("tx_dbm", &dbm(tx));
        o.text("rx_dbm", &dbm(rx));
    }
    o
}

fn port(status: Result<(&Status, &str), &str>) -> Object {
    let mut o = Object::default();
    match status {
        Ok((st, text)) => {
            for (key, on) in [
                ("signal", st.signal),
                ("link", st.link),
                ("armed", st.armed),
                ("registered", st.registered),
                ("dark", st.dark()),
                ("tripped", st.tripped != 0),
                ("traffic", st.traffic != 0),
            ] {
                o.raw(key, on);
            }
            o.text("fec", &format!("upstream {}, downstream {}", st.fec_up, st.fec_down));
            o.text("module_supply", &st.module.to_string());
            o.text("text", text.trim_end());
        }
        Err(e) => o.text("error", e),
    }
    o
}

fn read(root: &Path, path: &str) -> Option<String> {
    let text = fs::read_to_string(root.join(path)).ok()?;
    Some(text.trim_end().to_owned())
}

/// The temperature of the die, from the monitoring device of the SoC.
fn soc(root: &Path) -> Object {
    let mut o = Object::default();
    let devices = fs::read_dir(root.join("sys/class/hwmon")).into_iter().flatten().flatten();
    for d in devices {
        let d = d.path();
        if read(&d, "name").as_deref() != Some("ca8271_soc") {
            continue;
        }
        if let Some(t) = read(&d, "temp1_input").and_then(|t| t.parse::<f64>().ok()) {
            o.text("temperature", &format!("{:.1}", t / 1000.0));
        }
        break;
    }
    o
}

fn devices(root: &Path) -> Object {
    let mut o = Object::default();
    for device in ["pon", "pon-bc"] {
        let at = format!("sys/class/net/{device}/statistics");
        let mut counters = Object::default();
        for counter in ["rx_bytes", "tx_bytes", "rx_packets", "tx_packets"] {
            if let Some(v) = read(root, &format!("{at}/{counter}")) {
                counters.text(counter, &v);
            }
        }
        if !counters.0.is_empty() {
            o.object(device, counters);
        }
    }
    o
}

/// The members, without the braces around them. `status` is what the driver
/// said with the text of `ponctl status`, or its error; `stats` its counters,
/// none when they could not be read. Files are read below `root`.
pub fn members(status: Result<(&Status, &str), &str>, stats: &[u32], root: &Path) -> String {
    let mut o = Object::default();
    o.object("port", port(status));
    let eeprom = |n: u8| fs::read(root.join(format!("sys/bus/i2c/devices/1-00{n}/eeprom"))).ok();
    o.object("module", module(eeprom(50).as_deref(), eeprom(51).as_deref()));
    o.object("soc", soc(root));
    let mut counters = Object::default();
    for (name, value) in STAT_NAMES.iter().zip(stats) {
        counters.text(name, &value.to_string());
    }
    o.object("counters", counters);
    o.object("devices", devices(root));
    let watch = read(root, "sys/kernel/debug/saturn_ne/pon_laser").unwrap_or_default();
    o.text("laser_watch", &watch);
    o.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_escaped() {
        let mut s = String::new();
        quote(&mut s, "a\"b\\c\nd\u{1}\u{b5}");
        assert_eq!(s, "\"a\\\"b\\\\c\\nd\\u0001\u{b5}\"");
    }

    #[test]
    fn a_module() {
        let mut id = vec![0u8; 256];
        id[20..36].copy_from_slice(b"ACME            ");
        id[40..56].copy_from_slice(b"XG-1\x00           ");
        let mut d = vec![0u8; 256];
        for (at, v) in [(96, 0xffc0u16), (98, 32_345), (100, 5_950), (102, 20_893), (104, 92)] {
            d[at..at + 2].copy_from_slice(&v.to_be_bytes());
        }
        assert_eq!(
            module(Some(&id), Some(&d)).0,
            "\"vendor\":\"ACME\",\"model\":\"XG-1\",\"temperature\":\"-0.2\",\"supply\":\"3.23\",\
             \"bias\":\"11.90\",\"tx_dbm\":\"3.20\",\"rx_dbm\":\"-20.36\""
        );
        assert_eq!(module(None, Some(&d[..100])).0, "");
        assert_eq!(dbm(0), "");
        assert_eq!(dbm(1), "");
        assert_eq!(dbm(10_000), "0.00");
    }

    #[test]
    fn an_error_and_nothing_to_read() {
        let m = members(Err("no \"driver\""), &[], Path::new("/nonexistent"));
        assert_eq!(
            m,
            "\"port\":{\"error\":\"no \\\"driver\\\"\"},\"module\":{},\"soc\":{},\"counters\":{},\
             \"devices\":{},\"laser_watch\":\"\""
        );
    }
}
