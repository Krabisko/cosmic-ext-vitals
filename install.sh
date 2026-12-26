#!/usr/bin/env bash
# Build and install for the current user. `./install.sh --remove` takes it away again.
set -euo pipefail
cd "$(dirname "$0")"

id=com.krabisko.CosmicExtHealthchecker
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
units="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
binaries=(cosmic-ext-healthchecker cosmic-ext-healthchecker-applet cosmic-ext-healthcheckerd)
files=(
    "$id.desktop:$data/applications/$id.desktop"
    "$id.Applet.desktop:$data/applications/$id.Applet.desktop"
    "$id.Daemon.service:$data/dbus-1/services/$id.Daemon.service"
    "cosmic-ext-healthcheckerd.service:$units/cosmic-ext-healthcheckerd.service"
    "$id-symbolic.svg:$data/icons/hicolor/symbolic/apps/$id-symbolic.svg"
)

if [[ "${1:-}" == --remove ]]; then
    systemctl --user disable --now cosmic-ext-healthcheckerd.service || true
    for name in "${binaries[@]}"; do rm -f "$bin/$name"; done
    for entry in "${files[@]}"; do rm -f "${entry#*:}"; done
    systemctl --user daemon-reload
    echo "Removed. Saved state stays in ${XDG_STATE_HOME:-$HOME/.local/state}/cosmic-ext-healthchecker."
    echo "Remove the applet from the panel in Settings if it is still listed."
    exit
fi

cargo build --release --locked
for name in "${binaries[@]}"; do install -Dm755 "target/release/$name" "$bin/$name"; done
for entry in "${files[@]}"; do
    target="${entry#*:}"
    mkdir -p "$(dirname "$target")"
    sed "s|@BIN@|$bin|g" "packaging/${entry%%:*}" > "$target"
done
systemctl --user daemon-reload
systemctl --user enable cosmic-ext-healthcheckerd.service
systemctl --user restart cosmic-ext-healthcheckerd.service
echo "Installed. Add the applet under Settings, Desktop, Panel, Applets."
