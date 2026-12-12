# unitune

[![Support unitune on Ko-fi](https://img.shields.io/badge/Ko--fi-support%20unitune-FF5E5B?logo=ko-fi&logoColor=white)](https://ko-fi.com/benny999)

One tuning app for every ECU. The layout, table editing, logs and review
work the same way whatever the ECU is; only the table names, sizes and units
differ.

## What it does today

- **Tune**: open a tune, browse its tables and single settings in a tree
  with Find and Favourites, edit cells (click, drag to select, type a
  value), and use the Adjust menu and hotkeys (step, scale/offset,
  interpolate, smooth, copy/paste), with undo and redo. Any table exports
  to and imports from CSV. A table can be shown as numbers, as a line per
  row, or as a 3D surface. Changes are staged and saved to a new file.
  Originals are never written.
- **Logs**: stacked, resizable graphs on one time axis, markers, scatter
  plots, calculated channels, an alarm check, a health check of the whole
  log, two pulls compared against engine speed, a list of the pulls in a
  log, cylinders side by side, a rough power estimate, saved graph
  layouts, a stretch saved as a spreadsheet, and drive checks: throttle
  stabs, starting and idling, and cylinder balance. A log can be played back
  on the Tune screen's table. Reads CAN dumps (`.log`,
  `.log.gz`) translated by a DBC, MoTeC `.ld` / `.csv`, MegaSquirt and
  rusEFI `.mlg`, Haltech `.hlg` and NSP's text export, and the app's own
  `.unilog` recordings.
- **Review**: lines a log (or the live connection) up against a table and
  shows what each cell should become, from measured lambda against the
  aim; how much ignition timing to take out where knock control pulled it;
  which cells still need readings; or any one channel laid over the table,
  alone or against its aim; or whether a change worked, from a log before
  it and one after. Several logs can be counted together, and the result
  smoothed before it goes to the Tune screen.
- **I/O**: every input and output, where the tune assigns it, and which pin
  that is on the ECU's connectors. View only. Naming an M1's pins needs a table
  made from MoTeC's own hardware file, which is not in this repository (see
  `crates/core/src/ecu/m1_hardware.rs`).
- **Limits**: every warning, limit and cut in the tune on one page, and
  whether each is switched on.
- **Compare**: two tunes side by side, saved versions with your notes, and
  a table brought across from another tune, fitted to this tune's axis
  points where they differ.
- **Live**: read-only streaming from a MoTeC M1 over Ethernet, or from a
  rusEFI at a network address, with recording, markers, alarms and a
  driving view, spoken alarms and a key-on sensor check. Not yet tried on
  a real ECU; each has a stand-in ECU built in for trying the screens.
- **Session report**: one web page of what changed, what the log showed
  and which warnings are on. Saved on the PC and sent nowhere.

Not built yet: reading or writing a tune over the cable.

## ECUs

Each ECU is a plugin behind one interface (`crates/core/src/ecu.rs`). A
plugin's job is getting tunes and logs in and out; it does not change how
the app behaves.

| Plugin | Reads | Writes |
| --- | --- | --- |
| MoTeC M1 | `.m1cfg`, `.m1pkg-archive`, with the `.m1pkg` package | `.m1cfg`, archive merge file, table CSV |
| Haltech | NSP Base table TXT | Base table TXT |
| MegaSquirt | `.msq` with its matching ini (any firmware) | `.msq` |

A MoTeC tune's tables take their axis names, units and limits from the
package, so nearly all of them can be edited, not only fuel and ignition.
The points along a MoTeC table's axes can be moved, added or taken away,
with the table's values worked out again to keep its shape.

## Help wanted: MegaSquirt, Haltech and other ECUs

MoTeC M1 is the most complete plugin: the whole tune with its units and
limits, moving a table's axis points, the I/O page and live data over
Ethernet. MegaSquirt and Haltech are behind, mostly because I don't have
those ECUs or enough of their files to test with. I'd like to bring both up
to the same level.

**MegaSquirt (MS2, MS3 and other TunerStudio firmware).** `.msq` tunes open
and edit in full with their ini, and `.mlg` logs read. Still missing: live
data and reading or writing a tune over USB or serial (only a network link,
the rusEFI way, is built), and the I/O page. What would help: `.msq` tunes
with their matching ini from different firmware versions, `.mlg` logs from
the same car, and someone with an ECU on the bench or in a car to try a USB
connection.

**Haltech (NSP).** Only one Base table exported as text from NSP, plus
`.hlg` logs and NSP's text log export. Still missing: whole tunes (every
table and setting with units and limits, not one table at a time), live
data from Haltech's published CAN broadcast, reading or writing a tune, and
the I/O page. What would help: tables and settings exported from NSP as
text, logs, the ECU model and NSP version, and someone with an ECU to test.

**Other ECUs.** unitune is meant for any ECU. If yours isn't supported yet,
get in touch with any logs, tune files or protocol docs you're allowed to
share, and we can work out what it takes.

**Get in touch.** If you have one of these ECUs, or another you'd like
supported, and want to help, open an issue here saying which ECU and
firmware you have and what you can share, email me at
bennybp.999@gmail.com, or reach me through the [Ko-fi
page](https://ko-fi.com/benny999). We can work through it together. Please
only share files that are yours to share, and take out anything private
first, such as a VIN or GPS tracks.

## Layout

- `crates/core`: file formats, the plugin interface and the plugins.
- `crates/app`: the desktop app (egui). Binary name `unitune`. A build also makes a `portable` folder: the program, its notices and a short README, ready to copy anywhere. Settings live in `unitune-settings` beside the program.

## Building

Rust 1.99.1 (see `rust-toolchain.toml`).

```
cargo build --release -p ecuworkbench-app
cargo test --workspace
```

On Windows, `build-and-check.cmd` runs the format check, tests, lint and
release build, and writes `build-log.txt`. If your Rust toolchain is not on
`PATH`, create `local-paths.cmd` beside it (it is ignored by git) that sets
`TOOLS` to a folder holding `rust`, `llvm-mingw-20261020-msvcrt-x86_64` and
`cargo-home`.

Two synthetic test files, `SYNTHETIC-strict.m1cfg` and
`SYNTHETIC-strict.m1pkg`, belong in
`crates/core/src/motec_capture/xcp/tuning/tests/` and are not in this
repository yet. The core's own unit tests do not compile without them;
the app and the integration tests do. `local-paths.cmd` can set `FIX` to a
folder holding them and the build script copies them in.

## Use at your own risk

This software edits engine calibrations. A wrong value can damage an
engine, a car, or hurt someone. unitune is a hobby project, provided as is,
with no warranty of any kind, and the authors accept no liability for what
you do with it. Check every change in the ECU vendor's own software before
it goes near a car.

unitune is not made by, endorsed by or connected with MoTeC, Haltech,
PowerTune, the MegaSquirt or rusEFI projects, or any other ECU maker. Their
names are used only to say which files the app reads. It contains none of
their software, firmware or data files.

## Licence

Licensed under either of

- Apache License, Version 2.0 (`LICENSE-APACHE`)
- MIT licence (`LICENSE-MIT`)

at your option. Third-party notices for the libraries it uses are in
`notices/`.
