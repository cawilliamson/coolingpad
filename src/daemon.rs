//! Temperature-driven fan curve.
//!
//! Speed rises immediately and only falls once the curve is `DEADBAND_PCT` below the
//! current setting, so the fan doesn't hunt around a single threshold. Temperatures
//! are smoothed with an exponential moving average to keep short spikes from
//! stepping the fan.

use std::io;
use std::thread::sleep;
use std::time::Duration;

use crate::pad::Pad;
use crate::sensors::Sensors;

/// (temperature °C, fan %) control points, linearly interpolated and clamped at the ends.
/// Idle temperatures sit below the first point, so the pad is silent until the
/// machine is actually working.
const CURVE: [(f32, u8); 5] = [(60.0, 0), (70.0, 25), (80.0, 50), (88.0, 80), (95.0, 100)];
const DEADBAND_PCT: u8 = 8;
const SMOOTHING: f32 = 0.3;

pub struct Daemon {
    pub dry_run: bool,
    pub poll: Duration,
}

impl Daemon {
    pub fn run(&self, stop: &dyn Fn() -> bool) -> io::Result<()> {
        let sensors = Sensors::discover()?;
        let mut pad: Option<Pad> = None;
        let mut smoothed: Option<f32> = None;
        let mut current: Option<u8> = None;

        while !stop() {
            let Some(raw) = sensors.hottest() else {
                sleep(self.poll);
                continue;
            };
            let temp = smoothed.map_or(raw, |s| s + SMOOTHING * (raw - s));
            smoothed = Some(temp);

            let wanted = speed_for(temp);
            let target = match current {
                Some(prev) if wanted < prev && prev - wanted < DEADBAND_PCT => prev,
                _ => wanted,
            };

            if self.dry_run {
                println!("{temp:5.1} °C -> {target} %");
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
                Ok(status) if status.under_software() && status.speed == target => {}
                Ok(_) => {
                    if let Err(e) = device.set_speed(target) {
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

fn speed_for(temp: f32) -> u8 {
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
            return (f32::from(a.1) + f32::from(b.1 - a.1) * fraction).round() as u8;
        }
    }
    last.1
}
