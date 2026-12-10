//! Temperature sources for the fan curve.
//!
//! Each sensor is reported against its own thermal limit, so the curve is driven by
//! how close the hottest component is to throttling rather than by a raw temperature.
//! The limits are:
//!
//! * CPU package (k10temp `Tctl`): 100 °C, the Tjmax AMD specifies for the Ryzen AI 9
//!   HX 370. Under sustained all-core load this machine sits at exactly 100.000 °C,
//!   which is that limit being enforced.
//! * Integrated GPU (amdgpu `edge`): 100 °C, the same die and the same Tjmax.
//! * Discrete GPU: read from the card, see [`query_smi`].
//!
//! The kernel publishes no `crit` for either hwmon chip and the ACPI thermal trips
//! are placeholders (170/160 °C), so these are not discoverable at runtime.

use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const CPU_LIMIT_C: f32 = 100.0;
const IGPU_LIMIT_C: f32 = 100.0;

/// `nvidia-smi` can block while the card resumes, and a stuck poll must not wedge the
/// fan at its last setting.
const SMI_TIMEOUT: Duration = Duration::from_secs(3);

/// The discrete GPU is polled at most this often, so the daemon doesn't keep waking it
/// on every tick.
const NVIDIA_INTERVAL: Duration = Duration::from_secs(10);

/// One sensor's temperature and the limit it is measured against.
pub struct Reading {
    pub source: &'static str,
    pub temp: f32,
    pub limit: f32,
}

impl Reading {
    /// How close this component is to its thermal limit, where 1.0 is throttling.
    pub fn fraction(&self) -> f32 {
        self.temp / self.limit
    }
}

pub struct Sensors {
    cpu: Option<PathBuf>,
    gpu: Option<PathBuf>,
    nvidia_smi: Option<PathBuf>,
    nvidia: Option<(Instant, Option<(f32, f32)>)>,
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

    fn readings(&mut self) -> Vec<Reading> {
        let mut readings = Vec::new();
        if let Some(temp) = read_millidegrees(self.cpu.as_deref()) {
            readings.push(Reading {
                source: "cpu",
                temp,
                limit: CPU_LIMIT_C,
            });
        }
        if let Some(temp) = read_millidegrees(self.gpu.as_deref()) {
            readings.push(Reading {
                source: "igpu",
                temp,
                limit: IGPU_LIMIT_C,
            });
        }
        if let Some((temp, limit)) = self.nvidia() {
            readings.push(Reading {
                source: "dgpu",
                temp,
                limit,
            });
        }
        readings
    }

    /// The sensor closest to its limit, which is what the curve tracks.
    pub fn hottest(&mut self) -> Option<Reading> {
        self.readings()
            .into_iter()
            .max_by(|a, b| a.fraction().total_cmp(&b.fraction()))
    }

    fn nvidia(&mut self) -> Option<(f32, f32)> {
        if let Some((read_at, reading)) = self.nvidia {
            if read_at.elapsed() < NVIDIA_INTERVAL {
                return reading;
            }
        }
        let reading = self.nvidia_smi.as_deref().and_then(query_smi);
        self.nvidia = Some((Instant::now(), reading));
        reading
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

/// Current and target temperature for the discrete GPU.
///
/// The target is the card's `GPU Target Temperature Specification`, which is the
/// point its own thermal management throttles at. `--query-gpu` has no field for it,
/// so it comes out of `-q -d TEMPERATURE`.
fn query_smi(smi: &Path) -> Option<(f32, f32)> {
    let current = run(
        smi,
        &[
            "--query-gpu=temperature.gpu",
            "--format=csv,noheader,nounits",
        ],
    )?
    .trim()
    .parse()
    .ok()?;

    let spec = run(smi, &["-q", "-d", "TEMPERATURE"])?;
    let limit = spec
        .lines()
        .find(|line| line.contains("GPU Target Temperature Specification"))?
        .rsplit(':')
        .next()?
        .trim()
        .trim_end_matches(" C")
        .parse()
        .ok()?;

    Some((current, limit))
}

fn run(smi: &Path, args: &[&str]) -> Option<String> {
    let mut child = Command::new(smi)
        .args(args)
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
                return Some(out);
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
