//! Replay of recorded frames: what the daemon would do with them.
//!
//! The input is text, one frame per line in hexadecimal, from the
//! destination address and without FCS. Spaces inside a frame are ignored,
//! `#` starts a comment, and a line may begin with `@<milliseconds>` to
//! place the frame in time; otherwise each frame comes 10 ms after the one
//! before.
//!
//! The frames are given to a state machine that is allowed to answer and
//! that runs on the bench platform; its answers are printed, never sent.

use crate::config::{Settings, hex_bytes};
use crate::log::dump;
use crate::platform::{Bench, Hardware};
use onu_oam::{Onu, Output, Permissions};
use std::io::{self, Write};

const STEP_MS: u64 = 10;

fn print(out: &mut impl Write, hardware: &mut Hardware, output: Output) -> io::Result<()> {
    for event in &output.events {
        writeln!(out, "    {event}")?;
    }
    for line in hardware.take_trace() {
        writeln!(out, "    platform: {line}")?;
    }
    for frame in &output.frames {
        writeln!(out, "  > {}", dump(frame))?;
    }
    Ok(())
}

/// Replay `text` and write the outcome to `out`. Returns the number of
/// lines that could not be read as a frame.
pub fn replay(settings: &Settings, text: &str, out: &mut impl Write) -> io::Result<usize> {
    let mut onu = Onu::new(settings.onu.clone(), Permissions::transmit());
    let mut hardware = Hardware::Bench(Bench::default());
    let mut now = 0u64;
    let mut bad = 0;
    let started = onu.start(now, &mut hardware);
    print(out, &mut hardware, started)?;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (at, hex) = match line.strip_prefix('@') {
            Some(rest) => {
                let (ms, hex) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                (ms.parse::<u64>().ok(), hex)
            }
            None => (Some(now + STEP_MS), line),
        };
        let (Some(at), Some(frame)) = (at, hex_bytes(hex)) else {
            writeln!(out, "! line {}: not a frame", n + 1)?;
            bad += 1;
            continue;
        };
        // Let the timers run up to the frame.
        while now + STEP_MS < at {
            now += STEP_MS;
            let polled = onu.poll(now, &mut hardware);
            print(out, &mut hardware, polled)?;
        }
        now = now.max(at);
        writeln!(out, "{now:>8} < {}", dump(&frame))?;
        let answered = onu.on_frame(now, &frame, &mut hardware);
        print(out, &mut hardware, answered)?;
    }
    Ok(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "
[daemon]
interface = \"eth0\"
[identity]
mac = \"00:00:5E:00:53:01\"
info_oui = \"00-00-5E\"
[attributes]
\"D7/0006\" = \"ascii:XXXXXXXX\"
";

    fn run(input: &str) -> (String, usize) {
        let settings = Settings::from_text(CONFIG).unwrap();
        let mut out = Vec::new();
        let bad = replay(&settings, input, &mut out).unwrap();
        (String::from_utf8(out).unwrap(), bad)
    }

    #[test]
    fn a_get_is_answered_on_paper() {
        // A Get of the manufacturer information, then a reset request.
        let input = "
# capability read
0180c2000002 00005e0053fe 8809 03 0050 fe 001000 01 d600000100 d70006 00
@500 0180c2000002 00005e0053fe 8809 03 0050 fe 001000 03 d600000100 d9000180 00
";
        let (text, bad) = run(input);
        assert_eq!(bad, 0, "{text}");
        assert!(text.contains("get D7/0006 (manufacturer information) on onu: ok"), "{text}");
        let answer = "  > 0180c200000200005e00530188090300";
        assert!(text.contains(answer), "{text}");
        assert!(text.contains("fe00100002d600000100d70006085858585858585858"), "{text}");
        assert!(text.contains("     500 < "), "{text}");
        assert!(text.contains("reset requested by the OLT: not done"), "{text}");
        assert!(text.contains("set D9/0001 (reset ONU) on onu: not done, answered \"unsupported\""), "{text}");
    }

    #[test]
    fn unreadable_lines_are_counted() {
        let (text, bad) = run("zz\n@x 00\n0180c2\n");
        assert_eq!(bad, 2);
        assert!(text.contains("! line 1: not a frame") && text.contains("! line 2: not a frame"));
        assert!(text.contains("frame ignored: not an OAMPDU"));
    }
}
