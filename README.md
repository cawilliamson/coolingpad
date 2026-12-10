# coolingpad

Fan control for the **llano V12 Ultra** laptop cooling pad (`374a:b101`, "HOLTEK
USB-HID AP") on Linux, without the vendor's Windows-only Myth.Cool app.

It runs a fan curve driven by the machine's own temperature sensors — the CPU package,
the integrated GPU, and a discrete NVIDIA card — and takes software control of the
pad's fan. There is no config file and no dependency beyond `rustc`: the curve and its
smoothing live in `src/daemon.rs`.

## Requirements

- Linux with hidraw, and read/write access to the pad's `/dev/hidraw*` node (see
  [Access](#access))
- Rust 1.85 or newer to build
- optionally `nvidia-smi`, for a discrete GPU's temperature

## Usage

```bash
cargo build --release
./target/release/coolingpad              # run the fan curve
./target/release/coolingpad --dry-run    # log the curve without touching the pad
./target/release/coolingpad status       # read the pad, no writes
```

The daemon drives the fan from whichever component is closest to its thermal limit,
not from a raw temperature: each sensor is normalised against the point the silicon
throttles at, and the curve maps that fraction to fan speed. Full speed is only
reached at the limit itself, so a package sitting at 95 % of its limit gets 85 % fan
rather than everything.

| component | limit | source |
| --- | --- | --- |
| CPU package (`k10temp` `Tctl`) | 100 °C | Tjmax AMD specifies for the Ryzen AI 9 HX 370 |
| Integrated GPU (`amdgpu` `edge`) | 100 °C | same die, same Tjmax |
| Discrete GPU | queried | the card's `GPU Target Temperature Specification` (87 °C here) |

Neither hwmon chip publishes a `crit` and the ACPI thermal trips are placeholders
(170/160 °C), so the first two are constants; only the discrete card is asked.

The fan is capped at a **1200 rpm comfort ceiling** — roughly the point the pad stops
being unobtrusive — and only breaches it for components the pad can actually cool. The
pad sits under the machine and moves very little air through the CPU heatsink
(measured: the package holds about 98 °C with the pad switched off), so CPU heat never
lifts the fan off that ceiling, however hot the package gets. The integrated and
discrete GPUs may take it past 1200 rpm once they are within 5 % of the temperature
they throttle at, ramping to 2800 rpm at the limit itself. Because the load is smoothed
first, that breach needs a sustained approach rather than a spike. Three things keep it from reacting to noise: the load is smoothed with
a 45 s time constant rising and 20 s falling, the resulting target is slew-limited to
100 rpm/s, and falls smaller than 200 rpm are ignored. A one-second spike moves the
fan by a couple of hundred rpm at most.

The discrete GPU is polled through `nvidia-smi` at most every 10 s, since the call
wakes the card. The daemon takes software control of the pad and hands it back on
SIGINT/SIGTERM, so stopping it returns the pad to its roller.

`contrib/coolingpad.service` is a systemd unit. The author deploys it from a NixOS
config that adds a `/dev/coolingpad` symlink and a `BindsTo=dev-coolingpad.device`
so the unit follows the pad across plug and unplug; the plain unit here does not.

`status` prints an estimated rpm. The estimate comes from a measured fit: 12 % is
600 rpm and 100 % is 2800 rpm on this pad, i.e. `rpm = 25 * percent + 300`. Upstream's
50 % -> 1550 rpm sits on the same line. Unverified between those points, and the
300 rpm offset means 0 % still turns the fan.

## Access

Upstream udev's generic `KERNEL=="hidraw*"` rule already applies `MODE=0660`,
`GROUP=plugdev` and `TAG+="uaccess"`, so the logged-in user gets an ACL. If the node
is root-only on your system, add a rule for `idVendor 374a` / `idProduct b101` and
re-plug.

## Protocol

One vendor-defined HID interface (usage page `0xFF00`), no report IDs: 64-byte
input, 64-byte output and 8-byte feature reports. Only the feature report carries
traffic; the interrupt endpoints stay idle. Every 8-byte report sums to `0xFF`, so
byte 7 is the bitwise NOT of bytes 0-6. The kernel strips the leading report-ID byte
for a device without report IDs, so the ioctl buffer is 9 bytes with a zero prefix.

| Direction | Bytes | Meaning |
| --- | --- | --- |
| SET_FEATURE | `ctl speed on_off light 04 00 ff cks` | Set state |
| SET_FEATURE | `80 00 00 00 00 00 00 7f` | Request status; a GET_FEATURE then returns it |
| GET_FEATURE | `st speed on_off light 04 00 ff cks` | Status |
| SET_FEATURE | `81 00 00 00 00 00 00 7e` | Request version; the answer arrives on interrupt IN |

Write byte 0 is `fan_mode_control`: `0` leaves the speed to the pad's own roller and
ignores byte 1, `1` makes byte 1 the fan speed in percent. Byte 2 is `on_off`, byte 3
is `light_mode | light_off << 7`, and bytes 4-6 are the remaining lighting
parameters.

Status byte 0 is a reply opcode, `0x88` while the pad is in charge and `0x80` while
software is; it stays at `0x80` until the roller is next used, so it is not a
reliable indicator on its own.

Protocol worked out by [stiege/llano-v12-linux](https://github.com/stiege/llano-v12-linux)
from a USB capture of the vendor app plus a disassembly of its `SetLapFanParam`
builder. This crate is an independent reimplementation.

## Caveats

Tested against one pad, on one machine, reporting version `V1626154887`. The percent
to rpm fit is measured at two points and interpolated, the thermal limits in
`src/sensors.rs` are per-part constants, and the lighting bytes are only partly
decoded — nothing here sets them.
