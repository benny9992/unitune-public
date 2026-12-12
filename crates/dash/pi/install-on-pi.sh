#!/bin/bash
# Turns 64-bit Raspberry Pi OS Lite into the unitune dash. build-image.sh
# runs it inside the image it makes; it also runs on a Pi already set up
# with Pi OS:
#   sudo bash crates/dash/pi/install-on-pi.sh target/release/unitune-dash
# Use it on the spare card, never the stock PowerTune card.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
binary="${1:?Give the unitune-dash program built for the Pi}"
if [ "$(id -u)" != 0 ]; then echo "Run as root (sudo)." >&2; exit 1; fi
if [ "$(uname -m)" != aarch64 ]; then echo "This is for 64-bit Pi OS." >&2; exit 1; fi

boot=/boot/firmware
[ -f "$boot/config.txt" ] || boot=/boot
data=/srv/unitune-dash

echo "== Boot settings: CAN chip, GPS serial port, quiet fast boot"
if ! grep -q "^# unitune dash" "$boot/config.txt"; then
    cat >> "$boot/config.txt" <<'CONF'

# unitune dash
[all]
dtparam=spi=on
dtoverlay=mcp2515-can0,oscillator=16000000,interrupt=25
# The GPS is on the main serial port (ttyAMA0), so Bluetooth gives it up.
enable_uart=1
dtoverlay=disable-bt
disable_splash=1
boot_delay=0
# The screen is the official Raspberry Pi 7" display (V1.1) on the DSI
# ribbon. Pi OS finds it and its touch by itself (display_auto_detect,
# with the KMS graphics driver). The stock card's screen lines are for the
# old graphics driver and are not wanted here.
CONF
fi
# Pi OS's own config.txt turns on the KMS driver and display detection;
# make sure, without loading either twice.
grep -q "^dtoverlay=vc4-kms-v3d" "$boot/config.txt" ||
    sed -i '/^dtparam=spi=on$/i dtoverlay=vc4-kms-v3d' "$boot/config.txt"
grep -q "^display_auto_detect=1" "$boot/config.txt" ||
    sed -i '/^dtparam=spi=on$/i display_auto_detect=1' "$boot/config.txt"
# No login console on the GPS port, and a quiet boot.
sed -i -e 's/console=serial0,[0-9]* //' -e 's/console=ttyAMA0,[0-9]* //' "$boot/cmdline.txt"
grep -q "logo.nologo" "$boot/cmdline.txt" ||
    sed -i '1 s/$/ quiet loglevel=3 logo.nologo vt.global_cursor_default=0/' "$boot/cmdline.txt"

echo "== Programs the dash needs"
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends cage can-utils libgl1-mesa-dri libegl1 libgles2 \
    libwayland-egl1 libwayland-cursor0 libxkbcommon0 \
    openssh-server network-manager polkitd rfkill

echo "== can0 at 1 Mbit/s on every boot"
mkdir -p /etc/systemd/network
cat > /etc/systemd/network/80-can.network <<'NET'
[Match]
Name=can0

[CAN]
BitRate=1M
RestartSec=100ms
NET
systemctl enable systemd-networkd

echo "== The dash: its user, program, folder and services"
getent group dash >/dev/null || groupadd --system dash
id dash >/dev/null 2>&1 ||
    useradd --system --gid dash --home-dir /var/lib/unitune-dash --create-home --shell /bin/bash dash
usermod -a -G dialout,video,render,input,tty dash
install -D -m 755 "$binary" /opt/unitune-dash/unitune-dash
install -m 755 "$here/prepare.sh" /opt/unitune-dash/prepare.sh
install -m 755 "$here/desk-test.sh" /opt/unitune-dash/desk-test.sh
install -m 755 "$here/report.sh" /opt/unitune-dash/report.sh
install -d -o dash -g dash -m 2775 "$data"
# The Dropbox key ends up here (from the boot drive's dash-setup folder,
# or over WinSCP). Empty means uploads are not set up. Never put the key
# in the repository.
[ -e "$data/dropbox_key.txt" ] || install -o dash -g dash -m 664 /dev/null "$data/dropbox_key.txt"
install -o dash -g dash -m 664 "$here/card-readme.txt" "$data/README.txt"
install -m 644 "$here/unitune-dash.service" /etc/systemd/system/unitune-dash.service
install -m 644 "$here/unitune-dash-prepare.service" /etc/systemd/system/unitune-dash-prepare.service
install -m 644 "$here/unitune-dash-report.service" /etc/systemd/system/unitune-dash-report.service
# The dash program may join Wi-Fi networks (its Settings screen, Wi-Fi).
install -D -m 644 "$here/50-unitune-dash-wifi.rules" /etc/polkit-1/rules.d/50-unitune-dash-wifi.rules
systemctl enable unitune-dash-prepare.service unitune-dash.service unitune-dash-report.service
# SSH is turned on or off at each start by setup.txt (prepare.sh).
systemctl disable ssh.service 2>/dev/null || true

echo "== The dash-setup folder on the boot drive (the drive Windows sees)"
mkdir -p "$boot/dash-setup"
[ -e "$boot/dash-setup/setup.txt" ] || cp "$here/dash-setup/setup.txt" "$boot/dash-setup/setup.txt"
cp "$here/dash-setup/README.txt" "$boot/dash-setup/README.txt"
[ -e "$boot/dash-setup/dropbox_key.txt" ] || : > "$boot/dash-setup/dropbox_key.txt"
systemctl disable getty@tty1.service 2>/dev/null || true
# Pi OS's first-boot name and password questions would sit on the screen
# behind the dash; the login comes from setup.txt on the boot drive.
systemctl mask userconfig.service 2>/dev/null || true

echo "== Time zone"
ln -sf /usr/share/zoneinfo/Australia/Sydney /etc/localtime
echo Australia/Sydney > /etc/timezone

echo "== Turning off services the dash does not use (quicker boot)"
for unit in apt-daily.timer apt-daily-upgrade.timer man-db.timer e2scrub_all.timer \
    bluetooth.service hciuart.service triggerhappy.service ModemManager.service \
    NetworkManager-wait-online.service \
    systemd-networkd-wait-online.service rpi-eeprom-update.service; do
    systemctl disable "$unit" 2>/dev/null || true
done

echo "Installed. After a reboot the dash starts on the screen."
