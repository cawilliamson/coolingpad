//! Fan control for the llano V12 Ultra cooling pad (HOLTEK 374a:b101) over Linux hidraw.

mod daemon;
mod pad;
mod sensors;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use daemon::{Daemon, percent_for_rpm};
use pad::Pad;

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

extern "C" fn on_signal(_: i32) {
    STOP.store(true, Ordering::SeqCst);
}

const USAGE: &str = "\
usage: coolingpad <command>

commands:
  status              read the pad's speed, control source and lighting
  speed <0-100>       take software control and set the fan speed
  rpm <n>             same, in rpm as shown on the pad's display
  release             hand speed control back to the pad's roller
  daemon [--dry-run] [--interval <secs>]
                      drive the fan from a CPU/GPU temperature curve
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("coolingpad: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    match args.as_slice() {
        ["status"] => println!("{}", describe(&Pad::open()?.status()?)),
        ["speed", pct] => {
            let pct: u8 = pct
                .parse()
                .map_err(|_| format!("speed must be 0-100, got {pct}"))?;
            if pct > 100 {
                return Err(format!("speed must be 0-100, got {pct}").into());
            }
            println!("{}", describe(&Pad::open()?.set_speed(pct)?));
        }
        ["release"] => println!("{}", describe(&Pad::open()?.release()?)),
        ["rpm", rpm] => {
            let rpm: u16 = rpm.parse().map_err(|_| format!("bad rpm {rpm}"))?;
            println!("{}", describe(&Pad::open()?.set_speed(percent_for_rpm(rpm))?));
        }
        ["daemon", rest @ ..] => {
            let (mut dry_run, mut interval) = (false, 2.0);
            let mut iter = rest.iter();
            while let Some(flag) = iter.next() {
                match *flag {
                    "--dry-run" => dry_run = true,
                    "--interval" => {
                        let value = iter.next().ok_or("--interval needs a value")?;
                        interval = value.parse().map_err(|_| format!("bad interval {value}"))?;
                    }
                    other => return Err(format!("unknown flag {other}").into()),
                }
            }
            // SAFETY: signal(2) only installs a handler that flips an atomic flag.
            unsafe {
                signal(2, on_signal);
                signal(15, on_signal);
            }
            Daemon {
                dry_run,
                poll: Duration::from_secs_f64(interval),
            }
            .run(&|| STOP.load(Ordering::SeqCst))?;
        }
        _ => print!("{USAGE}"),
    }
    Ok(())
}

fn describe(status: &pad::Status) -> String {
    format!(
        "speed {}% (~{} rpm, {} control)  lights {}  raw {}",
        status.speed,
        daemon::rpm_for_percent(status.speed),
        status.controller(),
        if status.light & 0x80 != 0 {
            "off"
        } else {
            "on"
        },
        pad::hex(&status.raw),
    )
}
