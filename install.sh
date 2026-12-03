#!/usr/bin/env bash
# Compila i instal·la Meeting Alert per a l'usuari actual (sense sudo).
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release

install -Dm755 target/release/meeting-alert "$HOME/.local/bin/meeting-alert"
install -Dm644 data/net.portic.MeetingAlert.desktop \
    "$HOME/.local/share/applications/net.portic.MeetingAlert.desktop"
# Arrencada automàtica en iniciar la sessió
install -Dm644 data/net.portic.MeetingAlert.desktop \
    "$HOME/.config/autostart/net.portic.MeetingAlert.desktop"
sed -i "s|^Exec=.*|Exec=$HOME/.local/bin/meeting-alert|" \
    "$HOME/.local/share/applications/net.portic.MeetingAlert.desktop" \
    "$HOME/.config/autostart/net.portic.MeetingAlert.desktop"

if ! gnome-extensions info ubuntu-appindicators@ubuntu.com 2>/dev/null | grep -qiE "(State|Estat): *(ACTIVE|ENABLED)"; then
    echo "Avís: activa l'extensió «Ubuntu AppIndicators» per veure la icona a la barra superior:"
    echo "  gnome-extensions enable ubuntu-appindicators@ubuntu.com"
fi

echo "Instal·lat. Executa-ho ara amb: meeting-alert &"
