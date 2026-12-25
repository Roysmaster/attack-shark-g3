# Changelog

## 0.2.0

### Added

- `hid-attack-shark` kernel module, which reports the mouse battery to UPower
  and desktop environments. It is optional and installs through DKMS.
- Redesigned desktop app: switches and number controls, a
  layout that adapts to narrow windows, and an About dialog.
- `make install`, an Arch package, a manual page, and bash, fish and zsh
  completions.
- Application icon and AppStream metadata.

### Changed

- The desktop app no longer offers lighting settings, because the G3 has no lights.
- The desktop app now requires libadwaita 1.5 or newer.

### Fixed

- A fully charged G3 no longer has its battery reports ignored.
- Invalid G3 battery states no longer replace the last valid reading.
- The active DPI selector only offers enabled stages.

## 0.1.0

- Initial release: `g3ctl`, the desktop app and the udev rule.
