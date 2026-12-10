# coolingpad

Fan control for the llano V12 Ultra cooling pad (`374a:b101`, "HOLTEK USB-HID AP")
from Linux, without the vendor's Windows-only Myth.Cool app. No dependencies
beyond `rustc` and read/write access to the pad's `/dev/hidraw*` node.

```bash
cargo build --release
./target/release/coolingpad              # run the fan curve
./target/release/coolingpad --dry-run    # log the curve without touching the pad
./target/release/coolingpad status       # read the pad, no writes
```

The daemon drives the fan from the hottest of the `k10temp` (CPU) and `amdgpu` (GPU)
hwmon sensors, plus `nvidia-smi` for a discrete card (no hwmon node; polled at most
every 10 s so it doesn't keep waking the GPU). The curve is in `src/daemon.rs`. The curve runs from 100 rpm at 55 °C
to 2800 rpm at 95 °C, weighted towards quiet. Three things keep it from reacting to
noise: the temperature is smoothed with a 45 s time constant rising and 20 s falling,
the resulting target is slew-limited to 100 rpm/s, and falls smaller than 200 rpm are
ignored. A one-second spike moves the fan by a couple of hundred rpm at most. It takes
software control of the pad and hands it back on SIGINT/SIGTERM, so stopping it returns
the pad to its roller.

On NixOS this is deployed by the `coolingpad` aspect in `~/.dotfiles`: a udev rule
creates a stable `/dev/coolingpad` symlink and wants `coolingpad.service` when the pad
appears, and the unit's `BindsTo=dev-coolingpad.device` stops it when the pad goes
away. The source is pinned there with `tack` (`tack update coolingpad` after
committing here). `contrib/coolingpad.service` is the plain systemd-unit equivalent
for anything else.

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
|---|---|---|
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
