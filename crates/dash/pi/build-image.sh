#!/bin/bash
# Makes a ready-to-flash SD card image for the dash: the newest 64-bit
# Raspberry Pi OS Lite with the dash program and its setup already in.
# GitHub builds it on every dash change (.github/workflows/dash-image.yml);
# it also runs on any Ubuntu or Debian machine, WSL included:
#   sudo bash crates/dash/pi/build-image.sh target/aarch64-unknown-linux-gnu/release/unitune-dash out
# On a PC (not an ARM machine) it needs qemu-user-static, to run the
# Pi's own programs while setting the image up.
# Nothing private goes in: no Dropbox key, licence or key files, no DBC.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
binary="$(realpath "${1:?Give the unitune-dash program built for the Pi}")"
out="$(mkdir -p "${2:-out}" && realpath "${2:-out}")"
base_url="${BASE_IMAGE_URL:-https://downloads.raspberrypi.com/raspios_lite_arm64_latest}"
if [ "$(id -u)" != 0 ]; then echo "Run as root (sudo)." >&2; exit 1; fi
for tool in curl xz parted losetup e2fsck resize2fs chroot sha256sum; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done

work="$(mktemp -d)"
root="$work/root"
boot_loop=""
root_loop=""
unmount_all() {
    for mount in boot/firmware boot dev/pts dev proc sys run; do
        if mountpoint -q "$root/$mount"; then umount "$root/$mount"; fi
    done
    if mountpoint -q "$root"; then umount "$root"; fi
}
cleanup() {
    set +e
    unmount_all
    [ -n "$boot_loop" ] && losetup -d "$boot_loop"
    [ -n "$root_loop" ] && losetup -d "$root_loop"
    rm -rf "$work"
}
# A loop device for one partition, found by its place in the image (this
# works without udev, so in WSL and containers too).
partition_loop() {
    local line start size
    line="$(parted -ms "$image" unit B print | grep "^$1:")"
    start="$(echo "$line" | cut -d: -f2 | tr -d B)"
    size="$(echo "$line" | cut -d: -f4 | tr -d B)"
    losetup --show -f --offset "$start" --sizelimit "$size" "$image"
}
trap cleanup EXIT

echo "== Downloading Raspberry Pi OS Lite (64-bit)"
image_url="$(curl -sSLI -o /dev/null -w '%{url_effective}' "$base_url")"
name="$(basename "$image_url" .img.xz)"
curl -sSL --fail -o "$work/base.img.xz" "$image_url"
expected="$(curl -sSL --fail "$image_url.sha256" | cut -d' ' -f1)"
echo "$expected  $work/base.img.xz" | sha256sum -c -
xz -d "$work/base.img.xz"
image="$work/base.img"

echo "== Making room for the dash"
truncate -s +768M "$image"
parted -s "$image" resizepart 2 100%
boot_loop="$(partition_loop 1)"
root_loop="$(partition_loop 2)"
e2fsck -fy "$root_loop" || [ $? -le 1 ]
resize2fs "$root_loop"

echo "== Setting it up"
mkdir -p "$root"
mount "$root_loop" "$root"
boot="$root/boot/firmware"
[ -d "$boot" ] || boot="$root/boot"
mount "$boot_loop" "$boot"
mount --bind /dev "$root/dev"
mount --bind /dev/pts "$root/dev/pts"
mount -t proc proc "$root/proc"
mount -t sysfs sys "$root/sys"
mount -t tmpfs tmpfs "$root/run"
resolv_link="$(readlink "$root/etc/resolv.conf" || true)"
rm -f "$root/etc/resolv.conf"
cp /etc/resolv.conf "$root/etc/resolv.conf"
# Keep services from starting inside the image while packages install.
printf '#!/bin/sh\nexit 101\n' > "$root/usr/sbin/policy-rc.d"
chmod 755 "$root/usr/sbin/policy-rc.d"

mkdir -p "$root/tmp/dash-install"
cp -r "$here"/*.sh "$here"/*.service "$here"/*.rules "$here"/card-readme.txt "$here"/dash-setup \
    "$root/tmp/dash-install/"
cp "$binary" "$root/tmp/dash-install/unitune-dash"
chroot "$root" /bin/bash /tmp/dash-install/install-on-pi.sh /tmp/dash-install/unitune-dash

chroot "$root" apt-get clean
rm -rf "$root/tmp/dash-install" "$root/usr/sbin/policy-rc.d" "$root/var/lib/apt/lists/"*
rm -f "$root"/etc/ssh/ssh_host_*
rm -f "$root/etc/resolv.conf"
if [ -n "$resolv_link" ]; then ln -s "$resolv_link" "$root/etc/resolv.conf"; else : > "$root/etc/resolv.conf"; fi
version="$(git -C "$here" describe --always --dirty 2>/dev/null || echo unknown)"
printf 'unitune dash image\nbuilt %s from unitune %s\nbase %s\n' \
    "$(date -u +%Y-%m-%dT%H:%MZ)" "$version" "$name" > "$root/opt/unitune-dash/image-version.txt"
cp "$root/opt/unitune-dash/image-version.txt" "$boot/unitune-dash-version.txt"

unmount_all
e2fsck -fy "$root_loop" || [ $? -le 1 ]
losetup -d "$boot_loop" "$root_loop"
boot_loop=""
root_loop=""

echo "== Compressing"
final="$out/unitune-dash-$(date -u +%Y%m%d)-$version.img.xz"
xz -T0 -6 -c "$image" > "$final"
( cd "$out" && sha256sum "$(basename "$final")" > "$(basename "$final").sha256" )
echo "Image: $final"
