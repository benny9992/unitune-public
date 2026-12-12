#!/bin/bash
# Plays a CAN recording into a virtual CAN bus, lets the dash record it
# as if it came from the car, then checks the recording against the
# frames that were played. Run on the Pi with the dash set up:
#   sudo bash desk-test.sh DUMP.log
# (The card image has it in /opt/unitune-dash.)
# DUMP.log is a candump -l file (or a .candump.gz from the dash). The
# dash shows the replayed gauges while it runs. Frames recorded on can0
# (or by the dash's own replay) are played; other buses are skipped.
set -euo pipefail
dump="${1:?Give a candump file to play}"
if [ "$(id -u)" != 0 ]; then echo "Run with sudo." >&2; exit 1; fi
data=/srv/unitune-dash
dbc="$data/car.dbc"
test_data="$data/desk-test"
[ -f "$dbc" ] || { echo "No DBC at $dbc" >&2; exit 1; }

modprobe vcan
ip link show vcan0 >/dev/null 2>&1 || ip link add dev vcan0 type vcan
ip link set up vcan0

install -d -o dash -g dash -m 2775 "$test_data"
echo "DASH_ARGS=--can vcan0 --dbc $dbc --data $test_data" > /etc/default/unitune-dash
systemctl restart unitune-dash
sleep 3

echo "Playing $dump into vcan0..."
case "$dump" in
    *.gz) zcat "$dump" | canplayer vcan0=can0 vcan0=replay ;;
    *) canplayer -I "$dump" vcan0=can0 vcan0=replay ;;
esac
sleep 3

# A clean stop finishes the recording; then the dash goes back to normal.
systemctl stop unitune-dash
rm -f /etc/default/unitune-dash
systemctl start unitune-dash

newest="$(ls -t "$test_data"/logs/*.unilog | head -1)"
echo
echo "Checking $newest"
/opt/unitune-dash/unitune-dash check --dbc "$dbc" "$newest"
echo
echo "Copy $newest to the PC and open it in unitune to see the same values."
