//! The configuration file.
//!
//! The syntax is a subset of TOML: `[section]` headers, `key = value` lines
//! with a bare or quoted key, values that are a quoted string, an integer
//! (decimal or `0x` hexadecimal) or a boolean, and `#` comments. Unknown
//! sections and keys are errors: a misspelled safety setting must not be
//! silently ignored.
//!
//! Everything that identifies the unit comes from this file. Nothing here
//! has a default that would make two units look alike.

use dpoe_oam::discovery::Mode;
use dpoe_oam::dpoe::{Variable, ZeroWidth, status};
use dpoe_oam::operator::{Answer, AnswerTable};
use dpoe_oam::{MacAddr, Oui};
use onu_oam::event::Level;
use onu_oam::{Config, FileTransferPolicy, ResetPolicy, UnhandledSet};
use std::fmt;
use std::path::PathBuf;

/// A value of the file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Value {
    Str(String),
    Int(u64),
    Bool(bool),
}

/// One `key = value` line.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Entry {
    pub section: String,
    pub key: String,
    pub value: Value,
    pub line: usize,
}

/// What is wrong with the file, and where.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConfigError {
    /// 1-based; 0 when the error is not tied to a line.
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            0 => write!(f, "{}", self.message),
            line => write!(f, "line {line}: {}", self.message),
        }
    }
}

fn err<T>(line: usize, message: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError { line, message: message.into() })
}

/// Split a quoted string off the start of `text` (which begins with `"`).
/// Returns the string and what follows the closing quote.
fn quoted(text: &str, line: usize) -> Result<(String, &str), ConfigError> {
    let mut out = String::new();
    let mut chars = text.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &text[i + 1..])),
            '\\' => match chars.next() {
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                _ => return err(line, "unsupported escape in string"),
            },
            c => out.push(c),
        }
    }
    err(line, "unterminated string")
}

/// What is left of a line must be blank or a comment.
fn end_of_line(rest: &str, line: usize) -> Result<(), ConfigError> {
    let rest = rest.trim_start();
    if rest.is_empty() || rest.starts_with('#') { Ok(()) } else { err(line, format!("unexpected text: {rest}")) }
}

fn parse_int(text: &str) -> Option<u64> {
    let text = text.replace('_', "");
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// Parse the text of a configuration file into its entries.
pub fn parse(text: &str) -> Result<Vec<Entry>, ConfigError> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut section = String::new();
    for (n, raw) in text.lines().enumerate() {
        let line = n + 1;
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(rest) = t.strip_prefix('[') {
            let Some((name, rest)) = rest.split_once(']') else {
                return err(line, "missing ] after section name");
            };
            end_of_line(rest, line)?;
            let name = name.trim();
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')) {
                return err(line, "malformed section name");
            }
            section = name.to_string();
            continue;
        }
        let (key, rest) = if t.starts_with('"') {
            quoted(t, line)?
        } else {
            let end = t.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))).unwrap_or(t.len());
            (t[..end].to_string(), &t[end..])
        };
        if key.is_empty() {
            return err(line, "missing key");
        }
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
            return err(line, "missing = after key");
        };
        let rest = rest.trim_start();
        let value = if rest.starts_with('"') {
            let (s, rest) = quoted(rest, line)?;
            end_of_line(rest, line)?;
            Value::Str(s)
        } else {
            let word = rest.split('#').next().unwrap_or("").trim();
            match word {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                word => match parse_int(word) {
                    Some(n) => Value::Int(n),
                    None => return err(line, format!("not a string, an integer or a boolean: {word}")),
                },
            }
        };
        if entries.iter().any(|e| e.section == section && e.key == key) {
            return err(line, format!("duplicate key {key}"));
        }
        entries.push(Entry { section: section.clone(), key, value, line });
    }
    Ok(entries)
}

/// Bytes from hexadecimal text; spaces, `:` and `-` between bytes are
/// ignored.
pub fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !matches!(b, b' ' | b':' | b'-')).collect();
    if !digits.len().is_multiple_of(2) || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    digits.chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

/// The bytes of an attribute value: `hex:<bytes>`, `ascii:<text>`, or
/// `ascii/<n>:<text>` for text padded with NUL bytes to `n` bytes.
pub fn value_bytes(text: &str) -> Result<Vec<u8>, String> {
    let Some((form, body)) = text.split_once(':') else {
        return Err("expected hex:, ascii: or ascii/<n>: before the value".into());
    };
    match form {
        "hex" => hex_bytes(body).ok_or_else(|| "malformed hexadecimal".into()),
        "ascii" => Ok(body.as_bytes().to_vec()),
        form => {
            let width = form.strip_prefix("ascii/").and_then(|n| n.parse::<usize>().ok());
            let Some(width) = width else {
                return Err(format!("unknown value form {form}"));
            };
            if body.len() > width {
                return Err(format!("text longer than {width} bytes"));
            }
            let mut bytes = body.as_bytes().to_vec();
            bytes.resize(width, 0);
            Ok(bytes)
        }
    }
}

/// How the hardware is reached.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlatformKind {
    /// No hardware binding: the daemon can only listen.
    None,
    /// No hardware either, but every request succeeds and the link counts
    /// as registered: a bench where the peer is reached over plain Ethernet.
    Bench,
    /// The EPON MAC of the unit, through the control interface of its
    /// kernel driver.
    Kernel,
}

/// Everything the daemon is told.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Settings {
    /// The interface OAMPDUs are received on and sent to.
    pub interface: String,
    /// The interface of the broadcast channel, when it is to be listened to.
    pub broadcast_interface: Option<String>,
    pub onu: Config,
    /// The file whose presence, with the unit's MAC address as content,
    /// lets `--arm-laser` take effect.
    pub laser_permit: Option<PathBuf>,
    /// The file the daemon writes when the OLT turns the transmitter off
    /// for good, and whose presence keeps `--arm-laser` from taking effect.
    pub laser_hold: Option<PathBuf>,
    pub platform: PlatformKind,
    pub log_level: Level,
    /// Log a hexadecimal dump of every frame received and sent.
    pub log_frames: bool,
    /// Things the operator of the daemon should know about this file.
    pub warnings: Vec<String>,
}

fn string(e: &Entry) -> Result<&str, ConfigError> {
    match &e.value {
        Value::Str(s) => Ok(s),
        _ => err(e.line, format!("{} must be a string", e.key)),
    }
}

fn boolean(e: &Entry) -> Result<bool, ConfigError> {
    match e.value {
        Value::Bool(b) => Ok(b),
        _ => err(e.line, format!("{} must be true or false", e.key)),
    }
}

fn integer(e: &Entry, max: u64) -> Result<u64, ConfigError> {
    match e.value {
        Value::Int(n) if n <= max => Ok(n),
        Value::Int(_) => err(e.line, format!("{} must be at most {max:#x}", e.key)),
        _ => err(e.line, format!("{} must be an integer", e.key)),
    }
}

fn one_of<T: Copy>(e: &Entry, choices: &[(&str, T)]) -> Result<T, ConfigError> {
    let s = string(e)?;
    match choices.iter().find(|(name, _)| *name == s) {
        Some((_, value)) => Ok(*value),
        None => {
            let names: Vec<&str> = choices.iter().map(|(name, _)| *name).collect();
            err(e.line, format!("{} must be one of: {}", e.key, names.join(", ")))
        }
    }
}

fn operator_answer(e: &Entry) -> Result<Answer, ConfigError> {
    let s = string(e)?;
    Ok(match s {
        "none" => Answer::None,
        "echo" => Answer::Echo,
        "response" => Answer::Response,
        s => match s.strip_prefix("response:").and_then(hex_bytes) {
            Some(body) => Answer::ResponseWith(body),
            None => return err(e.line, "an answer is none, echo, response or response:<hex body>"),
        },
    })
}

impl Settings {
    /// Read the text of a configuration file.
    pub fn from_text(text: &str) -> Result<Self, ConfigError> {
        Self::from_entries(&parse(text)?)
    }

    fn from_entries(entries: &[Entry]) -> Result<Self, ConfigError> {
        let mut interface = None;
        let mut broadcast_interface = None;
        let mut mac = None;
        let mut info_oui = None;
        let mut info_vendor = 0u32;
        let mut mode = Mode::Passive;
        let mut max_pdu = 1518u16;
        let mut information_tlvs = Vec::new();
        let mut operator_oui = None;
        let mut answers = AnswerTable::silent();
        let mut attributes: Vec<(Variable, Vec<u8>)> = Vec::new();
        let mut policy = onu_oam::Policy::default();
        let mut reset = "refuse";
        let mut reset_status = status::UNSUPPORTED;
        let mut file_refused = true;
        let mut file_code = dpoe_oam::dpoe::file::response::NO_ACCESS;
        let mut zero_width = ZeroWidth::Bytes128;
        let mut laser_permit = None;
        let mut laser_hold = None;
        let mut platform = PlatformKind::None;
        let mut log_level = Level::Info;
        let mut log_frames = false;

        for e in entries {
            match (e.section.as_str(), e.key.as_str()) {
                ("daemon", "interface") => interface = Some(string(e)?.to_string()),
                ("daemon", "broadcast_interface") => broadcast_interface = Some(string(e)?.to_string()),
                ("identity", "mac") => match MacAddr::parse(string(e)?) {
                    Some(m) if m.is_unicast() && m != MacAddr::ZERO => mac = Some(m),
                    _ => {
                        return err(
                            e.line,
                            "mac must be a unicast MAC address: six hexadecimal bytes separated by colons",
                        );
                    }
                },
                ("identity", "info_oui") => match Oui::parse(string(e)?) {
                    Some(o) => info_oui = Some(o),
                    None => return err(e.line, "info_oui must be an OUI: three hexadecimal bytes separated by dashes"),
                },
                ("identity", "info_vendor") => info_vendor = integer(e, u64::from(u32::MAX))? as u32,
                ("discovery", "mode") => mode = one_of(e, &[("passive", Mode::Passive), ("active", Mode::Active)])?,
                ("discovery", "max_pdu") => max_pdu = integer(e, 0x7FF)? as u16,
                ("information", _) => {
                    let parsed =
                        string(e)?.split_once(':').and_then(|(oui, value)| Some((Oui::parse(oui)?, hex_bytes(value)?)));
                    match parsed {
                        Some((oui, value)) if value.len() <= 250 => information_tlvs.push((oui, value)),
                        _ => return err(e.line, "an information TLV is \"<OUI>:<hex value>\", at most 250 bytes"),
                    }
                }
                ("operator", "oui") => match Oui::parse(string(e)?) {
                    Some(o) => operator_oui = Some(o),
                    None => return err(e.line, "oui must be an OUI: three hexadecimal bytes separated by dashes"),
                },
                ("operator", "default") => answers.default = operator_answer(e)?,
                ("operator.answers", key) => match parse_int(key) {
                    Some(kind) if kind < 1 << 31 => answers.set(kind as u32, operator_answer(e)?),
                    _ => return err(e.line, "the key of an answer is a message type, as \"0x10\""),
                },
                ("attributes", key) => {
                    let Some(variable) = Variable::parse(key) else {
                        return err(e.line, "the key of an attribute is \"<branch>/<leaf>\", as \"D7/0006\"");
                    };
                    let value = value_bytes(string(e)?).map_err(|m| ConfigError { line: e.line, message: m })?;
                    if !(1..=128).contains(&value.len()) {
                        return err(e.line, "an attribute value is 1 to 128 bytes");
                    }
                    attributes.push((variable, value));
                }
                ("policy", "reset") => {
                    reset = one_of(e, &[("refuse", "refuse"), ("acknowledge", "acknowledge"), ("honor", "honor")])?;
                }
                ("policy", "reset_status") => match integer(e, 0xFF)? {
                    n if n > 0x80 => reset_status = n as u8,
                    _ => return err(e.line, "reset_status must be a refusal code, 0x81 to 0xFF"),
                },
                ("policy", "file_transfer") => file_refused = one_of(e, &[("refuse", true), ("silent", false)])?,
                ("policy", "file_transfer_code") => match integer(e, 0xFF)? {
                    0 => return err(e.line, "file_transfer_code 0 means success: a file is never accepted"),
                    n => file_code = n as u8,
                },
                ("policy", "unhandled_set") => {
                    policy.unhandled_set = one_of(
                        e,
                        &[("acknowledge", UnhandledSet::Acknowledge), ("unsupported", UnhandledSet::Unsupported)],
                    )?;
                }
                ("policy", "acknowledge_unapplied") => policy.acknowledge_unapplied = boolean(e)?,
                ("policy", "accept_unenforced_rules") => policy.accept_unenforced_rules = boolean(e)?,
                ("policy", "zero_missing_counters") => policy.zero_missing_counters = boolean(e)?,
                ("policy", "zero_width") => {
                    zero_width = one_of(e, &[("128", ZeroWidth::Bytes128), ("empty", ZeroWidth::Empty)])?;
                }
                ("safety", "laser_permit") => laser_permit = Some(PathBuf::from(string(e)?)),
                ("safety", "laser_hold") => laser_hold = Some(PathBuf::from(string(e)?)),
                ("platform", "kind") => {
                    platform = one_of(
                        e,
                        &[
                            ("none", PlatformKind::None),
                            ("bench", PlatformKind::Bench),
                            ("kernel", PlatformKind::Kernel),
                        ],
                    )?;
                }
                ("log", "level") => {
                    log_level =
                        one_of(e, &[("debug", Level::Debug), ("info", Level::Info), ("warning", Level::Warning)])?;
                }
                ("log", "frames") => log_frames = boolean(e)?,
                (section, key) => return err(e.line, format!("unknown setting {key} in section [{section}]")),
            }
        }

        let Some(interface) = interface else {
            return err(0, "[daemon] interface is missing");
        };
        let Some(mac) = mac else {
            return err(0, "[identity] mac is missing");
        };
        let Some(info_oui) = info_oui else {
            return err(0, "[identity] info_oui is missing");
        };
        policy.reset = match reset {
            "acknowledge" => ResetPolicy::AcknowledgeOnly,
            "honor" => ResetPolicy::Honor,
            _ => ResetPolicy::Refuse(reset_status),
        };
        policy.file_transfer =
            if file_refused { FileTransferPolicy::Refuse(file_code) } else { FileTransferPolicy::Silent };

        let mut onu = Config::new(mac, info_oui, info_vendor.to_be_bytes());
        onu.discovery.mode = mode;
        onu.discovery.local.pdu_config = max_pdu;
        onu.discovery.organization_tlvs = information_tlvs;
        onu.operator_oui = operator_oui;
        onu.operator_answers = answers;
        onu.attributes = attributes;
        onu.policy = policy;
        onu.dialect.zero_width = zero_width;

        let mut warnings = Vec::new();
        if onu.operator_oui.is_none()
            && (!onu.operator_answers.entries.is_empty() || onu.operator_answers.default != Answer::None)
        {
            warnings.push("operator answers are configured but [operator] oui is not: they are unused".to_string());
        }
        for (leaf, name) in
            [(0x0006, "manufacturer information"), (0x0012, "model number"), (0x0015, "software bundle")]
        {
            if onu.attribute(Variable::attribute(leaf)).is_none() {
                warnings.push(format!(
                    "attribute D7/{leaf:04X} ({name}) has no value: an OLT that reads it gets \"unsupported\" and may deregister the ONU"
                ));
            }
        }
        if onu.policy.acknowledge_unapplied {
            warnings.push(
                "acknowledge_unapplied is set: the OLT is told success for what the hardware did not do".to_string(),
            );
        }
        if onu.policy.accept_unenforced_rules && !onu.policy.acknowledge_unapplied {
            warnings.push(
                "accept_unenforced_rules is set: classification rules the hardware cannot enforce are acknowledged and kept"
                    .to_string(),
            );
        }
        Ok(Self {
            interface,
            broadcast_interface,
            onu,
            laser_permit,
            laser_hold,
            platform,
            log_level,
            log_frames,
            warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = "
[daemon]
interface = \"eth0\"
[identity]
mac = \"00:00:5E:00:53:01\"
info_oui = \"00-00-5E\"
";

    fn message(text: &str) -> String {
        Settings::from_text(text).unwrap_err().to_string()
    }

    #[test]
    fn syntax() {
        let entries = parse("# top\n a = 1 # one\n[s-1.x]\n\"D7/0006\" = \"a \\\"b\\\" # c\"  # tail\nflag = true\nn = 0x1F\nbig = 1_000\n").unwrap();
        let got: Vec<(&str, &str, &Value)> =
            entries.iter().map(|e| (e.section.as_str(), e.key.as_str(), &e.value)).collect();
        assert_eq!(
            got,
            [
                ("", "a", &Value::Int(1)),
                ("s-1.x", "D7/0006", &Value::Str("a \"b\" # c".into())),
                ("s-1.x", "flag", &Value::Bool(true)),
                ("s-1.x", "n", &Value::Int(31)),
                ("s-1.x", "big", &Value::Int(1000)),
            ]
        );
        assert_eq!(entries[1].line, 4);
    }

    #[test]
    fn syntax_errors_name_their_line() {
        for (text, line, what) in [
            ("[a\nx = 1", 1, "missing ]"),
            ("[a b]", 1, "malformed section"),
            ("[a] x", 1, "unexpected text"),
            ("x 1", 1, "missing ="),
            ("= 1", 1, "missing key"),
            ("x = \"abc", 1, "unterminated"),
            ("x = \"a\\n\"", 1, "unsupported escape"),
            ("x = \"a\" b", 1, "unexpected text"),
            ("x = maybe", 1, "not a string"),
            ("x = -1", 1, "not a string"),
            ("\nx = 1\nx = 2", 3, "duplicate key"),
        ] {
            let e = parse(text).unwrap_err();
            assert_eq!(e.line, line, "{text}");
            assert!(e.message.contains(what), "{text}: {}", e.message);
        }
    }

    #[test]
    fn the_broadcast_channel_is_an_interface_of_its_own() {
        let text = MINIMAL.replacen("[daemon]", "[daemon]\nbroadcast_interface = \"eth1\"", 1);
        let s = Settings::from_text(&text).unwrap();
        assert_eq!((s.interface.as_str(), s.broadcast_interface.as_deref()), ("eth0", Some("eth1")));
    }

    #[test]
    fn minimal_file_and_defaults() {
        let s = Settings::from_text(MINIMAL).unwrap();
        assert_eq!(s.interface, "eth0");
        assert_eq!(s.broadcast_interface, None);
        assert_eq!(s.onu.mac, MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]));
        assert_eq!(s.onu.discovery.mode, Mode::Passive);
        assert_eq!(s.onu.operator_oui, None);
        assert_eq!(s.onu.operator_answers, AnswerTable::silent());
        assert_eq!(s.onu.policy, onu_oam::Policy::default());
        assert_eq!(s.platform, PlatformKind::None);
        assert_eq!((&s.laser_permit, &s.laser_hold), (&None, &None));
        assert_eq!((s.log_level, s.log_frames), (Level::Info, false));
        // The three capabilities an OLT reads have no value yet.
        assert_eq!(s.warnings.len(), 3);
    }

    #[test]
    fn full_file() {
        let text = format!(
            "{MINIMAL}info_vendor = 0x01020304
[discovery]
mode = \"active\"
max_pdu = 1500
[information]
dpoe = \"00-10-00:00 20\"
[operator]
oui = \"00-00-5E\"
default = \"none\"
[operator.answers]
\"0x2\" = \"echo\"
\"0x10\" = \"response\"
\"3\" = \"response:00 00 00 02\"
[attributes]
\"D7/0006\" = \"ascii:XXXXXXXX\"
\"D7/0012\" = \"ascii/16:MODEL\"
\"D7/0015\" = \"hex:01 02:03-04\"
[policy]
reset = \"acknowledge\"
file_transfer = \"refuse\"
file_transfer_code = 5
unhandled_set = \"unsupported\"
acknowledge_unapplied = true
accept_unenforced_rules = true
zero_missing_counters = false
zero_width = \"empty\"
[safety]
laser_permit = \"/run/oamd/laser-permit\"
laser_hold = \"/etc/oamd/laser-hold\"
[platform]
kind = \"bench\"
[log]
level = \"debug\"
frames = true
"
        );
        let s = Settings::from_text(&text).unwrap();
        assert_eq!(s.onu.discovery.mode, Mode::Active);
        assert_eq!(s.onu.discovery.local.pdu_config, 1500);
        assert_eq!(s.onu.discovery.local.vendor_info, [1, 2, 3, 4]);
        assert_eq!(s.onu.discovery.organization_tlvs, [(Oui([0x00, 0x10, 0x00]), vec![0x00, 0x20])]);
        assert_eq!(s.onu.operator_oui, Some(Oui([0x00, 0x00, 0x5E])));
        assert_eq!(s.onu.operator_answers.answer(2), &Answer::Echo);
        assert_eq!(s.onu.operator_answers.answer(0x10), &Answer::Response);
        assert_eq!(s.onu.operator_answers.answer(3), &Answer::ResponseWith(vec![0, 0, 0, 2]));
        assert_eq!(s.onu.operator_answers.answer(4), &Answer::None);
        assert_eq!(s.onu.attribute(Variable::attribute(6)), Some(&b"XXXXXXXX"[..]));
        assert_eq!(s.onu.attribute(Variable::attribute(0x12)), Some(&b"MODEL\0\0\0\0\0\0\0\0\0\0\0"[..]));
        assert_eq!(s.onu.attribute(Variable::attribute(0x15)), Some(&[1, 2, 3, 4][..]));
        assert_eq!(s.onu.policy.reset, ResetPolicy::AcknowledgeOnly);
        assert_eq!(s.onu.policy.file_transfer, FileTransferPolicy::Refuse(5));
        assert_eq!(s.onu.policy.unhandled_set, UnhandledSet::Unsupported);
        assert!(s.onu.policy.acknowledge_unapplied && !s.onu.policy.zero_missing_counters);
        assert!(s.onu.policy.accept_unenforced_rules);
        assert_eq!(s.onu.dialect.zero_width, ZeroWidth::Empty);
        assert_eq!(s.laser_permit, Some(PathBuf::from("/run/oamd/laser-permit")));
        assert_eq!(s.laser_hold, Some(PathBuf::from("/etc/oamd/laser-hold")));
        assert_eq!(s.platform, PlatformKind::Bench);
        assert_eq!((s.log_level, s.log_frames), (Level::Debug, true));
        assert_eq!(s.warnings.len(), 1, "{:?}", s.warnings);
    }

    #[test]
    fn missing_and_unknown_settings_are_errors() {
        assert!(
            message("[identity]\nmac = \"00:00:5E:00:53:01\"\ninfo_oui = \"00-00-5E\"")
                .contains("interface is missing")
        );
        assert!(
            message("[daemon]\ninterface = \"eth0\"\n[identity]\ninfo_oui = \"00-00-5E\"").contains("mac is missing")
        );
        assert!(
            message("[daemon]\ninterface = \"eth0\"\n[identity]\nmac = \"00:00:5E:00:53:01\"")
                .contains("info_oui is missing")
        );
        assert_eq!(
            message(&format!("{MINIMAL}[safety]\nlaser_permitt = \"x\"")),
            "line 8: unknown setting laser_permitt in section [safety]"
        );
        assert!(message(&format!("{MINIMAL}[sefety]\nlaser_permit = \"x\"")).contains("unknown setting"));
        assert!(message(&format!("{MINIMAL}transmit = true")).contains("unknown setting"));
    }

    #[test]
    fn values_are_validated() {
        let with = |extra: &str| message(&format!("{MINIMAL}{extra}"));
        // The identity is a real station address.
        for bad in ["01:80:C2:00:00:02", "00:00:00:00:00:00", "00:00:5E:00:53", "eth0"] {
            assert!(
                message(&format!("[daemon]\ninterface = \"e\"\n[identity]\nmac = \"{bad}\"\ninfo_oui = \"00-00-5E\""))
                    .contains("unicast")
            );
        }
        assert!(with("[attributes]\n\"D7/6\" = \"ascii:x\"").contains("<branch>/<leaf>"));
        assert!(with("[attributes]\n\"D7/0006\" = \"x\"").contains("expected hex:"));
        assert!(with("[attributes]\n\"D7/0006\" = \"hex:0\"").contains("malformed hexadecimal"));
        assert!(with("[attributes]\n\"D7/0006\" = \"ascii:\"").contains("1 to 128 bytes"));
        assert!(with("[attributes]\n\"D7/0006\" = \"ascii/129:x\"").contains("1 to 128 bytes"));
        assert!(with("[attributes]\n\"D7/0006\" = \"ascii/2:xyz\"").contains("longer than 2"));
        assert!(with("[attributes]\n\"D7/0006\" = \"utf8:x\"").contains("unknown value form"));
        assert!(with("[attributes]\n\"D7/0006\" = 6").contains("must be a string"));
        // A file can never be accepted, a reset never refused with success.
        assert!(with("[policy]\nfile_transfer_code = 0").contains("never accepted"));
        assert!(with("[policy]\nfile_transfer = \"accept\"").contains("one of: refuse, silent"));
        assert!(with("[policy]\nreset_status = 0x80").contains("refusal code"));
        assert!(with("[policy]\nreset_status = 0x100").contains("at most"));
        assert!(with("[policy]\nacknowledge_unapplied = \"yes\"").contains("true or false"));
        assert!(with("[operator.answers]\n\"gate\" = \"echo\"").contains("message type"));
        assert!(with("[operator.answers]\n\"0x10\" = \"reply\"").contains("an answer is"));
        assert!(with("[operator]\noui = \"00-07\"").contains("OUI"));
        assert!(with("[information]\nx = \"00-10-00\"").contains("information TLV"));
        assert!(with("[discovery]\nmax_pdu = 4096").contains("at most"));
        assert!(with("[platform]\nkind = \"sdk\"").contains("one of: none, bench, kernel"));
    }

    #[test]
    fn unused_operator_answers_are_reported() {
        let s = Settings::from_text(&format!("{MINIMAL}[operator.answers]\n\"0x2\" = \"echo\"")).unwrap();
        assert!(s.warnings.iter().any(|w| w.contains("unused")));
    }

    #[test]
    fn the_example_file_is_valid_and_complete() {
        let s = Settings::from_text(include_str!("../../oamd.example.toml")).unwrap();
        // The kernel platform enforces no rule, and an OLT wants them all:
        // the example says so, and the daemon tells.
        assert_eq!(s.warnings.len(), 1, "{:?}", s.warnings);
        assert!(s.warnings[0].contains("accept_unenforced_rules"));
        assert_eq!(s.platform, PlatformKind::None);
        let policy = onu_oam::Policy { accept_unenforced_rules: true, ..Default::default() };
        assert_eq!(s.onu.policy, policy);
        assert_eq!(s.onu.operator_answers, AnswerTable::observed());
        assert_eq!(s.onu.dialect, dpoe_oam::dpoe::Dialect::default());
        // Placeholders only.
        assert_eq!(s.onu.mac, MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0x01]));
    }

    #[test]
    fn byte_helpers() {
        assert_eq!(hex_bytes("00 10:00-ff"), Some(vec![0x00, 0x10, 0x00, 0xFF]));
        assert_eq!(hex_bytes(""), Some(vec![]));
        assert_eq!(hex_bytes("0"), None);
        assert_eq!(hex_bytes("zz"), None);
        assert_eq!(value_bytes("ascii:a:b"), Ok(b"a:b".to_vec()));
        assert_eq!(value_bytes("ascii/4:ab"), Ok(vec![b'a', b'b', 0, 0]));
    }
}
