//! `ponctl`: the control interface of the kernel's EPON MAC driver, by hand.
//!
//! ```text
//! ponctl status                 the state of the port and of its gates
//! ponctl stats                  the counters
//! ponctl dark                   exit 0 if every transmit gate is closed
//! ponctl run <step>...          one control session, the steps in order
//! ```
//!
//! "Every gate closed" is what the driver reads back from the SoC. Some gates
//! only release an output or drive a pin that may not reach the optical
//! module: `status` and `dark` list them apart, with the state of the supply
//! of the module, because what they do depends on the board.
//!
//! Steps of `run`: `open[=<timeout ms>]`, `unlock=<MAC>[/<timeout ms>]` (open
//! with the transmit unlock), `keepalive`, `arm`, `disarm`, `laser=on|off`,
//! `key=<0|1>`, `encrypt=on|off`, `traffic=on|off`, `fec-up=on|off`,
//! `fec-down=on|off`, `thresholds=<t>[,<t>...]`, `dying-gasp=<MAC>|off` (the
//! DPoE dying gasp event of that source address held, or dropped), `close`,
//! `status`, `sleep=<ms>` (keeping the session alive), `hang=<ms>`
//! (without), `abort` (die without closing). A refused step is reported and the run
//! goes on, so that what the driver refuses can be shown; the exit status
//! is the number of refusals.
//!
//! A session ends with the process: whatever a run leaves open, the driver
//! closes when it exits.

use oamd::epon::socket::Netlink;
use oamd::epon::{Client, Error, GATE_NAMES, Module, STAT_NAMES, Status};
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// Prints a line. When the reader has gone away (`ponctl status | head`) the
/// tool ends with the status of a broken pipe, never 0, which `dark` keeps for
/// a port whose gates are all closed; `println!` would panic there.
macro_rules! out {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        if writeln!(std::io::stdout(), $($arg)*).is_err() {
            std::process::exit(141);
        }
    }};
}

fn mac(text: &str) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let mut parts = text.split(':');
    for byte in &mut out {
        *byte = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    parts.next().is_none().then_some(out)
}

fn on(text: &str) -> Option<bool> {
    match text {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// The DPoE dying gasp event from `source`, on a link whose discovery is
/// complete: an Event Notification OAMPDU of 60 bytes, without FCS.
fn dying_gasp(source: [u8; 6]) -> Vec<u8> {
    let mut f = vec![0x01, 0x80, 0xc2, 0x00, 0x00, 0x02];
    f.extend_from_slice(&source);
    f.extend_from_slice(&[0x88, 0x09, 0x03, 0x00, 0x56, 0x01, 0x00, 0x00]);
    f.extend_from_slice(&[0xfe, 0x0e, 0x00, 0x10, 0x00, 0x41, 0x01]);
    f.resize(60, 0);
    f
}

fn gates(word: u32) -> String {
    if word == 0 {
        return "none".to_string();
    }
    GATE_NAMES.iter().filter(|g| word & (1 << g.0) != 0).map(|g| g.1).collect::<Vec<_>>().join(", ")
}

fn print_status(st: &Status) {
    let port = match (st.up, st.module) {
        (false, _) => "DOWN",
        (true, Module::HeldOff | Module::Cut) => "up, optical module without supply: nothing is received",
        (true, _) => "up, receiving",
    };
    out!("port: {port}");
    out!("signal: {}, link: {}, serdes status {:#06x}", st.signal, st.link, st.serdes);
    out!("transmit gates open: {} ({:#x})", gates(st.audit), st.audit);
    out!("gates found open without cause: {} ({:#x})", gates(st.tripped), st.tripped);
    print_board(st);
    out!("transmit support: kernel {}, device tree {}", st.tx_built, st.tx_allowed);
    out!("session: {}, unlocked: {}", st.session, st.unlocked);
    out!("armed: {}, transmitter released: {}, registered: {}", st.armed, st.laser, st.registered);
    if st.registered {
        out!("LLID {:#06x}", st.llid);
    }
    out!("decryption {:#x}, user traffic {:#x}", st.encrypted, st.traffic);
    out!("FEC: upstream {}, downstream {}; upstream queues: {}", st.fec_up, st.fec_down, st.up_queues);
    out!("dark: {}", st.dark());
}

/// What the gates of the SoC cannot vouch for.
fn print_board(st: &Status) {
    out!("gates that depend on the board, not counted: {} ({:#x})", gates(st.board_gates), st.board_gates);
    out!("module supply: {}, laser detector: {}", st.module, st.detector);
}

fn step(client: &mut Client<Netlink>, text: &str) -> Result<(), String> {
    let (name, value) = text.split_once('=').unwrap_or((text, ""));
    let bad = || format!("bad step {text}");
    let result: Result<(), Error> = match name {
        "open" => client.open(if value.is_empty() { None } else { Some(value.parse().map_err(|_| bad())?) }, None),
        "unlock" => {
            let (address, timeout) = match value.split_once('/') {
                Some((a, t)) => (a, Some(t.parse().map_err(|_| bad())?)),
                None => (value, None),
            };
            client.open(timeout, Some(mac(address).ok_or_else(bad)?))
        }
        "keepalive" => client.keepalive(),
        "arm" => client.set_registration(0, true),
        "disarm" => client.set_registration(0, false),
        "laser" => client.set_laser(on(value).ok_or_else(bad)?),
        "key" => client.set_key(0, value.parse().map_err(|_| bad())?, &[0x5a; 16]),
        "encrypt" => client.set_encryption(0, on(value).ok_or_else(bad)?),
        "traffic" => client.set_traffic(0, on(value).ok_or_else(bad)?),
        "fec-up" => client.set_fec(Some(on(value).ok_or_else(bad)?), None),
        "fec-down" => client.set_fec(None, Some(on(value).ok_or_else(bad)?)),
        "thresholds" => {
            let values: Result<Vec<u16>, _> = value.split(',').map(str::parse).collect();
            client.set_report_thresholds(0, &values.map_err(|_| bad())?)
        }
        "dying-gasp" if value == "off" => client.set_dying_gasp(0, None),
        "dying-gasp" => client.set_dying_gasp(0, Some(&dying_gasp(mac(value).ok_or_else(bad)?))),
        "close" => client.close(),
        "status" => client.status().map(|st| print_status(&st)),
        "sleep" => {
            let until = Instant::now() + Duration::from_millis(value.parse().map_err(|_| bad())?);
            let mut result = Ok(());
            while Instant::now() < until && result.is_ok() {
                std::thread::sleep(Duration::from_millis(200));
                result = client.keepalive();
            }
            result
        }
        "hang" => {
            std::thread::sleep(Duration::from_millis(value.parse().map_err(|_| bad())?));
            Ok(())
        }
        "abort" => std::process::abort(),
        _ => return Err(bad()),
    };
    result.map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut client = match Netlink::open().map_err(Error::Io).and_then(Client::connect) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ponctl: {e}");
            return ExitCode::from(100);
        }
    };
    match args.first().map(String::as_str) {
        Some("status") => match client.status() {
            Ok(st) => print_status(&st),
            Err(e) => {
                eprintln!("ponctl: {e}");
                return ExitCode::FAILURE;
            }
        },
        Some("dark") => match client.status() {
            Ok(st) if st.dark() => {
                out!("dark");
                print_board(&st);
            }
            Ok(st) => {
                out!("NOT DARK: gates open: {}", gates(st.audit));
                return ExitCode::FAILURE;
            }
            Err(e) => {
                eprintln!("ponctl: {e}");
                return ExitCode::from(2);
            }
        },
        Some("stats") => match client.stats() {
            Ok(words) => {
                for (name, word) in STAT_NAMES.iter().zip(words) {
                    out!("{name}: {word} ({word:#x})");
                }
            }
            Err(e) => {
                eprintln!("ponctl: {e}");
                return ExitCode::FAILURE;
            }
        },
        Some("run") => {
            let mut refused = 0u8;
            for text in &args[1..] {
                match step(&mut client, text) {
                    Ok(()) => out!("{text}: ok"),
                    Err(e) => {
                        out!("{text}: REFUSED: {e}");
                        refused += 1;
                    }
                }
            }
            return ExitCode::from(refused);
        }
        _ => {
            eprintln!("usage: ponctl status | stats | dark | run <step>...");
            return ExitCode::from(100);
        }
    }
    ExitCode::SUCCESS
}
