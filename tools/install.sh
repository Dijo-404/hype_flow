#!/bin/sh
# Install the staged Rust application without changing compositor settings.
set -eu

project=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
prefix=${HYPE_FLOW_PREFIX:-"$HOME/.local"}
applications=${XDG_DATA_HOME:-"$HOME/.local/share"}/applications
icons=${XDG_DATA_HOME:-"$HOME/.local/share"}/icons/hicolor/scalable/apps
private_lib="$prefix/share/hype-flow/lib"
mkdir -p "$prefix/bin" "$private_lib" "$applications" "$icons"
test -x "$project/target/release/hype-flow"
test -x "$project/target/release/hype-flow-evaluate"
test -x "$project/target/release/hype-flow-recognizer"

if pkg-config --exists gtk4-layer-shell-0; then
    library_dir=$(pkg-config --variable=libdir gtk4-layer-shell-0)
    library_stage=$(mktemp "$private_lib/.layer-shell.XXXXXX")
    trap 'rm -f "$library_stage"' EXIT HUP INT TERM
    cp -L "$library_dir/libgtk4-layer-shell.so.0" "$library_stage"
    chmod 644 "$library_stage"
    mv -f "$library_stage" "$private_lib/libgtk4-layer-shell.so.0"
    trap - EXIT HUP INT TERM
fi
for name in hype-flow-recognizer hype-flow hype-flow-evaluate; do
    staged=$(mktemp "$prefix/bin/.$name.XXXXXX")
    trap 'rm -f "$staged"' EXIT HUP INT TERM
    install -m755 "$project/target/release/$name" "$staged"
    mv -f "$staged" "$prefix/bin/$name"
    trap - EXIT HUP INT TERM
done
install -m644 "$project/assets/logo.svg" "$icons/dev.hype.Flow.svg"
escaped=$(printf '%s' "$prefix/bin/hype-flow" | sed 's/[\\"`$]/\\&/g; s/\\/\\\\/g; s/%/%%/g')
desktop_stage=$(mktemp "$applications/.hype-flow.desktop.XXXXXX")
trap 'rm -f "$desktop_stage"' EXIT HUP INT TERM
cat >"$desktop_stage" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Hype Flow
Comment=Offline voice dictation for niri
Exec=/usr/bin/env "$escaped"
Icon=dev.hype.Flow
Terminal=false
Categories=AudioVideo;Audio;
StartupNotify=true
StartupWMClass=dev.hype.Flow
DESKTOP
chmod 644 "$desktop_stage"
mv -f "$desktop_stage" "$applications/dev.hype.Flow.desktop"
trap - EXIT HUP INT TERM
units=${XDG_DATA_HOME:-"$HOME/.local/share"}/systemd/user
mkdir -p "$units"
unit_stage=$(mktemp "$units/.HypeFlow.XXXXXX")
trap 'rm -f "$unit_stage"' EXIT HUP INT TERM
executable=$(readlink -f -- "$prefix/bin/hype-flow" | sed 's/[\\"]/\\&/g; s/%/%%/g; s/\$/$$/g')
cat >"$unit_stage" <<UNIT
[Unit]
Description=HypeFlow
Documentation=https://github.com/Dijo-404/hype_flow
PartOf=graphical-session.target
ConditionEnvironment=WAYLAND_DISPLAY
StartLimitIntervalSec=60
StartLimitBurst=3

[Service]
Type=dbus
BusName=dev.hype.Flow
Environment=HYPE_FLOW_SERVICE=1
ExecStart="$executable" --background
Restart=on-failure
RestartSec=2
# A config error or missing display exits with 1; trying again cannot help.
RestartPreventExitStatus=1
# The app reports a killed recognizer and reloads it.
OOMPolicy=continue
TimeoutStopSec=10
# The app stops its own helpers. wl-copy must outlive it to keep the clipboard.
KillMode=process
UNIT
chmod 644 "$unit_stage"
mv -f "$unit_stage" "$units/HypeFlow.service"
trap - EXIT HUP INT TERM
systemctl --user daemon-reload 2>/dev/null || true
printf 'Installed %s\n' "$prefix/bin/hype-flow"
