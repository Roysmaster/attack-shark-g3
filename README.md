# attack-shark-g3 — native Linux driver for the Attack Shark G3

`g3ctl` configures the Attack Shark G3 gaming mouse on Linux, with no Wine and no
vendor software. It is written in Rust and talks to the mouse directly through
`/dev/hidraw`. The Rust GTK desktop app uses the same driver and appears in the
application menu as **Attack Shark G3**.

[Download the x86-64 AppImage](https://github.com/Roysmaster/attack-shark-g3/releases/latest/download/Attack_Shark_G3-x86_64.AppImage) · [Installation instructions](#install)

## Screenshots

Select a screenshot to view it at full size.

<p align="center">
  <a href="docs/screenshots/performance.png"><img width="48%" src="docs/screenshots/performance.png" alt="Performance tab with six DPI stages, sensor switches and polling rate"></a>
  <a href="docs/screenshots/buttons.png"><img width="48%" src="docs/screenshots/buttons.png" alt="Buttons tab with assignments, debounce, remapping and the macro editor"></a>
</p>
<p align="center">
  <a href="docs/screenshots/profiles.png"><img width="48%" src="docs/screenshots/profiles.png" alt="Profiles tab with onboard profile selection and backup controls"></a>
  <a href="docs/screenshots/power.png"><img width="48%" src="docs/screenshots/power.png" alt="Power tab with sleep timers and battery level"></a>
</p>

## How it fits together

| Part | Role |
|---|---|
| Linux HID core | Movement, clicks and the wheel. These work without this project. |
| `g3ctl` | Reads and changes the settings stored in the mouse. |
| `g3-settings` | Desktop app built on `g3ctl`. |
| udev rule | Lets the logged-in user configure the mouse without root. |
| `hid-attack-shark` | Optional kernel module that reports the battery to the desktop. |

Settings are handled outside the kernel on purpose: a bug there cannot crash the
system, and no module is needed to change DPI or buttons.

## Supported devices

| USB ID | Device | Status |
|---|---|---|
| `1d57:fa60` | 2.4 GHz receiver | Tested with the G3 |
| `1d57:fa61` | Wired, X3 family | Expected to work, not confirmed |
| `1d57:fa55` | Wired, X11 family | Expected to work, not confirmed |

The G3 has no lights of its own. The lights on its charging station are changed
with the station's button. `g3ctl lighting` and `g3ctl dpi --color` exist for
related mice that share the protocol and have no visible effect on the G3.

## Features

| Feature | Command |
|---|---|
| DPI stages (1–8, 50–26000 in steps of 50), active stage | `g3ctl dpi` |
| Polling rate 125 / 250 / 500 / 1000 Hz | `g3ctl polling` |
| Lift-off distance, ripple control, angle snapping, motion sync | `g3ctl sensor` |
| Sleep and deep-sleep timers | `g3ctl power` |
| Button debounce | `g3ctl debounce` |
| Button remapping: mouse buttons, DPI, media keys, keyboard shortcuts, profiles | `g3ctl button` |
| Onboard macros (scripted or typed text; once/N times, toggle, hold) | `g3ctl macro` |
| Onboard profiles 1–5 | `g3ctl profile` |
| Battery level | `g3ctl battery` |
| Live events (DPI button, profile change, battery) | `g3ctl monitor` |
| Backup and restore | `g3ctl backup`, `g3ctl restore` |

## Install

### AppImage

The [latest AppImage](https://github.com/Roysmaster/attack-shark-g3/releases/latest/download/Attack_Shark_G3-x86_64.AppImage) includes the desktop app, CLI and udev rule. It uses the host's
GTK 4.10+ and libadwaita 1.5+ libraries. On x86-64 Linux, run these commands from
the download folder.

```sh
chmod +x Attack_Shark_G3-x86_64.AppImage
./Attack_Shark_G3-x86_64.AppImage --install-udev  # once, then reconnect the mouse or receiver
./Attack_Shark_G3-x86_64.AppImage                 # open the desktop app
./Attack_Shark_G3-x86_64.AppImage --cli --help
```

To build the AppImage from source, install Rust, GTK 4.10+ and libadwaita 1.5+
development files, pkg-config, `appstreamcli` and `appimagetool` on your PATH. Run
`./appimage/build.sh` from the repository root. It builds both programs and writes the AppImage to `target/`
or `$CARGO_TARGET_DIR`. For an offline build with cached dependencies, pass
`--no-appstream --runtime-file /path/to/runtime-x86_64` to the script.
Validate the bundled metadata offline with `appstreamcli validate --no-net ui/*.metainfo.xml`.

### Arch Linux and CachyOS

```sh
cd packaging/arch
makepkg -si
```

This builds two packages: `attack-shark-g3` (the CLI, desktop app and udev rule)
and `attack-shark-g3-dkms` (the kernel module).

### Other distributions

Install Rust 1.92+, GTK 4.10+ and libadwaita 1.5+ development files, and
pkg-config. Then:

```sh
make                 # as your normal user; add UI=0 to skip the desktop app
sudo make install    # to /usr/local; add UI=0 here too if you used it above
sudo udevadm control --reload
# Unplug and reconnect the receiver or USB cable.
```

`sudo make uninstall` removes the installed files.

### Kernel module (optional)

`hid-attack-shark` shows the mouse battery in your desktop's power settings.
Everything else works without it. You need DKMS and your kernel's headers. The
Arch package installs the module for you. On other distributions:

```sh
sudo make install-dkms
sudo dkms install hid-attack-shark/0.2.0
sudo modprobe hid-attack-shark
upower -d            # the mouse appears once it sends a battery report
```

UPower may list the mouse as a keyboard. The receiver also has a keyboard
interface, for shortcuts and macros, and UPower gives that priority. The battery
level is not affected.

The module loads automatically when the mouse is connected. With Secure Boot
enabled, DKMS must sign it with a key that your firmware trusts.

To remove it, run `sudo modprobe -r hid-attack-shark`, then
`sudo dkms remove hid-attack-shark/0.2.0 --all`.

## Desktop app

Open **Attack Shark G3** from the application menu. If the mouse is asleep,
move it and click the refresh button.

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
g3ctl polling 1000
g3ctl sensor --lod 1 --motion-sync on --angle-snap off --ripple off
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

## Development

```sh
make check           # formatting, lints and tests
xvfb-run -a cargo test --locked --features ui --bin g3-settings -- --ignored
make module          # build the kernel module for the running kernel
```

`kernel/selftest/uhid-battery.c` emulates the mouse to test the module. Run it as
root in a virtual machine with `uhid` and `hid-attack-shark` loaded.

The mouse protocol is described in [docs/PROTOCOL.md](docs/PROTOCOL.md).

## License

MIT; see [LICENSE](LICENSE). The kernel module is dual-licensed, GPL-2.0 or MIT.

This is a community project and is not affiliated with Attack Shark.

## Credits

This driver builds on community reverse-engineering of the Attack Shark
protocol, especially:

- [int3rrobang/attack-shark-x3-driver](https://github.com/int3rrobang/attack-shark-x3-driver)
- [AlternativeLua/attack-shark-x3-driver](https://github.com/AlternativeLua/attack-shark-x3-driver)
- [blak0p/attack-shark-linux](https://github.com/blak0p/attack-shark-linux)
- [HarukaYamamoto0/attack-shark-x11-driver](https://github.com/HarukaYamamoto0/attack-shark-x11-driver)
