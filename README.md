# attack-shark-g3 — native Linux driver for the Attack Shark G3

`g3ctl` configures the Attack Shark G3 gaming mouse on Linux, with no Wine and no
vendor software. It is written in Rust and talks to the mouse directly through
`/dev/hidraw`. The Rust GTK desktop app uses the same driver and appears in the
application menu as **Attack Shark G3**.

The kernel's generic HID driver already handles movement, clicks and the wheel.
Everything the Windows app does is configuration stored in the mouse itself, and
this tool handles that part.

## Features

| Feature | Command |
|---|---|
| DPI stages (1–8, 50–26000 in steps of 50), active stage, stage colours | `g3ctl dpi` |
| Polling rate 125 / 250 / 500 / 1000 Hz | `g3ctl polling` |
| Lift-off distance, ripple control, angle snapping, motion sync | `g3ctl sensor` |
| Lighting mode, colour and speed | `g3ctl lighting` |
| Sleep and deep-sleep timers | `g3ctl power` |
| Button debounce | `g3ctl debounce` |
| Button remapping: mouse buttons, DPI, media keys, keyboard shortcuts, profiles | `g3ctl button` |
| Onboard macros (scripted or typed text; once/N times, toggle, hold) | `g3ctl macro` |
| Onboard profiles 1–5 | `g3ctl profile` |
| Battery level | `g3ctl battery` |
| Live events (DPI button, profile change, battery) | `g3ctl monitor` |
| Backup and restore | `g3ctl backup`, `g3ctl restore` |

## Install

```sh
# Build and install the driver for your user.
cargo build --release --locked
install -Dm755 target/release/g3ctl "$HOME/.local/bin/g3ctl"

# Build and install the optional desktop app. It requires GTK 4.10+ and pkg-config.
# On CachyOS or Arch, install the gtk4 and pkgconf packages.
cargo build --release --locked --features ui --bin g3-settings
install -Dm755 target/release/g3-settings "$HOME/.local/bin/g3-settings"
install -d "${XDG_DATA_HOME:-$HOME/.local/share}/applications"
sed "s|^Exec=g3-settings$|Exec=\"$HOME/.local/bin/g3-settings\"|" \
  ui/io.github.attackshark.G3Settings.desktop \
  > "${XDG_DATA_HOME:-$HOME/.local/share}/applications/io.github.attackshark.G3Settings.desktop"

# Grant the active desktop user access to the configuration interface.
sudo install -Dm644 udev/70-attack-shark-g3.rules /etc/udev/rules.d/70-attack-shark-g3.rules
sudo udevadm control --reload
# Unplug and reconnect the receiver or USB cable.
```

Open **Attack Shark G3** from the application menu. If the mouse is asleep,
move it and click **Refresh**. To use the CLI, put `$HOME/.local/bin` on your
`PATH` or call `~/.local/bin/g3ctl` directly.

The desktop app displays the battery as a charge icon and a percentage. If
reports stop arriving, it labels the previous reading **last seen** after 30
seconds. You can also run `g3ctl battery` to wait for the next report.

Press the physical DPI button to see the selected DPI in a temporary desktop
notification. After you launch the app, notifications continue when you close
its window. To stop the app, choose **Quit** from its menu or press **Ctrl+Q**.

## Usage

```sh
g3ctl info                                   # everything about the active profile
g3ctl dpi --stages 400,800,1600,3200 --active 2
g3ctl dpi --color 1=ff0000 --color 2=00ff00
g3ctl polling 1000
g3ctl sensor --lod 1 --motion-sync on --angle-snap off --ripple off
g3ctl lighting --mode breathing --color 00aaff --speed 3
g3ctl power --sleep 2 --deep-sleep 10
g3ctl debounce 8

g3ctl button list
g3ctl button actions                         # every assignable action
g3ctl button set forward key:ctrl+c
g3ctl button set back play-pause
g3ctl button set dpi dpi-cycle

g3ctl macro forward --text "gg wp"
g3ctl macro back --script "down:lctrl tap:c up:lctrl" 
g3ctl macro back --script "tap:1 wait:500 tap:2" --mode hold

g3ctl profile show
g3ctl profile switch 2
g3ctl battery
g3ctl monitor
```

Global flags:

- `--dry-run` prints the exact bytes instead of sending them.
- `--verify` reads the setting back after the firmware has settled.
- `-v` logs every HID transaction.
- `--device /dev/hidrawN` chooses a device when more than one is connected.
- `--button-layout legacy` selects the earlier X3-family button slot order.
  The default uses the G3 slot order. The raw `slotN` syntax is zero-based.

Lighting modes are `off`, `static`, `breathing`, `neon`, `color-breathing`,
`static-dpi` and `breathing-dpi`.

Macro script tokens are `down:KEY[:ms]`, `up:KEY[:ms]`, `tap:KEY[:ms]` and
`wait:ms`. KEY can be one of:

- a–z, 0–9, f1–f12
- enter, esc, space, tab, backspace, arrows, home/end/pageup/pagedown, insert/delete
- lctrl, lshift, lalt, lsuper (and the r- versions)
- mouse-left, mouse-right, mouse-middle, mouse-back, mouse-forward

## Safety design

The mouse's configuration protocol was reverse-engineered; it is not documented.
`g3ctl` handles it conservatively:

- Each change starts with a fresh read of the current settings. The reports are
  checked by ID, length and checksum, only the field you asked for is changed, and
  every other byte (including ones nobody understands yet) is written back
  unchanged.
- If a checksum does not match, the tool refuses to write, because a mismatch
  means the mouse speaks a different protocol dialect.
- Before a command writes profile settings, the readable reports for the active
  profile are saved to `~/.local/share/attack-shark-g3/backups/`.
  `g3ctl restore <file>` restores DPI, preferences, polling and button bindings.
  Onboard macro recordings themselves are outside the backup format.
- Reads and writes always target the **active** profile. On this firmware a read
  aimed at another profile loads that profile, so to edit profile 3, run
  `g3ctl profile switch 3` first.
- Writes are spaced out so the firmware has time to save them.
- Remapping the scroll wheel is blocked unless you pass `--allow-wheel`, because
  it can make an action repeat until the mouse is replugged.

While a read is in progress, the 2.4 GHz receiver pauses pointer movement for
about half a second. That pause is normal. If reads fail, the mouse is probably
asleep: move it and try again.

## Protocol

The G3's receiver (`1d57:fa60`) is shared by several Attack Shark mice (X3, X6,
R1, X11, ...). The G3 uses the "X3/M600" dialect:

- **Transport.** Feature reports on interface 2. A read is armed by sending
  `a0 RR LL 00 PP 00 00 00`, then waiting until feature report `0xa0` returns
  `a0 01`, then reading report `RR`.
- **Reports.**

  | Report | Contents |
  |---|---|
  | `0x04` | DPI and sensor |
  | `0x05` | Lighting, sleep and debounce |
  | `0x06` | Polling rate |
  | `0x08` | Button table |
  | `0x09` | Macro pages |
  | `0x0c` | Profile metadata |
  | `0x0b` | Version |
  | `0x03` | Input events: battery, DPI stage, profile, write acknowledgements |
- **Checksums.** Reports 0x04, 0x05 and 0x08 end with a big-endian 16-bit sum of
  their payload. Report 0x06 and the profile report use complement bytes.

`src/protocol.rs` has the full byte layouts, and its unit tests use packets
captured from real hardware.

## Credits

This driver builds on community reverse-engineering of the Attack Shark
protocol, especially:

- [int3rrobang/attack-shark-x3-driver](https://github.com/int3rrobang/attack-shark-x3-driver)
- [AlternativeLua/attack-shark-x3-driver](https://github.com/AlternativeLua/attack-shark-x3-driver)
- [blak0p/attack-shark-linux](https://github.com/blak0p/attack-shark-linux)
- [HarukaYamamoto0/attack-shark-x11-driver](https://github.com/HarukaYamamoto0/attack-shark-x11-driver)
