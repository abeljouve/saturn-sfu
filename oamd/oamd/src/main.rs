//! The command line of `oamd`.

use oamd::config::Settings;
use oamd::daemon::{self, Options};
use oamd::replay;
use std::process::ExitCode;

const USAGE: &str = "\
Usage: oamd [options]

  -c, --config <file>   configuration file (default: /etc/oamd.toml)
      --check           read the configuration, print what it amounts to, exit
      --replay <file>   print what the daemon would answer to recorded frames
                        (one frame per line, hexadecimal); nothing is sent
      --transmit        allow sending OAMPDUs; without it the daemon only
                        listens
      --arm-laser       allow arming MPCP registration, which lets the laser
                        fire; needs --transmit and the laser permit file
  -h, --help            this text
  -V, --version         the version

Only arm the laser on a line of your own subscription, with the operator's
gateway unplugged: one device of a subscription on the fibre at a time.
";

#[derive(Debug, Default)]
struct Args {
    config: Option<String>,
    check: bool,
    replay: Option<String>,
    options: Options,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut out = Args::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--config" => out.config = Some(args.next().ok_or("--config needs a file")?),
            "--check" => out.check = true,
            "--replay" => out.replay = Some(args.next().ok_or("--replay needs a file")?),
            "--transmit" => out.options.transmit = true,
            "--arm-laser" => out.options.arm_laser = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("oamd {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Some(out))
}

fn summary(settings: &Settings, options: Options) -> Result<String, String> {
    let permissions = daemon::permissions(settings, options)?;
    let mode = match (permissions.may_transmit(), permissions.may_fire_laser()) {
        (false, _) => "listen-only",
        (true, false) => "transmit, laser not armed",
        (true, true) => "transmit, laser armed",
    };
    let operator = settings.onu.operator_oui.map_or("not handled".to_string(), |oui| oui.to_string());
    Ok(format!(
        "interface: {}\nmode: {mode}\nplatform: {:?}\nMAC: {}\noperator OAM: {operator}\nattributes: {}\n",
        settings.interface,
        settings.platform,
        settings.onu.mac,
        settings
            .onu
            .attributes
            .iter()
            .map(|(v, value)| format!("{v} ({} bytes)", value.len()))
            .collect::<Vec<_>>()
            .join(", "),
    ))
}

fn run(args: Args) -> Result<(), String> {
    let path = args.config.as_deref().unwrap_or("/etc/oamd.toml");
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let settings = Settings::from_text(&text).map_err(|e| format!("{path}: {e}"))?;
    if args.check {
        print!("{}", summary(&settings, args.options)?);
        for warning in &settings.warnings {
            println!("warning: {warning}");
        }
        return Ok(());
    }
    if let Some(file) = &args.replay {
        let frames = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
        let stdout = std::io::stdout();
        let bad = replay::replay(&settings, &frames, &mut stdout.lock()).map_err(|e| e.to_string())?;
        return if bad == 0 { Ok(()) } else { Err(format!("{file}: {bad} line(s) could not be read")) };
    }
    daemon::run(&settings, args.options)
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => return ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("oamd: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("oamd: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Option<Args>, String> {
        parse_args(list.iter().map(|s| s.to_string()))
    }

    #[test]
    fn the_default_is_listen_only() {
        let a = args(&[]).unwrap().unwrap();
        assert_eq!(a.options, Options { transmit: false, arm_laser: false });
        assert!(a.config.is_none() && !a.check && a.replay.is_none());
    }

    #[test]
    fn flags() {
        let a = args(&["-c", "x.toml", "--transmit", "--arm-laser", "--check"]).unwrap().unwrap();
        assert_eq!(a.config.as_deref(), Some("x.toml"));
        assert_eq!(a.options, Options { transmit: true, arm_laser: true });
        assert!(a.check);
        assert_eq!(args(&["--replay", "f"]).unwrap().unwrap().replay.as_deref(), Some("f"));
        assert!(args(&["--config"]).is_err());
        assert!(args(&["--laser"]).is_err());
        assert!(args(&["--help"]).unwrap().is_none());
    }

    #[test]
    fn the_summary_states_the_mode() {
        let settings = Settings::from_text(
            "[daemon]\ninterface = \"eth0\"\n[identity]\nmac = \"00:00:5E:00:53:01\"\ninfo_oui = \"00-00-5E\"\n[platform]\nkind = \"bench\"\n",
        )
        .unwrap();
        assert!(summary(&settings, Options::default()).unwrap().contains("mode: listen-only"));
        let transmit = Options { transmit: true, arm_laser: false };
        assert!(summary(&settings, transmit).unwrap().contains("mode: transmit, laser not armed"));
        let laser = Options { transmit: true, arm_laser: true };
        assert!(summary(&settings, laser).is_err());
    }
}
