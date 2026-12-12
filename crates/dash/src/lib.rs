//! unitune dash: the car dash that runs on the PowerTune dash's Raspberry Pi.
//!
//! It reads the ECU's CAN stream with the same DBC reader unitune uses on
//! the laptop, reads the GPS, draws the dash, and records each power cycle
//! as a `.unilog` (the same file unitune opens) with the raw CAN frames
//! beside it as a gzipped candump. Nothing here is ECU-specific: what a
//! frame means comes from the DBC named in the settings.

pub mod channels;
pub mod check;
pub mod clock;
pub mod frame;
pub mod gps;
pub mod live;
pub mod recording;
pub mod replay;
pub mod settings;
pub mod ui;
pub mod units;
pub mod wifi;

#[cfg(target_os = "linux")]
pub mod serial;
#[cfg(target_os = "linux")]
pub mod socketcan;

#[cfg(test)]
mod snapshot;
