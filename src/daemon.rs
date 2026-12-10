//! Temperature-driven fan curve.
//!
//! The temperature is smoothed before it reaches the curve, and the resulting rpm is
//! slew-limited, so a one-second spike cannot walk the fan up to full speed. Falling
//! is gated by `DEADBAND_RPM` as well, so the fan doesn't hunt around a threshold.

use std::io;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::pad::Pad;
use crate::sensors::Sensors;

/// Percent-to-rpm fit from the two anchors we have: upstream measured 50 % -> 1550 rpm
/// on the same hardware, and this pad reports 2800 rpm at 100 %. That gives 25 rpm per
/// percent with a 300 rpm offset, so 0 % still turns the fan slowly. Unverified
/// between the anchors; 12 % landing on the 600 rpm this pad idles at is consistent
/// with it, not proof of it.
const RPM_PER_PERCENT: f32 = 25.0;
const RPM_AT_ZERO: f32 = 300.0;

/// (temperature °C, fan rpm) control points, linearly interpolated and clamped at the
/// ends. Weighted towards quiet: the fan stays near idle until the package is
/// genuinely hot.
const CURVE: [(f32, u16); 5] = [
    (55.0, 100),
    (70.0, 600),
    (80.0, 1200),
    (88.0, 2000),
    (95.0, 2800),
];

/// Smoothing time constants in seconds. Rising is deliberately much slower than
/// falling, so a brief spike is averaged away while a real drop is followed promptly.
const TAU_RISE: f32 = 45.0;
const TAU_FALL: f32 = 20.0;

/// Ceiling on how fast the target moves, in rpm per second, so even a genuine step in
/// temperature ramps the fan instead of snapping it.
const SLEW_RPM_PER_SEC: f32 = 100.0;

/// A fall smaller than this is ignored, which keeps the fan from hunting.
const DEADBAND_RPM: u16 = 200;

pub fn rpm_for_percent(percent: u8) -> u16 {
    (f32::from(percent) * RPM_PER_PERCENT + RPM_AT_ZERO).round() as u16
}

/// Percent for a target rpm. The fit puts 0 % at 300 rpm, so anything below that
/// clamps to 0 % -- the slowest the pad offers.
pub fn percent_for_rpm(rpm: u16) -> u8 {
    ((f32::from(rpm) - RPM_AT_ZERO) / RPM_PER_PERCENT)
        .clamp(0.0, 100.0)
        .round() as u8
}

pub struct Daemon {
    pub dry_run: bool,
    pub poll: Duration,
}

impl Daemon {
    pub fn run(&self, stop: &dyn Fn() -> bool) -> io::Result<()> {
        let mut sensors = Sensors::discover()?;
        let mut pad: Option<Pad> = None;
        let mut smoothed: Option<f32> = None;
        let mut current: Option<u16> = None;
        let mut last = Instant::now();

        while !stop() {
            // measured rather than assumed, so a slow poll doesn't turn into a bigger
            // smoothing step than intended
            let elapsed = last.elapsed().as_secs_f32().clamp(0.1, 60.0);
            last = Instant::now();

            let Some(raw) = sensors.hottest() else {
                sleep(self.poll);
                continue;
            };

            let tau = match smoothed {
                Some(previous) if raw < previous => TAU_FALL,
                _ => TAU_RISE,
            };
            let weight = 1.0 - (-elapsed / tau).exp();
            let temp = smoothed.map_or(raw, |previous| previous + weight * (raw - previous));
            smoothed = Some(temp);

            let wanted = target_rpm(temp);
            let held = match current {
                Some(previous) if wanted < previous && previous - wanted < DEADBAND_RPM => previous,
                _ => wanted,
            };
            let target = match current {
                Some(previous) => {
                    let ceiling = SLEW_RPM_PER_SEC * elapsed;
                    let step = (f32::from(held) - f32::from(previous)).clamp(-ceiling, ceiling);
                    (f32::from(previous) + step).round() as u16
                }
                None => held,
            };
            let percent = percent_for_rpm(target);

            if self.dry_run {
                println!("{raw:5.1} °C -> {temp:5.1} °C -> {target} rpm ({percent} %)");
                current = Some(target);
                sleep(self.poll);
                continue;
            }

            if pad.is_none() {
                pad = match Pad::open() {
                    Ok(p) => Some(p),
                    Err(e) => {
                        eprintln!("waiting for the pad: {e}");
                        sleep(self.poll);
                        continue;
                    }
                };
            }
            let Some(device) = pad.as_ref() else { continue };

            match device.status() {
                Ok(status) if status.under_software() && status.speed == percent => {}
                Ok(_) => {
                    if let Err(e) = device.set_speed(percent) {
                        eprintln!("write failed, will retry: {e}");
                        pad = None;
                    }
                }
                Err(e) => {
                    eprintln!("pad unreadable, will retry: {e}");
                    pad = None;
                }
            }
            current = Some(target);
            sleep(self.poll);
        }

        if let Some(device) = pad {
            device.release()?;
        }
        Ok(())
    }
}

fn target_rpm(temp: f32) -> u16 {
    let (first, last) = (CURVE[0], CURVE[CURVE.len() - 1]);
    if temp <= first.0 {
        return first.1;
    }
    if temp >= last.0 {
        return last.1;
    }
    for (a, b) in CURVE.iter().zip(CURVE.iter().skip(1)) {
        if temp <= b.0 {
            let fraction = (temp - a.0) / (b.0 - a.0);
            return (f32::from(a.1) + f32::from(b.1 - a.1) * fraction).round() as u16;
        }
    }
    last.1
}
