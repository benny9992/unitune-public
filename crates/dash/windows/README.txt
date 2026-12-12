unitune dash on Windows (for trying it out)
===========================================

1. Put car.dbc (the DBC unitune uses for the car) in this folder.
2. Drag a CAN dump from the car onto try-dash.cmd, or double-click
   try-dash.cmd and pick the dump in the window that opens. A dump is
   candump's log (.log, or .log.gz), not a .unilog.

The dash opens in an 800x480 window, the size of the dash's screen, and
plays the dump over and over with a pretend GPS drive (stopped, away to
120 km/h, cruise, brake, every minute).

Change screens (Dash, Drag, Tune, Settings) with the < and > buttons at
the bottom of the window, the left and right arrow keys, or a mouse
swipe sideways a fifth of the way across or more (left for the next).

If the gauges stay empty, the dash screen says why in a box marked
NO CAN DATA: no dump, a file it could not read, or frames that are not
in car.dbc.

It records what it shows in dash-data\logs, like the car would: open the
.unilog in unitune to compare. dash-data\dash.conf holds the gauges,
units, shift lights, alarms, where road speed comes from, the number of
cylinders and exhaust banks, and which sensors the car has (has knock, has egt, has fuel
temp, has ethanol), and the warning colours (warn water, warn oil temp,
warn fuel temp, warn fuel pressure and more: amber then red, or off;
"warn oil pressure from rpm" colours it only above that engine speed).
Change them on the dash itself: open Settings (the last screen) and pick
Engine, Warnings, Units, Shift lights or Logging at the top. Each tap is
saved to dash.conf at once. You can also edit dash.conf by hand and start
again. A sensor that is fitted to the ECU but sends no reading
shows "out of range" in the normal colour. If you have run an older version, delete dash-data\dash.conf
first so the new settings appear in it.

Not tried here: the real CAN chip, the GPS, the touch screen and the
boot time. Those need the dash itself.
