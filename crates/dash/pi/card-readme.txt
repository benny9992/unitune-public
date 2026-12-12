unitune dash: this folder
=========================

The dash's own folder. The easy way to put files here is the dash-setup
folder on the card's boot drive (Windows shows it with the card in a
reader): drop the DBC or the Dropbox key there and the dash moves them
here when it starts.

  car.dbc           The DBC unitune uses for the car.
  dash.conf         Written by the dash the first time it starts: DBC,
                    shift lights, alarms, gauges and units. Most of it can
                    be changed on the dash's Settings screen.
  dropbox_key.txt   Your Dropbox key. Left empty, the dash keeps recordings
                    on the card and uploads nothing.

The dash writes:

  logs/             One recording per power-on (.unilog and .candump.gz).
  boot-times.txt    Seconds from Linux starting to live gauges.

Over WinSCP: SFTP, port 22, with the login from setup.txt.
Restart the dash only:  sudo systemctl restart unitune-dash
