//! Temperature sources for the fan curve.
//!
//! Reads the two hwmon chips that carry this laptop's package and GPU
//! temperatures. Everything is optional: a chip that isn't present is simply
//! skipped, so the daemon runs on machines that expose only one of them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub struct Sensors {
    cpu: Option<PathBuf>,
    gpu: Option<PathBuf>,
}

impl Sensors {
    pub fn discover() -> io::Result<Self> {
        let mut cpu = None;
        let mut gpu = None;
        for chip in fs::read_dir("/sys/class/hwmon")?.flatten() {
            let name = fs::read_to_string(chip.path().join("name"))?;
            match name.trim() {
                "k10temp" => cpu = input(&chip.path()),
                "amdgpu" => gpu = input(&chip.path()),
                _ => {}
            }
        }
        if cpu.is_none() && gpu.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no k10temp or amdgpu hwmon chip found",
            ));
        }
        Ok(Self { cpu, gpu })
    }

    pub fn cpu(&self) -> Option<f32> {
        read_millidegrees(self.cpu.as_deref())
    }

    pub fn gpu(&self) -> Option<f32> {
        read_millidegrees(self.gpu.as_deref())
    }

    /// Hottest readable sensor, which is what the curve tracks.
    pub fn hottest(&self) -> Option<f32> {
        [self.cpu(), self.gpu()]
            .into_iter()
            .flatten()
            .reduce(f32::max)
    }
}

fn input(chip: &Path) -> Option<PathBuf> {
    fs::read_dir(chip)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            name.starts_with("temp") && name.ends_with("_input")
        })
}

fn read_millidegrees(path: Option<&Path>) -> Option<f32> {
    let raw = fs::read_to_string(path?).ok()?;
    raw.trim().parse::<f32>().ok().map(|milli| milli / 1000.0)
}
