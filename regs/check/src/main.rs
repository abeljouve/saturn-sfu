//! Validator for the register descriptions in `regs/`.
//!
//! Usage:
//!   regs-check [DIR]          validate every *.json under DIR (default: .)
//!   regs-check --map [DIR]    validate, then print the memory map as Markdown
//!
//! The format is described in regs/README.md. Exit status is 1 when an error
//! is found; warnings (overlapping windows, for instance) do not fail.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Map, Value};

const FORMAT_VERSION: u64 = 1;
const CONFIDENCE: &[&str] = &["confirmed", "observed", "inferred"];
const SOURCES: &[&str] = &[
    "vendor-device-tree",
    "vendor-kernel",
    "vendor-u-boot",
    "vendor-userspace",
    "boot-firmware",
    "console",
    "related-soc-u-boot",
    "related-soc-linux",
    "published-vendor-header",
];
const ACCESS: &[&str] = &["R", "W", "RW", "RMW", "W1C", "UNK"];
const ACCESS_TYPE: &[&str] = &["mmio", "cp0"];
const KSEG1: u64 = 0xa000_0000;
const LOW_PHYS_END: u64 = 0x2000_0000;

const META_KEYS: &[&str] = &["soc", "board", "title", "format_version"];
const WINDOW_KEYS: &[&str] = &["bus", "size", "kseg1", "confidence", "sources", "notes"];
const REGION_KEYS: &[&str] = &[
    "name", "title", "parent", "phys", "kseg1", "bus", "size", "confidence", "sources", "notes",
];
const BLOCK_KEYS: &[&str] = &[
    "id", "name", "title", "subsystem", "access_type", "parent", "compatible", "phys", "kseg1",
    "bus", "size", "stride", "instances", "irq", "clock", "interrupt_controller", "lines",
    "confidence", "sources", "registers", "notes",
];
const INSTANCE_KEYS: &[&str] = &["name", "parent", "phys", "kseg1", "bus", "irq", "notes"];
const REGISTER_KEYS: &[&str] = &[
    "offset", "name", "width", "access", "count", "description", "confidence", "sources",
    "fields",
];
const FIELD_KEYS: &[&str] = &[
    "name", "hi", "lo", "access", "description", "values", "confidence", "sources",
];
const IRQ_KEYS: &[&str] = &["controller", "line", "instance"];
const GPIO_KEYS: &[&str] = &[
    "gpio", "bank", "bit", "name", "direction", "active", "description", "confidence", "sources",
    "notes",
];
const I2C_KEYS: &[&str] = &["bus", "address", "device", "confidence", "sources", "notes"];

#[derive(Default)]
struct Report {
    errors: Vec<String>,
    warnings: Vec<String>,
}

impl Report {
    fn err(&mut self, at: &str, msg: impl AsRef<str>) {
        self.errors.push(format!("{at}: {}", msg.as_ref()));
    }
    fn warn(&mut self, at: &str, msg: impl AsRef<str>) {
        self.warnings.push(format!("{at}: {}", msg.as_ref()));
    }
}

struct Window {
    bus: u64,
    size: u64,
    kseg1: u64,
}

/// Anything with an address: region, block or block instance.
struct Item {
    name: String,
    title: String,
    at: String,
    file: String,
    parent: Option<String>,
    phys: Option<u64>,
    kseg1: Option<u64>,
    bus: Option<u64>,
    size: Option<u64>,
}

struct IrqRef {
    at: String,
    controller: String,
    line: u64,
}

#[derive(Default)]
struct Db {
    windows: Vec<Window>,
    items: Vec<Item>,
    names: HashMap<String, String>,
    block_ids: HashMap<u64, String>,
    controllers: HashMap<String, u64>,
    irqs: Vec<IrqRef>,
    gpio_banks: Option<u64>,
    stats: BTreeMap<&'static str, usize>,
}

fn hex(v: &Value) -> Option<u64> {
    let s = v.as_str()?;
    let digits = s.strip_prefix("0x")?;
    if digits.is_empty()
        || digits.len() > 16
        || !digits.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

fn is_lower_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z'))
        && c.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn is_upper_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('A'..='Z'))
        && c.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn obj<'a>(r: &mut Report, at: &str, v: &'a Value) -> Option<&'a Map<String, Value>> {
    let o = v.as_object();
    if o.is_none() {
        r.err(at, "expected an object");
    }
    o
}

fn keys(r: &mut Report, at: &str, o: &Map<String, Value>, allowed: &[&str]) {
    for k in o.keys() {
        if !allowed.contains(&k.as_str()) {
            r.err(at, format!("unknown key `{k}`"));
        }
    }
}

fn req_str<'a>(r: &mut Report, at: &str, o: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    match o.get(k).map(|v| v.as_str()) {
        Some(Some(s)) if !s.is_empty() => Some(s),
        Some(_) => {
            r.err(at, format!("`{k}` must be a non-empty string"));
            None
        }
        None => {
            r.err(at, format!("missing `{k}`"));
            None
        }
    }
}

fn opt_str(r: &mut Report, at: &str, o: &Map<String, Value>, k: &str) {
    if let Some(v) = o.get(k) {
        if !v.as_str().is_some_and(|s| !s.is_empty()) {
            r.err(at, format!("`{k}` must be a non-empty string"));
        }
    }
}

fn opt_hex(r: &mut Report, at: &str, o: &Map<String, Value>, k: &str) -> Option<u64> {
    let v = o.get(k)?;
    let n = hex(v);
    if n.is_none() {
        r.err(at, format!("`{k}` must be a lowercase hex string such as \"0x1c\""));
    }
    n
}

fn opt_uint(r: &mut Report, at: &str, o: &Map<String, Value>, k: &str) -> Option<u64> {
    let v = o.get(k)?;
    let n = v.as_u64();
    if n.is_none() {
        r.err(at, format!("`{k}` must be a non-negative integer"));
    }
    n
}

fn string_list(r: &mut Report, at: &str, o: &Map<String, Value>, k: &str) {
    if let Some(v) = o.get(k) {
        let ok = v
            .as_array()
            .is_some_and(|a| a.iter().all(|e| e.as_str().is_some_and(|s| !s.is_empty())));
        if !ok {
            r.err(at, format!("`{k}` must be a list of non-empty strings"));
        }
    }
}

/// Checks `confidence` and `sources`. Both are mandatory when `required`.
fn provenance(r: &mut Report, at: &str, o: &Map<String, Value>, required: bool) {
    match o.get("confidence") {
        Some(v) => {
            if !v.as_str().is_some_and(|s| CONFIDENCE.contains(&s)) {
                r.err(at, format!("`confidence` must be one of {CONFIDENCE:?}"));
            }
        }
        None if required => r.err(at, "missing `confidence`"),
        None => {}
    }
    match o.get("sources") {
        Some(v) => match v.as_array() {
            Some(a) if !a.is_empty() => {
                for s in a {
                    if !s.as_str().is_some_and(|s| SOURCES.contains(&s)) {
                        r.err(at, format!("unknown source {s}, expected one of {SOURCES:?}"));
                    }
                }
            }
            _ => r.err(at, "`sources` must be a non-empty list"),
        },
        None if required => r.err(at, "missing `sources`"),
        None => {}
    }
}

fn check_meta(r: &mut Report, at: &str, root: &Map<String, Value>, board: bool) {
    let Some(m) = root.get("meta").and_then(|m| obj(r, &format!("{at}: meta"), m)) else {
        r.err(at, "missing `meta`");
        return;
    };
    let mat = format!("{at}: meta");
    keys(r, &mat, m, META_KEYS);
    req_str(r, &mat, m, "soc");
    if board {
        req_str(r, &mat, m, "board");
    }
    req_str(r, &mat, m, "title");
    if m.get("format_version").and_then(Value::as_u64) != Some(FORMAT_VERSION) {
        r.err(&mat, format!("`format_version` must be {FORMAT_VERSION}"));
    }
}

impl Db {
    fn claim_name(&mut self, r: &mut Report, at: &str, name: &str) {
        if !is_lower_ident(name) {
            r.err(at, format!("name `{name}` must be lower_snake_case"));
        }
        if let Some(prev) = self.names.insert(name.to_string(), at.to_string()) {
            r.err(at, format!("name `{name}` already used at {prev}"));
        }
    }

    fn translate(&self, bus: u64) -> u64 {
        for w in &self.windows {
            if bus >= w.bus && bus - w.bus < w.size {
                return w.kseg1 + (bus - w.bus);
            }
        }
        KSEG1 | (bus & 0x1fff_ffff)
    }

    /// Reads and cross-checks `phys`, `kseg1` and `bus`.
    fn addresses(
        &self,
        r: &mut Report,
        at: &str,
        o: &Map<String, Value>,
    ) -> (Option<u64>, Option<u64>, Option<u64>) {
        let phys = opt_hex(r, at, o, "phys");
        let kseg1 = opt_hex(r, at, o, "kseg1");
        let bus = opt_hex(r, at, o, "bus");
        if let Some(p) = phys {
            if p >= LOW_PHYS_END {
                r.err(at, format!("phys {p:#x} is not below {LOW_PHYS_END:#x}"));
            }
        }
        if let Some(k) = kseg1 {
            if !(KSEG1..KSEG1 + LOW_PHYS_END).contains(&k) {
                r.err(at, format!("kseg1 {k:#x} is outside KSEG1"));
            }
            if let Some(p) = phys {
                if k != p + KSEG1 {
                    r.err(at, format!("kseg1 {k:#x} does not match phys {p:#x}"));
                }
            }
        }
        if let Some(b) = bus {
            let t = self.translate(b);
            let expect = kseg1.or(phys.map(|p| p + KSEG1));
            if let Some(e) = expect {
                if t != e {
                    r.err(at, format!("bus {b:#x} translates to {t:#x}, not {e:#x}"));
                }
            }
        }
        if phys.is_none() && kseg1.is_none() && bus.is_none() {
            r.err(at, "no address (`phys`, `kseg1` or `bus`)");
        }
        (phys.or(kseg1.map(|k| k - KSEG1)), kseg1.or(phys.map(|p| p + KSEG1)), bus)
    }

    fn irq_list(&mut self, r: &mut Report, at: &str, o: &Map<String, Value>) {
        let Some(v) = o.get("irq") else { return };
        let Some(list) = v.as_array() else {
            r.err(at, "`irq` must be a list");
            return;
        };
        for (i, e) in list.iter().enumerate() {
            let iat = format!("{at}: irq[{i}]");
            let Some(e) = obj(r, &iat, e) else { continue };
            keys(r, &iat, e, IRQ_KEYS);
            opt_str(r, &iat, e, "instance");
            let c = req_str(r, &iat, e, "controller");
            let l = e.get("line").and_then(Value::as_u64);
            if l.is_none() {
                r.err(&iat, "missing integer `line`");
            }
            if let (Some(c), Some(l)) = (c, l) {
                self.irqs.push(IrqRef { at: iat, controller: c.to_string(), line: l });
            }
        }
    }

    fn windows(&mut self, r: &mut Report, at: &str, v: &Value) {
        let Some(list) = v.as_array() else {
            r.err(at, "`windows` must be a list");
            return;
        };
        for (i, w) in list.iter().enumerate() {
            let wat = format!("{at}: windows[{i}]");
            let Some(w) = obj(r, &wat, w) else { continue };
            keys(r, &wat, w, WINDOW_KEYS);
            provenance(r, &wat, w, true);
            string_list(r, &wat, w, "notes");
            let bus = opt_hex(r, &wat, w, "bus");
            let size = opt_hex(r, &wat, w, "size");
            let kseg1 = opt_hex(r, &wat, w, "kseg1");
            match (bus, size, kseg1) {
                (Some(bus), Some(size), Some(kseg1)) if size > 0 => {
                    if kseg1 < KSEG1 || kseg1 + size > KSEG1 + LOW_PHYS_END {
                        r.err(&wat, "kseg1 range leaves KSEG1");
                    }
                    self.windows.push(Window { bus, size, kseg1 });
                }
                _ => r.err(&wat, "a window needs `bus`, non-zero `size` and `kseg1`"),
            }
        }
    }

    fn regions(&mut self, r: &mut Report, file: &str, v: &Value) {
        let Some(list) = v.as_array() else {
            r.err(file, "`regions` must be a list");
            return;
        };
        for (i, g) in list.iter().enumerate() {
            let mut at = format!("{file}: regions[{i}]");
            let Some(g) = obj(r, &at, g) else { continue };
            let name = req_str(r, &at, g, "name").unwrap_or("?").to_string();
            at = format!("{file}: region {name}");
            keys(r, &at, g, REGION_KEYS);
            self.claim_name(r, &at, &name);
            let title = req_str(r, &at, g, "title").unwrap_or("").to_string();
            opt_str(r, &at, g, "parent");
            provenance(r, &at, g, true);
            string_list(r, &at, g, "notes");
            let size = opt_hex(r, &at, g, "size");
            let (phys, kseg1, bus) = self.addresses(r, &at, g);
            self.items.push(Item {
                name,
                title,
                at,
                file: file.to_string(),
                parent: g.get("parent").and_then(Value::as_str).map(str::to_string),
                phys,
                kseg1,
                bus,
                size,
            });
            *self.stats.entry("regions").or_default() += 1;
        }
    }

    fn blocks(&mut self, r: &mut Report, file: &str, v: &Value) {
        let Some(list) = v.as_array() else {
            r.err(file, "`blocks` must be a list");
            return;
        };
        for (i, b) in list.iter().enumerate() {
            let at = format!("{file}: blocks[{i}]");
            if let Some(b) = obj(r, &at, b) {
                self.block(r, file, &at, b);
            }
        }
    }

    fn block(&mut self, r: &mut Report, file: &str, at: &str, b: &Map<String, Value>) {
        let name = req_str(r, at, b, "name").unwrap_or("?").to_string();
        let at = format!("{file}: block {name}");
        keys(r, &at, b, BLOCK_KEYS);
        self.claim_name(r, &at, &name);
        match b.get("id").and_then(Value::as_u64) {
            Some(id) => {
                if let Some(prev) = self.block_ids.insert(id, at.clone()) {
                    r.err(&at, format!("id {id} already used by {prev}"));
                }
            }
            None => r.err(&at, "missing integer `id`"),
        }
        let title = req_str(r, &at, b, "title").unwrap_or("").to_string();
        req_str(r, &at, b, "subsystem");
        opt_str(r, &at, b, "parent");
        opt_str(r, &at, b, "clock");
        string_list(r, &at, b, "compatible");
        string_list(r, &at, b, "notes");
        provenance(r, &at, b, true);
        let access_type = req_str(r, &at, b, "access_type").unwrap_or("mmio");
        if !ACCESS_TYPE.contains(&access_type) {
            r.err(&at, format!("`access_type` must be one of {ACCESS_TYPE:?}"));
        }
        let mmio = access_type == "mmio";
        let size = opt_hex(r, &at, b, "size");
        let parent = b.get("parent").and_then(Value::as_str).map(str::to_string);

        let is_ctrl = match b.get("interrupt_controller") {
            Some(Value::Bool(x)) => *x,
            Some(_) => {
                r.err(&at, "`interrupt_controller` must be a boolean");
                false
            }
            None => false,
        };
        let lines = opt_uint(r, &at, b, "lines");
        if is_ctrl && lines.is_none() {
            r.err(&at, "an interrupt controller needs `lines`");
        }

        let mut limit = size;
        if let Some(s) = b.get("stride") {
            let sat = format!("{at}: stride");
            if let Some(s) = obj(r, &sat, s) {
                keys(r, &sat, s, &["var", "bytes", "count"]);
                req_str(r, &sat, s, "var");
                let bytes = s.get("bytes").and_then(Value::as_u64).filter(|n| *n > 0);
                let count = s.get("count").and_then(Value::as_u64).filter(|n| *n > 0);
                match (bytes, count) {
                    (Some(bytes), Some(count)) => {
                        if let Some(size) = size {
                            if bytes * count > size {
                                r.err(&sat, "stride x count exceeds `size`");
                            }
                        }
                        limit = Some(bytes);
                        if name == "gpio" {
                            self.gpio_banks = Some(count);
                        }
                    }
                    _ => r.err(&sat, "`bytes` and `count` must be positive integers"),
                }
            }
        }

        self.irq_list(r, &at, b);

        if let Some(inst) = b.get("instances") {
            for k in ["phys", "kseg1", "bus"] {
                if b.contains_key(k) {
                    r.err(&at, format!("`{k}` belongs to each instance, not to the block"));
                }
            }
            match inst.as_array() {
                Some(list) if !list.is_empty() => {
                    for (j, e) in list.iter().enumerate() {
                        let iat = format!("{at}: instances[{j}]");
                        let Some(e) = obj(r, &iat, e) else { continue };
                        let iname = req_str(r, &iat, e, "name").unwrap_or("?").to_string();
                        let iat = format!("{at}: instance {iname}");
                        keys(r, &iat, e, INSTANCE_KEYS);
                        self.claim_name(r, &iat, &iname);
                        string_list(r, &iat, e, "notes");
                        opt_str(r, &iat, e, "parent");
                        self.irq_list(r, &iat, e);
                        let (phys, kseg1, bus) = self.addresses(r, &iat, e);
                        if is_ctrl {
                            self.controllers.insert(iname.clone(), lines.unwrap_or(0));
                        }
                        self.items.push(Item {
                            name: iname,
                            title: title.clone(),
                            at: iat,
                            file: file.to_string(),
                            parent: e
                                .get("parent")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .or_else(|| parent.clone()),
                            phys,
                            kseg1,
                            bus,
                            size,
                        });
                    }
                }
                _ => r.err(&at, "`instances` must be a non-empty list"),
            }
        } else {
            if is_ctrl {
                self.controllers.insert(name.clone(), lines.unwrap_or(0));
            }
            if mmio {
                let (phys, kseg1, bus) = self.addresses(r, &at, b);
                self.items.push(Item {
                    name: name.clone(),
                    title: title.clone(),
                    at: at.clone(),
                    file: file.to_string(),
                    parent: parent.clone(),
                    phys,
                    kseg1,
                    bus,
                    size,
                });
            }
        }

        match b.get("registers").map(Value::as_array) {
            Some(Some(regs)) => self.registers(r, &at, regs, mmio, limit),
            _ => r.err(&at, "missing `registers` list (may be empty)"),
        }
        *self.stats.entry("blocks").or_default() += 1;
    }

    fn registers(&mut self, r: &mut Report, at: &str, regs: &[Value], mmio: bool, limit: Option<u64>) {
        let mut names = HashSet::new();
        let mut spans: Vec<(u64, u64, String)> = Vec::new();
        for (i, g) in regs.iter().enumerate() {
            let rat = format!("{at}: registers[{i}]");
            let Some(g) = obj(r, &rat, g) else { continue };
            let name = req_str(r, &rat, g, "name").unwrap_or("?").to_string();
            let rat = format!("{at}: {name}");
            keys(r, &rat, g, REGISTER_KEYS);
            if !is_upper_ident(&name) {
                r.err(&rat, "register names must be UPPER_SNAKE_CASE");
            }
            if !names.insert(name.clone()) {
                r.err(&rat, "duplicate register name");
            }
            opt_str(r, &rat, g, "description");
            provenance(r, &rat, g, false);
            match g.get("access").and_then(Value::as_str) {
                Some(a) if ACCESS.contains(&a) => {}
                _ => r.err(&rat, format!("`access` must be one of {ACCESS:?}")),
            }
            let width = g.get("width").and_then(Value::as_u64).unwrap_or(0);
            if ![8, 16, 32].contains(&width) {
                r.err(&rat, "`width` must be 8, 16 or 32");
            }
            let count = match g.get("count") {
                Some(v) => v.as_u64().filter(|n| *n > 0).unwrap_or_else(|| {
                    r.err(&rat, "`count` must be a positive integer");
                    1
                }),
                None => 1,
            };
            let Some(off) = opt_hex(r, &rat, g, "offset") else {
                if !g.contains_key("offset") {
                    r.err(&rat, "missing `offset`");
                }
                continue;
            };
            let bytes = (width / 8).max(1);
            let end = off + bytes * count;
            if mmio {
                if off % bytes != 0 {
                    r.err(&rat, format!("offset {off:#x} is not aligned to its width"));
                }
                if let Some(l) = limit {
                    if end > l {
                        r.err(&rat, format!("register ends at {end:#x}, past the block size {l:#x}"));
                    }
                }
                for (s, e, n) in &spans {
                    if off < *e && *s < end {
                        r.err(&rat, format!("overlaps register {n}"));
                    }
                }
                spans.push((off, end, name.clone()));
            } else {
                for (s, _, n) in &spans {
                    if *s == off {
                        r.err(&rat, format!("same register number as {n}"));
                    }
                }
                spans.push((off, off + 1, name.clone()));
            }
            if let Some(f) = g.get("fields") {
                match f.as_array() {
                    Some(f) => self.fields(r, &rat, f, width),
                    None => r.err(&rat, "`fields` must be a list"),
                }
            }
            *self.stats.entry("registers").or_default() += 1;
        }
    }

    fn fields(&mut self, r: &mut Report, at: &str, fields: &[Value], width: u64) {
        let mut names = HashSet::new();
        let mut used = 0u64;
        for (i, f) in fields.iter().enumerate() {
            let fat = format!("{at}: fields[{i}]");
            let Some(f) = obj(r, &fat, f) else { continue };
            let name = req_str(r, &fat, f, "name").unwrap_or("?").to_string();
            let fat = format!("{at}.{name}");
            keys(r, &fat, f, FIELD_KEYS);
            if !is_upper_ident(&name) {
                r.err(&fat, "field names must be UPPER_SNAKE_CASE");
            }
            if !names.insert(name.clone()) {
                r.err(&fat, "duplicate field name");
            }
            opt_str(r, &fat, f, "description");
            provenance(r, &fat, f, false);
            if let Some(a) = f.get("access") {
                if !a.as_str().is_some_and(|a| ACCESS.contains(&a)) {
                    r.err(&fat, format!("`access` must be one of {ACCESS:?}"));
                }
            }
            let hi = f.get("hi").and_then(Value::as_u64);
            let lo = f.get("lo").and_then(Value::as_u64);
            let (Some(hi), Some(lo)) = (hi, lo) else {
                r.err(&fat, "`hi` and `lo` must be integers");
                continue;
            };
            if lo > hi || hi >= width {
                r.err(&fat, format!("bits {hi}:{lo} do not fit a {width}-bit register"));
                continue;
            }
            let bits = hi - lo + 1;
            let mask = if bits == 64 { u64::MAX } else { ((1u64 << bits) - 1) << lo };
            if used & mask != 0 {
                r.err(&fat, "overlaps another field");
            }
            used |= mask;
            if let Some(v) = f.get("values") {
                match v.as_object() {
                    Some(m) => {
                        for (k, d) in m {
                            let ok = k.parse::<u64>().is_ok_and(|n| bits >= 64 || n < (1u64 << bits));
                            if !ok {
                                r.err(&fat, format!("value key `{k}` is not a decimal that fits the field"));
                            }
                            if !d.as_str().is_some_and(|s| !s.is_empty()) {
                                r.err(&fat, format!("value `{k}` needs a description string"));
                            }
                        }
                    }
                    None => r.err(&fat, "`values` must be an object"),
                }
            }
            *self.stats.entry("fields").or_default() += 1;
        }
    }

    fn board(&mut self, r: &mut Report, file: &str, root: &Map<String, Value>) {
        let mut seen = HashMap::new();
        let mut names = HashSet::new();
        if let Some(list) = root.get("gpios").and_then(Value::as_array) {
            for (i, g) in list.iter().enumerate() {
                let at = format!("{file}: gpios[{i}]");
                let Some(g) = obj(r, &at, g) else { continue };
                keys(r, &at, g, GPIO_KEYS);
                let name = req_str(r, &at, g, "name").unwrap_or("?");
                if !is_upper_ident(name) {
                    r.err(&at, "GPIO names must be UPPER_SNAKE_CASE");
                }
                if !names.insert(name.to_string()) {
                    r.err(&at, format!("duplicate GPIO name {name}"));
                }
                provenance(r, &at, g, true);
                req_str(r, &at, g, "description");
                string_list(r, &at, g, "notes");
                match g.get("direction").and_then(Value::as_str) {
                    Some("in" | "out" | "inout") => {}
                    _ => r.err(&at, "`direction` must be in, out or inout"),
                }
                if let Some(a) = g.get("active") {
                    if !matches!(a.as_str(), Some("low" | "high")) {
                        r.err(&at, "`active` must be low or high");
                    }
                }
                let n = g.get("gpio").and_then(Value::as_u64);
                let bank = g.get("bank").and_then(Value::as_u64);
                let bit = g.get("bit").and_then(Value::as_u64);
                let (Some(n), Some(bank), Some(bit)) = (n, bank, bit) else {
                    r.err(&at, "`gpio`, `bank` and `bit` must be integers");
                    continue;
                };
                if bit >= 32 || n != bank * 32 + bit {
                    r.err(&at, format!("gpio {n} is not bank {bank} bit {bit}"));
                }
                if let Some(banks) = self.gpio_banks {
                    if bank >= banks {
                        r.err(&at, format!("bank {bank} does not exist (the SoC has {banks})"));
                    }
                }
                if let Some(prev) = seen.insert(n, name.to_string()) {
                    r.err(&at, format!("gpio {n} already assigned to {prev}"));
                }
                *self.stats.entry("gpios").or_default() += 1;
            }
        } else {
            r.err(file, "`gpios` must be a list");
        }
        if let Some(v) = root.get("i2c") {
            let Some(list) = v.as_array() else {
                r.err(file, "`i2c` must be a list");
                return;
            };
            for (i, d) in list.iter().enumerate() {
                let at = format!("{file}: i2c[{i}]");
                let Some(d) = obj(r, &at, d) else { continue };
                keys(r, &at, d, I2C_KEYS);
                req_str(r, &at, d, "bus");
                req_str(r, &at, d, "device");
                provenance(r, &at, d, true);
                string_list(r, &at, d, "notes");
                if !opt_hex(r, &at, d, "address").is_some_and(|a| a < 0x80) {
                    r.err(&at, "`address` must be a 7-bit hex address");
                }
            }
        }
    }

    /// Checks that need every file loaded: parents, interrupts, overlaps.
    fn cross_checks(&self, r: &mut Report) {
        let by_name: HashMap<&str, &Item> = self.items.iter().map(|i| (i.name.as_str(), i)).collect();
        for it in &self.items {
            let Some(p) = &it.parent else { continue };
            let Some(parent) = by_name.get(p.as_str()) else {
                r.err(&it.at, format!("parent `{p}` does not exist"));
                continue;
            };
            if let (Some(cp), Some(pp), Some(ps)) = (it.phys, parent.phys, parent.size) {
                let cend = cp + it.size.unwrap_or(1);
                if cp < pp || cend > pp + ps {
                    r.err(&it.at, format!("lies outside its parent `{p}`"));
                }
            }
        }
        for irq in &self.irqs {
            match self.controllers.get(&irq.controller) {
                None => r.err(&irq.at, format!("`{}` is not an interrupt controller", irq.controller)),
                Some(lines) if irq.line >= *lines => {
                    r.err(&irq.at, format!("line {} past the {lines} lines of {}", irq.line, irq.controller))
                }
                Some(_) => {}
            }
        }
        for (i, a) in self.items.iter().enumerate() {
            for b in &self.items[i + 1..] {
                if a.parent != b.parent {
                    continue;
                }
                let (Some(ap), Some(bp)) = (a.phys, b.phys) else { continue };
                let (Some(asz), Some(bsz)) = (a.size, b.size) else { continue };
                if ap < bp + bsz && bp < ap + asz {
                    r.warn(&a.at, format!("overlaps {}", b.name));
                }
            }
        }
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if name != "target" && name != "check" && !name.starts_with('.') {
                collect(&p, out)?;
            }
        } else if name.ends_with(".json") && name != "schema.json" {
            out.push(p);
        }
    }
    Ok(())
}

fn fmt_addr(v: Option<u64>) -> String {
    v.map(|a| format!("`{a:#010x}`")).unwrap_or_default()
}

fn print_map(db: &Db) {
    let mut items: Vec<&Item> = db.items.iter().collect();
    items.sort_by_key(|i| (i.phys.unwrap_or(u64::MAX), std::cmp::Reverse(i.size.unwrap_or(0)), i.bus));
    println!("| Name | Description | Physical | KSEG1 | Bus | Size | File |");
    println!("| --- | --- | --- | --- | --- | --- | --- |");
    for i in items {
        println!(
            "| `{}` | {} | {} | {} | {} | {} | {} |",
            i.name,
            i.title,
            fmt_addr(i.phys),
            fmt_addr(i.kseg1),
            fmt_addr(i.bus),
            i.size.map(|s| format!("{s:#x}")).unwrap_or_default(),
            i.file
        );
    }
}

fn main() -> ExitCode {
    let mut map = false;
    let mut dir = PathBuf::from(".");
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--map" => map = true,
            "-h" | "--help" => {
                println!("usage: regs-check [--map] [DIR]");
                return ExitCode::SUCCESS;
            }
            _ => dir = PathBuf::from(a),
        }
    }

    let mut files = Vec::new();
    if let Err(e) = collect(&dir, &mut files) {
        eprintln!("regs-check: cannot read {}: {e}", dir.display());
        return ExitCode::from(2);
    }
    files.sort();

    let mut r = Report::default();
    let mut docs = Vec::new();
    for p in &files {
        let name = p.strip_prefix(&dir).unwrap_or(p).display().to_string();
        match fs::read_to_string(p).map_err(|e| e.to_string()).and_then(|s| {
            serde_json::from_str::<Value>(&s).map_err(|e| e.to_string())
        }) {
            Ok(v) => docs.push((name, v)),
            Err(e) => r.err(&name, e),
        }
    }

    // Address windows first: every address check depends on them.
    let mut db = Db::default();
    for (name, v) in &docs {
        if let Some(w) = v.get("windows") {
            db.windows(&mut r, name, w);
        }
    }
    // SoC files before board files, so that board checks see the GPIO bank count.
    let (boards, socs): (Vec<_>, Vec<_>) = docs.iter().partition(|(_, v)| v.get("gpios").is_some());
    for (name, v) in socs.iter().chain(boards.iter()) {
        let Some(root) = obj(&mut r, name, v) else { continue };
        let board = root.contains_key("gpios");
        check_meta(&mut r, name, root, board);
        if board {
            keys(&mut r, name, root, &["meta", "gpios", "i2c", "notes"]);
            string_list(&mut r, name, root, "notes");
            db.board(&mut r, name, root);
            continue;
        }
        keys(&mut r, name, root, &["meta", "windows", "regions", "blocks"]);
        if let Some(g) = root.get("regions") {
            db.regions(&mut r, name, g);
        }
        if let Some(b) = root.get("blocks") {
            db.blocks(&mut r, name, b);
        }
    }
    db.cross_checks(&mut r);

    for w in &r.warnings {
        eprintln!("warning: {w}");
    }
    for e in &r.errors {
        eprintln!("error: {e}");
    }
    let stats: Vec<String> = db.stats.iter().map(|(k, v)| format!("{v} {k}")).collect();
    eprintln!(
        "regs-check: {} files, {}: {} errors, {} warnings",
        files.len(),
        stats.join(", "),
        r.errors.len(),
        r.warnings.len()
    );
    if !r.errors.is_empty() {
        return ExitCode::FAILURE;
    }
    if map {
        print_map(&db);
    }
    ExitCode::SUCCESS
}
