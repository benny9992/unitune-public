#!/bin/bash
# Runs at every boot, before the network, SSH and the dash start:
#  - takes car.dbc, dash.conf and the Dropbox key from the dash-setup
#    folder on the card's boot drive (the drive Windows sees) into the
#    dash's folder,
#  - sets Wi-Fi, a login and SSH from setup.txt in that folder,
#  - makes SSH host keys the first time, lets logins write the dash's
#    folder, and switches off Pi OS's one-off first-boot setup when done.
# Nothing here stops the boot: a step that fails is noted and skipped.
set -u
# DASH_TEST_ROOT runs it against a copy of the folders, for testing.
r="${DASH_TEST_ROOT:-}"
boot="$r/boot/firmware"
[ -f "$boot/config.txt" ] || boot="$r/boot"
setup="$boot/dash-setup"
data="$r/srv/unitune-dash"
done_lines=()
note() { done_lines+=("$1"); }

ls /etc/ssh/ssh_host_*_key >/dev/null 2>&1 || ssh-keygen -A >/dev/null 2>&1

# --- Files dropped on the boot drive (in dash-setup, or the top of it) ---
dbcs=()
for folder in "$setup" "$boot"; do
    [ -d "$folder" ] || continue
    for file in "$folder"/*; do
        [ -f "$file" ] || continue
        name="$(basename "$file" | tr '[:upper:]' '[:lower:]')"
        case "$name" in
            *.dbc) dbcs+=("$file") ;;
            dash.conf)
                install -o dash -g dash -m 664 "$file" "$data/dash.conf" && rm -f "$file" &&
                    note "dash.conf moved into the dash's folder."
                ;;
            dropbox_key.txt)
                # The empty placeholder stays until the key is pasted in.
                if [ -n "$(tr -d '[:space:]' < "$file")" ]; then
                    install -o dash -g dash -m 660 "$file" "$data/dropbox_key.txt" && rm -f "$file" &&
                        note "Dropbox key moved into the dash's folder (no longer on the boot drive)."
                fi
                ;;
        esac
    done
done
if [ "${#dbcs[@]}" -gt 0 ]; then
    # More than one: the newest is used.
    newest="$(ls -t "${dbcs[@]}" | head -1)"
    # Taken off the boot drive only once it is safely in the dash's folder.
    if install -o dash -g dash -m 664 "$newest" "$data/car.dbc"; then
        note "$(basename "$newest") is now the dash's car.dbc."
        rm -f "${dbcs[@]}"
    else
        note "$(basename "$newest") could not be copied into the dash's folder; it was left here."
    fi
fi

# --- setup.txt: Wi-Fi, login, SSH ---
get() {
    [ -f "$setup/setup.txt" ] || return 0
    sed -e '1s/^\xEF\xBB\xBF//' -e 's/\r$//' "$setup/setup.txt" | awk -v want="$1" '
        { i = index($0, "="); if (i == 0) next
          k = substr($0, 1, i - 1); gsub(/^[ \t]+|[ \t]+$/, "", k)
          if (tolower(k) == want) { v = substr($0, i + 1); gsub(/^[ \t]+|[ \t]+$/, "", v); value = v } }
        END { print value }'
}
# Wipes a used password from setup.txt, keeping the line and the file's
# Windows line ends.
wipe() {
    sed -i -E "s/^([[:space:]]*$1[[:space:]]*=)[^\r]*/\1/I" "$setup/setup.txt"
}
# A value as NetworkManager's settings file wants it.
keyfile_value() { local v="${1//\\/\\\\}"; printf '%s' "$v"; }

if [ -f "$setup/setup.txt" ]; then
    country="$(get "wifi country" | tr '[:lower:]' '[:upper:]')"
    if [[ "$country" =~ ^[A-Z]{2}$ ]] && ! grep -q "cfg80211.ieee80211_regdom=$country" "$boot/cmdline.txt"; then
        sed -i -E -e 's/ ?cfg80211\.ieee80211_regdom=[A-Z]*//' \
            -e "1 s/\$/ cfg80211.ieee80211_regdom=$country/" "$boot/cmdline.txt"
        note "Wi-Fi country set to $country (from the next start)."
    fi

    wifi_name="$(get "wifi name")"
    wifi_password="$(get "wifi password")"
    if [ -n "$wifi_name" ] && [ -n "$wifi_password" ]; then
        if [ "${#wifi_password}" -lt 8 ] || [ "${#wifi_password}" -gt 63 ]; then
            note "Wi-Fi not set: the password for $wifi_name must be 8 to 63 characters."
        else
            connection="$r/etc/NetworkManager/system-connections/dash-setup-wifi.nmconnection"
            mkdir -p "$(dirname "$connection")"
            umask 077
            cat > "$connection" <<NM
[connection]
id=$(keyfile_value "$wifi_name")
uuid=$(cat /proc/sys/kernel/random/uuid)
type=wifi
autoconnect=true

[wifi]
mode=infrastructure
ssid=$(keyfile_value "$wifi_name")

[wifi-security]
key-mgmt=wpa-psk
psk=$(keyfile_value "$wifi_password")

[ipv4]
method=auto

[ipv6]
method=auto
NM
            umask 022
            chmod 600 "$connection"
            wipe "wifi password"
            note "Wi-Fi set to $wifi_name. Its password was wiped from setup.txt; the dash keeps it."
        fi
    fi
    if [ -n "$wifi_name" ]; then
        # Pi OS keeps the radio off until it is told the country.
        rfkill unblock wifi 2>/dev/null || true
        for state in "$r"/var/lib/systemd/rfkill/*wlan; do
            [ -f "$state" ] && echo 0 > "$state"
        done
        nm_state="$r/var/lib/NetworkManager/NetworkManager.state"
        if [ -f "$nm_state" ]; then
            sed -i 's/^WirelessEnabled=false/WirelessEnabled=true/' "$nm_state"
        fi
    fi

    login_name="$(get "login name")"
    login_password="$(get "login password")"
    if [ -n "$login_name" ] && [ -n "$login_password" ]; then
        if ! [[ "$login_name" =~ ^[a-z][a-z0-9_-]{0,30}$ ]] || [ "$login_name" = dash ] || [ "$login_name" = root ]; then
            note "Login not made: \"$login_name\" can't be used. Use small letters and numbers, like ben."
        else
            if ! id "$login_name" >/dev/null 2>&1; then
                groups="$(for g in sudo adm dash video input netdev dialout; do getent group "$g" >/dev/null && printf '%s,' "$g"; done)"
                useradd -m -s /bin/bash -G "${groups%,}" "$login_name" &&
                    note "Login $login_name made."
            fi
            if printf '%s:%s\n' "$login_name" "$login_password" | chpasswd; then
                wipe "login password"
                note "Password set for $login_name and wiped from setup.txt."
            fi
        fi
    fi

    case "$(get ssh | tr '[:upper:]' '[:lower:]')" in
        on | yes | true)
            if ! systemctl is-enabled --quiet ssh.service; then
                systemctl enable ssh.service >/dev/null 2>&1
                note "SSH and WinSCP turned on."
            fi
            systemctl start --no-block ssh.service
            ;;
        off | no | false)
            if systemctl is-enabled --quiet ssh.service; then
                systemctl disable ssh.service >/dev/null 2>&1
                systemctl stop --no-block ssh.service
                note "SSH and WinSCP turned off."
            fi
            ;;
    esac
fi

for user in $(awk -F: '$3 >= 1000 && $3 < 60000 { print $1 }' /etc/passwd); do
    id -nG "$user" | grep -qw dash || usermod -a -G dash "$user"
done
if [ -e /var/lib/cloud/instance/boot-finished ] && [ -d /etc/cloud ]; then
    touch /etc/cloud/cloud-init.disabled
fi

# What was done, where Windows can read it. Written only when something
# was done, so the boot drive is left alone on a normal start.
if [ "${#done_lines[@]}" -gt 0 ] && [ -d "$setup" ]; then
    {
        printf 'What the dash did with the setup files at its last start that changed something:\r\n\r\n'
        printf -- '- %s\r\n' "${done_lines[@]}"
    } > "$setup/last-setup.txt"
fi
sync
exit 0
