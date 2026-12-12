unitune dash: the dash-setup folder
===================================

This folder is on the card's boot drive, which Windows shows when the
card is in a card reader. Whatever you put here is used the next time the
dash starts.

  Your DBC        Drop it here (any name ending .dbc). The dash moves it
                  into its own folder as car.dbc.
  dropbox_key.txt Paste your Dropbox key in, save. The dash moves it into
                  its own folder, so it is no longer on this drive. Left
                  empty, nothing happens.
  dash.conf       Only to replace the dash's settings with your own copy.
  setup.txt       Wi-Fi, a login for WinSCP and SSH, and SSH on or off.

The dash writes:

  last-setup.txt  What it did with the files above.
  dash-report.txt Touch screen, screen, CAN, Wi-Fi address and SSH, about
                  20 seconds after it starts. Send it over when something
                  does not work.
