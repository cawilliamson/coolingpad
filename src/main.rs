//! Fan control for the llano V12 Ultra cooling pad (HOLTEK 374a:b101) over Linux hidraw.

mod daemon;
mod pad;
mod sensors;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use daemon::Daemon;
use pad::Pad;

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

extern "C" fn on_signal(_: i32) {
    STOP.store(true, Ordering::SeqCst);
}

const USAGE: &str = "\
usage: coolingpad [--dry-run] [--interval <secs>] [status]

With no arguments it runs the fan curve, driving the pad from the CPU and GPU
temperatures. `status` reads the pad without touching it.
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

    if args == ["status"] {
        println!("{}", describe(&Pad::open()?.status()?));
        return Ok(());
    }

    let (mut dry_run, mut interval) = (false, 2.0);
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        match *flag {
            "--dry-run" => dry_run = true,
            "--interval" => {
                let value = iter.next().ok_or("--interval needs a value")?;
                interval = value.parse().map_err(|_| format!("bad interval {value}"))?;
            }
            other => return Err(format!("unknown argument {other}\n\n{USAGE}").into()),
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
