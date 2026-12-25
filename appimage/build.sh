#!/bin/sh
set -eu

cd -- "$(dirname -- "$0")/.."
id=io.github.attackshark.G3Settings
target=${CARGO_TARGET_DIR:-target}
arch=$(uname -m)
output="$target/Attack_Shark_G3-$arch.AppImage"

cargo build --locked --release --features ui --bins --target-dir "$target"

work=$(mktemp -d "$target/appimage.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
appdir="$work/AppDir"
icon="usr/share/icons/hicolor/128x128/apps/$id.png"
desktop="usr/share/applications/$id.desktop"

install -Dm755 appimage/AppRun "$appdir/AppRun"
install -Dm755 "$target/release/g3ctl" "$appdir/usr/bin/g3ctl"
install -Dm755 "$target/release/g3-settings" "$appdir/usr/bin/g3-settings"
install -Dm644 udev/70-attack-shark-g3.rules "$appdir/usr/lib/udev/rules.d/70-attack-shark-g3.rules"
install -Dm644 "appimage/$id.png" "$appdir/$icon"

install -Dm644 "ui/$id.desktop" "$appdir/$desktop"
# appimagetool discovers and validates metadata under the legacy filename.
install -Dm644 "ui/$id.metainfo.xml" "$appdir/usr/share/metainfo/$id.appdata.xml"
ln -s "$desktop" "$appdir/$id.desktop"
ln -s "$icon" "$appdir/$id.png"
ln -s "$id.png" "$appdir/.DirIcon"

ARCH="$arch" appimagetool "$@" "$appdir" "$work/output.AppImage"
mv -- "$work/output.AppImage" "$output"
printf 'Built %s\n' "$output"
