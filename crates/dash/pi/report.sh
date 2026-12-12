#!/bin/bash
# About 20 seconds after the dash starts, writes dash-report.txt in the
# dash-setup folder on the boot drive, so it can be read on Windows: touch
# screen, display, CAN, Wi-Fi address, SSH. Written only when it changed,
# so most starts leave the boot drive alone.
set -u
# Wi-Fi set up from setup.txt: make sure the radio is on now that the
# Wi-Fi chip and NetworkManager are up (Pi OS keeps it off until told,
# and the early boot step can run before the chip appears).
if ls /etc/NetworkManager/system-connections/*.nmconnection >/dev/null 2>&1; then
    rfkill unblock wifi 2>/dev/null || true
    nmcli radio wifi on 2>/dev/null || true
fi
sleep 20
boot=/boot/firmware
[ -f "$boot/config.txt" ] || boot=/boot
setup="$boot/dash-setup"
[ -d "$setup" ] || exit 0
new="$(mktemp)"
{
    echo "unitune dash report (the dash writes this about 20 s after it starts)"
    echo
    head -2 /opt/unitune-dash/image-version.txt 2>/dev/null
    echo
    touch_names="$(grep '^N: Name=' /proc/bus/input/devices | grep -iE 'touch|ft5' | sed 's/^N: Name=//')"
    echo "Touch screen: ${touch_names:-NOT FOUND}"
    echo "Input devices: $(grep '^N: Name=' /proc/bus/input/devices | sed 's/^N: Name=//' | tr '\n' ' ')"
    echo "Touch and display messages:"
    dmesg 2>/dev/null | grep -iE 'ft5|edt|touch|dsi|panel' | sed 's/^\[[^]]*\] /  /' | tail -12
    for status in /sys/class/drm/card*-*/status; do
        [ -f "$status" ] && echo "Screen $(basename "$(dirname "$status")"): $(cat "$status")"
    done
    echo
    echo "CAN: $(ip -details link show can0 2>/dev/null | grep -oE 'state [A-Z-]+|bitrate [0-9]+' | tr '\n' ' ')"
    echo "Wi-Fi: $(nmcli -t -f DEVICE,STATE,CONNECTION device 2>/dev/null | grep '^wlan0' | cut -d: -f2-)"
    echo "Wi-Fi radio: $(rfkill list wifi 2>/dev/null | grep -o 'Soft blocked: [a-z]*' | head -1); networks set: $(ls /etc/NetworkManager/system-connections/ 2>/dev/null | sed 's/\.nmconnection$//' | tr '\n' ' ')"
    echo "Wi-Fi networks in range: $(nmcli -t -f SSID device wifi list 2>/dev/null | grep -v '^$' | sort -u | head -8 | tr '\n' ';')"
    echo "Wi-Fi address: $(ip -4 -o addr show wlan0 2>/dev/null | awk '{print $4}' | cut -d/ -f1)"
    echo "Ethernet address: $(ip -4 -o addr show eth0 2>/dev/null | awk '{print $4}' | cut -d/ -f1)"
    echo "SSH: $(systemctl is-active ssh.service)"
    echo "Logins: $(awk -F: '$3 >= 1000 && $3 < 60000 { printf "%s ", $1 }' /etc/passwd)"
    echo "Dash program: $(systemctl is-active unitune-dash.service)"
    echo "car.dbc on the dash: $([ -s /srv/unitune-dash/car.dbc ] && echo yes || echo no)"
    conf=/srv/unitune-dash/dash.conf
    echo "dash.conf: $(stat -c '%s bytes' "$conf" 2>/dev/null || echo missing); $(grep -E '^[[:space:]]*(dbc|gps)[[:space:]]*=' "$conf" 2>/dev/null | tr '\n' ';')"
} | sed 's/$/\r/' > "$new"
if ! cmp -s "$new" "$setup/dash-report.txt"; then
    cp "$new" "$setup/dash-report.txt"
    sync
fi
rm -f "$new"
exit 0
