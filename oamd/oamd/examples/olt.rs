//! A simulated OLT on a packet socket, to exercise `oamd` on a bench:
//!
//! ```text
//! olt <interface> [seconds]
//! ```
//!
//! It plays OAM discovery and the provisioning sequence of a gateway
//! identity against whatever answers on the interface, prints the steps the
//! peer passed and exits with success once the link is in service. It also
//! offers a file first, which the peer is expected to refuse. Linux only.

use dpoe_oam::{MacAddr, Oui};
use oamd::packet::{FrameIo, PacketSocket};
use olt_sim::{Olt, OltConfig, Verdict};
use std::process::ExitCode;
use std::time::Instant;

const OLT_MAC: MacAddr = MacAddr([0x00, 0x00, 0x5E, 0x00, 0x53, 0xFE]);
/// The OUI of the operator's private OAM on this bench.
const OPERATOR: Oui = Oui([0x00, 0x07, 0xCB]);

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(interface) = args.next() else {
        eprintln!("usage: olt <interface> [seconds]");
        return ExitCode::from(2);
    };
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);
    let mut socket = match PacketSocket::open(&interface) {
        Ok(socket) => socket,
        Err(e) => {
            eprintln!("olt: interface {interface}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut config = OltConfig::new(OLT_MAC, Some(OPERATOR));
    config.push_file = true;
    let mut olt = Olt::new(config);
    let start = Instant::now();
    let now = || u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    olt.start(now());
    let mut buf = [0u8; 2048];
    let mut passed = 0;
    while now() < seconds * 1_000 && matches!(olt.verdict(), Verdict::Provisioning) {
        for frame in olt.poll(now()) {
            if let Err(e) = socket.send(&frame) {
                eprintln!("olt: send: {e}");
                return ExitCode::FAILURE;
            }
        }
        match socket.receive(&mut buf, 10) {
            // The loopback interface hands back what this end sent.
            Ok(Some(n)) if buf[6..12] != OLT_MAC.0 => olt.on_frame(now(), &buf[..n]),
            Ok(_) => {}
            Err(e) => {
                eprintln!("olt: receive: {e}");
                return ExitCode::FAILURE;
            }
        }
        for step in &olt.completed()[passed..] {
            println!("olt: passed: {step}");
        }
        passed = olt.completed().len();
    }
    println!("olt: file offer: {:?}", olt.file_outcome());
    println!("olt: key exchanges: {}, active key {:?}", olt.key_exchanges(), olt.active_key());
    println!("olt: verdict: {:?}", olt.verdict());
    if *olt.verdict() == Verdict::InService { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
