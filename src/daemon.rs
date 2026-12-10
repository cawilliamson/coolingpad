//! Temperature-driven fan curve.
//!
//! Speed rises immediately and only falls once the curve is `DEADBAND_RPM` below the
//! current setting, so the fan doesn't hunt around a single threshold. Temperatures
//! are smoothed with an exponential moving average to keep short spikes from
//! stepping the fan.

use std::io;
use std::thread::sleep;
use std::time::Duration;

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
/// ends. The floor is the pad's quiet 600 rpm idle setting.
const CURVE: [(f32, u16); 5] = [
    (60.0, 600),
    (70.0, 1000),
    (80.0, 1800),
    (88.0, 2400),
    (95.0, 2800),
];
const DEADBAND_RPM: u16 = 200;
const SMOOTHING: f32 = 0.3;

pub fn rpm_for_percent(percent: u8) -> u16 {
    (f32::from(percent) * RPM_PER_PERCENT + RPM_AT_ZERO).round() as u16
}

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
        let sensors = Sensors::discover()?;
        let mut pad: Option<Pad> = None;
        let mut smoothed: Option<f32> = None;
        let mut current: Option<u16> = None;

        while !stop() {
            let Some(raw) = sensors.hottest() else {
                sleep(self.poll);
                continue;
            };
            let temp = smoothed.map_or(raw, |s| s + SMOOTHING * (raw - s));
            smoothed = Some(temp);

            let wanted = target_rpm(temp);
            let target = match current {
                Some(prev) if wanted < prev && prev - wanted < DEADBAND_RPM => prev,
                _ => wanted,
            };
            let percent = percent_for_rpm(target);

            if self.dry_run {
                println!("{temp:5.1} °C -> {target} rpm ({percent} %)");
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
