# The dash on a spare card

A second SD card for the PowerTune dash (Pi 4) that runs the unitune
dash instead of the stock software. The stock card stays as it is, so
swapping it back puts the dash back to stock.

Nothing here has been run on a Pi yet. Milestone 1 is the first try.

## 0. Try it on the PC first

Before the dash comes out of the car, the same program runs on a Windows
PC in an 800x480 window, playing a CAN dump from the car with a pretend
GPS drive.

1. On GitHub, open unitune's **Releases**, the **Dash for Windows**
   release, and download `unitune-dash-windows.zip`. Unzip it.
2. Put `car.dbc` (the DBC unitune uses for the car) in that folder.
3. Drag a CAN dump from the car onto `try-dash.cmd`, or double-click it
   and pick the dump.

Change screens with the `<` and `>` buttons at the bottom, the arrow keys, or a mouse swipe sideways a fifth of the way
across or more. If the gauges stay empty, a NO CAN DATA box on
the dash screen says why (no dump, an unreadable file, or frames that
are not in the DBC); the car's screen shows the same box. It records what it
shows in `dash-data\logs`, as the car would; open the `.unilog` in unitune
to compare. It plays CAN dumps (the raw frames), not `.unilog` files,
since the dash works from the frames. This does not try the CAN chip,
the GPS, touch or the boot time; those need the dash.

From the repository instead of the zip:

    cargo run --release -p unitune-dash -- --window --replay car-drive.log --loop --dbc car.dbc --gps pretend

## 1. Flash the card image

GitHub builds a ready-to-flash image each time the dash changes on main:
64-bit Raspberry Pi OS Lite with the dash, CAN at 1 Mbit/s, the GPS port
and a quiet boot already set up. It holds nothing private: no DBC, no
Dropbox key, no licence files.

1. On GitHub, open unitune's **Releases** and the **Dash card image**
   release. Download the `.img.xz` file. (To build a fresh one by hand:
   **Actions**, **Dash card image**, **Run workflow**.)
2. In Raspberry Pi Imager, pick **Raspberry Pi 4**, then **Choose OS**,
   **Use Custom**, and the `.img.xz` file. Pick the spare card and write
   it. Imager offers no settings for a custom image, and none are needed.
3. Leave the card in the PC's card reader (take it out and back in if
   Windows doesn't show it). Windows shows a drive called **bootfs** with
   a **dash-setup** folder. Before the first start:
   - Drop the DBC unitune uses for the car in it (any name ending `.dbc`).
   - Open `setup.txt` in Notepad. For Wi-Fi and WinSCP, fill in
     `wifi name` and `wifi password`, and a `login name` and
     `login password`. Leave `ssh = on`. Save.
   - For uploads later, paste your Dropbox key into `dropbox_key.txt`.
4. Eject the card, put it in the dash and power it up. The first start
   takes longer (it sets the card up and restarts once); after that it
   boots straight to the dash.

At every start the dash moves what it finds in dash-setup into its own
folder (the DBC becomes `car.dbc`; the Dropbox key leaves the boot
drive), and wipes the passwords from `setup.txt` once used (the dash
keeps them). It notes what it did in `last-setup.txt` there. The same
works later: put the card back in the PC, drop in a new DBC, start the
dash.

About 20 seconds after each start it also writes `dash-report.txt` there:
touch screen, screen, CAN, the Wi-Fi address (for WinSCP) and SSH. When
something doesn't work, that file says why.

Wi-Fi can also be set on the dash itself: **Settings**, **Wi-Fi**, pick
the network and type the password on the screen's keyboard.

## 2. WinSCP (optional)

Connect WinSCP with **SFTP** to the dash's Wi-Fi address (in
`dash-report.txt`, or on the dash's Settings, Wi-Fi page), port 22, with
the login from `setup.txt`. The dash's folder is `/srv/unitune-dash`:

- `car.dbc`: the DBC unitune uses for the car.
- `dropbox_key.txt`: the Dropbox key. While it is empty, recordings stay
  on the card and nothing is uploaded. (Uploading comes in a later
  version.)
- `dash.conf`: written the first time the dash starts. It holds the DBC,
  shift lights, alarms, which channel each gauge shows and each
  channel's unit. Most of it can be changed on the dash itself, on the
  Settings screen, where each tap is saved straight away; edit the file
  here for the rest.
- `logs/`: one recording per power-on, to copy back to the PC.

Then restart the dash: power it off and on, or over SSH
`sudo systemctl restart unitune-dash`.

The screen is the official Raspberry Pi 7" display on the ribbon cable.
The card finds it and its touch by itself, the same way up as the stock
dash. Change screens with a finger swipe sideways anywhere (left for the
next screen), the
`<` and `>` buttons beside the page dots, or the arrow keys on a USB
keyboard. If the dash finds no touch screen it says **No touch screen**
at the bottom, and `dash-report.txt` lists what Linux found. Leave the
stock card's screen lines out; they are for the older graphics driver.

## 3. Desk test with a CAN recording

Record some CAN from the car (candump -l on the stock dash, or a
`.candump.gz` the dash recorded), copy it to the dash with WinSCP, then
over SSH:

    sudo bash /opt/unitune-dash/desk-test.sh car-drive.log

It plays the frames into a virtual CAN bus, the dash shows and records
them as if they came from the car, and a check compares every recorded
value with the frames played. Copy the `.unilog` it names to the PC and
open it in unitune: the values should match what the car showed.

The same check runs for any recording the dash made:

    /opt/unitune-dash/unitune-dash check --dbc /srv/unitune-dash/car.dbc "/srv/unitune-dash/logs/0001 car.unilog"

## 4. Pulling the power

Each power-on makes one recording in `logs/`, named by number, profile,
and the date and time once the GPS has a fix. The dash seals what it has
written every 2 seconds, so pulling the power loses at most the last 2
seconds; the next start trims anything after the last seal.

To try it: run the desk test or drive for a minute, pull the power,
power up again, copy the newest recording to the PC and open it.

## 5. Boot time (decides Pi OS or Buildroot)

For each card, five times (not the very first boot of a new card):

1. Power off for 10 seconds.
2. Start a stopwatch as you turn the power on.
3. Stop it when the gauges first move with live CAN (engine running or
   the desk test playing).

The dash also writes `boot-times.txt` in `/srv/unitune-dash` with the
seconds from Linux starting to live gauges (this leaves out the 2 to 3
seconds the Pi takes before Linux starts, so the stopwatch is the real
number). `systemd-analyze` and `systemd-analyze blame` show where the
time went.

Do the same five stopwatch timings with the stock card. Under 10 seconds
keeps the dash on Pi OS; over that, the next step is a Buildroot image.

## Without the image

On a card already running 64-bit Pi OS Lite, with the repository cloned
on the Pi:

    bash crates/dash/pi/build-on-pi.sh
    sudo bash crates/dash/pi/install-on-pi.sh target/release/unitune-dash

`build-image.sh` makes the image on any Ubuntu or Debian machine (WSL
included) the way GitHub does; see the notes at its top.

`--help` lists the dash's other options. CAN and a real GPS are read
on Linux only; on Windows the dash runs from a replay.
