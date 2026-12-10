//! hidraw access to the pad's vendor-defined feature reports.
//!
//! The device exposes one vendor-defined HID interface (usage page 0xFF00) with no
//! report IDs: 64-byte input, 64-byte output and 8-byte feature reports. Only the
//! feature report is used; the interrupt endpoints stay idle.
//!
//! Every 8-byte report sums to 0xFF, so byte 7 is the bitwise NOT of bytes 0-6.
//! The kernel strips the leading report-ID byte for a device without report IDs,
//! so the ioctl buffer is 9 bytes with a zero prefix.

use std::ffi::{c_int, c_ulong};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

const VID_PID: &str = "0000374A:0000B101";
const REPORT_LEN: usize = 8;
const BUF_LEN: usize = REPORT_LEN + 1;
const SETTLE: Duration = Duration::from_millis(20);

/// Byte 0 of a status *reply* is an opcode, not the control mode.
const STATUS_PAD: u8 = 0x88;
const STATUS_SOFTWARE: u8 = 0x80;
/// Byte 0 of a *write* is `fan_mode_control`: 0 leaves speed to the pad's roller.
const CTL_PAD: u8 = 0x00;
const CTL_SOFTWARE: u8 = 0x01;
const REQUEST_STATUS: u8 = 0x80;

const HIDIOCSFEATURE: c_ulong = iowr(b'H', 0x06, BUF_LEN);
const HIDIOCGFEATURE: c_ulong = iowr(b'H', 0x07, BUF_LEN);

const _IOC_WRITE: c_ulong = 1;
const _IOC_READ: c_ulong = 2;

const fn iowr(kind: u8, nr: u8, size: usize) -> c_ulong {
    ((_IOC_READ | _IOC_WRITE) << 30)
        | ((size as c_ulong) << 16)
        | ((kind as c_ulong) << 8)
        | nr as c_ulong
}

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

#[derive(Debug, Clone, Copy)]
pub struct Status {
    pub ctl: u8,
    pub speed: u8,
    pub on_off: u8,
    pub light: u8,
    pub raw: [u8; REPORT_LEN],
}

impl Status {
    pub fn under_software(&self) -> bool {
        self.ctl == STATUS_SOFTWARE
    }

    pub fn controller(&self) -> &'static str {
        if self.under_software() {
            "software"
        } else {
            "pad"
        }
    }
}

pub struct Pad {
    fd: OwnedFd,
}

impl Pad {
    pub fn open() -> io::Result<Self> {
        let path = find_hidraw()?;
        let file = fs::OpenOptions::new().read(true).write(true).open(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                io::Error::new(
                    e.kind(),
                    format!(
                        "{}: permission denied (needs a uaccess/plugdev ACL on the hidraw node)",
                        path.display()
                    ),
                )
            } else {
                io::Error::new(e.kind(), format!("{}: {e}", path.display()))
            }
        })?;
        Ok(Self {
            fd: OwnedFd::from(file),
        })
    }

    fn set_feature(&self, report: &[u8; REPORT_LEN]) -> io::Result<()> {
        let mut buf = [0u8; BUF_LEN];
        buf[1..].copy_from_slice(report);
        // SAFETY: buf is a live 9-byte buffer and the request encodes its length.
        let rc = unsafe { ioctl(self.fd.as_raw_fd(), HIDIOCSFEATURE, buf.as_mut_ptr()) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn get_feature(&self) -> io::Result<[u8; REPORT_LEN]> {
        let mut buf = [0u8; BUF_LEN];
        // SAFETY: buf is a live 9-byte buffer and the request encodes its length.
        let rc = unsafe { ioctl(self.fd.as_raw_fd(), HIDIOCGFEATURE, buf.as_mut_ptr()) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut report = [0u8; REPORT_LEN];
        report.copy_from_slice(&buf[1..]);
        Ok(report)
    }

    pub fn status(&self) -> io::Result<Status> {
        self.set_feature(&command([REQUEST_STATUS, 0, 0, 0, 0, 0, 0]))?;
        sleep(SETTLE);
        let raw = self.get_feature()?;
        if !matches!(raw[0], STATUS_PAD | STATUS_SOFTWARE)
            || raw.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0xFF
        {
            return Err(io::Error::other(format!(
                "unexpected status report: {}",
                hex(&raw)
            )));
        }
        Ok(Status {
            ctl: raw[0],
            speed: raw[1],
            on_off: raw[2],
            light: raw[3],
            raw,
        })
    }

    /// Write a new state, preserving the on/off flag and lighting of the current one.
    pub fn set_state(&self, ctl: u8, speed: u8) -> io::Result<Status> {
        let cur = self.status()?;
        self.set_feature(&command([
            ctl, speed, cur.on_off, cur.light, cur.raw[4], cur.raw[5], cur.raw[6],
        ]))?;
        self.status()
    }

    pub fn set_speed(&self, percent: u8) -> io::Result<Status> {
        self.set_state(CTL_SOFTWARE, percent)
    }

    pub fn release(&self) -> io::Result<Status> {
        let cur = self.status()?;
        self.set_state(CTL_PAD, cur.speed)
    }
}

fn command(body: [u8; REPORT_LEN - 1]) -> [u8; REPORT_LEN] {
    let checksum = body.iter().fold(0xFFu8, |acc, b| acc.wrapping_sub(*b));
    let mut report = [0u8; REPORT_LEN];
    report[..REPORT_LEN - 1].copy_from_slice(&body);
    report[REPORT_LEN - 1] = checksum;
    report
}

pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn find_hidraw() -> io::Result<PathBuf> {
    let entries = fs::read_dir("/sys/class/hidraw")?;
    for entry in entries.flatten() {
        let uevent = entry.path().join("device/uevent");
        if fs::read_to_string(&uevent).is_ok_and(|s| s.contains(VID_PID)) {
            return Ok(PathBuf::from("/dev").join(entry.file_name()));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("cooling pad {VID_PID} not found"),
    ))
}

const _: () = {
    assert!(HIDIOCSFEATURE == 0xC0094806);
    assert!(HIDIOCGFEATURE == 0xC0094807);
};
