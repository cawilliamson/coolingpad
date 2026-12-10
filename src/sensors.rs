//! Temperature sources for the fan curve.
//!
//! The CPU and integrated GPU come from hwmon. A discrete NVIDIA GPU has no hwmon
//! node, so it is read with `nvidia-smi`, which is rate-limited: the call wakes the
//! card, and the curve's own smoothing is far slower than that interval anyway.

use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// `nvidia-smi` can block while the card resumes, and a stuck poll must not wedge the
/// fan at its last setting.
const SMI_TIMEOUT: Duration = Duration::from_secs(3);

/// The discrete GPU is polled at most this often, so the daemon doesn't keep waking it
/// on every tick.
const NVIDIA_INTERVAL: Duration = Duration::from_secs(10);

pub struct Sensors {
    cpu: Option<PathBuf>,
    gpu: Option<PathBuf>,
    nvidia_smi: Option<PathBuf>,
    nvidia: Option<(Instant, Option<f32>)>,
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
        let nvidia_smi = nvidia_smi_path();
        if cpu.is_none() && gpu.is_none() && nvidia_smi.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no k10temp, amdgpu or nvidia-smi temperature source found",
            ));
        }
        Ok(Self {
            cpu,
            gpu,
            nvidia_smi,
            nvidia: None,
        })
    }

    pub fn cpu(&self) -> Option<f32> {
        read_millidegrees(self.cpu.as_deref())
    }

    pub fn gpu(&self) -> Option<f32> {
        read_millidegrees(self.gpu.as_deref())
    }

    pub fn nvidia(&mut self) -> Option<f32> {
        if let Some((read_at, reading)) = self.nvidia {
            if read_at.elapsed() < NVIDIA_INTERVAL {
                return reading;
            }
        }
        let reading = self
            .nvidia_smi
            .as_deref()
            .and_then(|smi| query_smi(smi));
        self.nvidia = Some((Instant::now(), reading));
        reading
    }

    /// Hottest readable sensor, which is what the curve tracks.
    pub fn hottest(&mut self) -> Option<f32> {
        let nvidia = self.nvidia();
        [self.cpu(), self.gpu(), nvidia]
            .into_iter()
            .flatten()
            .reduce(f32::max)
    }
}

fn nvidia_smi_path() -> Option<PathBuf> {
    if let Some(configured) = env::var_os("COOLINGPAD_NVIDIA_SMI") {
        return Some(PathBuf::from(configured));
    }
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join("nvidia-smi"))
        .find(|candidate| candidate.is_file())
}

fn query_smi(smi: &Path) -> Option<f32> {
    let mut child = Command::new(smi)
        .args([
            "--query-gpu=temperature.gpu",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;

    let deadline = Instant::now() + SMI_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return out.lines().next()?.trim().parse().ok();
            }
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn input(chip: &Path) -> Option<PathBuf> {
    fs::read_dir(chip)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            let name = path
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
