//! `unitune-dash check`: proof that a recording holds what came off the
//! bus. It reads the `.unilog` with unitune's own reader, decodes the
//! candump recorded beside it with the DBC, and compares every value and
//! time. A recording whose two files agree here opens in unitune with the
//! same values as the CAN dump does with the DBC.

use std::fs::File;
use std::path::Path;

use ecuworkbench_core::ecu::live::Capture;
use ecuworkbench_core::log::can::DbcDocument;

use crate::channels::ChannelMap;
use crate::frame::Frame;
use crate::settings::Settings;

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub frames: usize,
    pub decoded_frames: usize,
    pub values: usize,
    pub mismatches: usize,
    pub first_mismatch: Option<String>,
    /// Blocks in the `.unilog` with no frame in the candump, and frames in
    /// the candump with no block.
    pub extra_blocks: usize,
    pub missing_blocks: usize,
    pub gps_readings: usize,
    pub markers: Vec<String>,
    pub cut_short: bool,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.decoded_frames > 0
            && self.mismatches == 0
            && self.extra_blocks == 0
            && self.missing_blocks == 0
    }

    pub fn text(&self) -> String {
        let mut lines = vec![
            format!(
                "{} CAN frames in the candump, {} of them in the DBC.",
                self.frames, self.decoded_frames
            ),
            format!(
                "{} values compared, {} different.",
                self.values, self.mismatches
            ),
        ];
        if let Some(first) = &self.first_mismatch {
            lines.push(format!("First difference: {first}"));
        }
        if self.extra_blocks + self.missing_blocks > 0 {
            lines.push(format!(
                "{} blocks only in the .unilog, {} frames missing from it.",
                self.extra_blocks, self.missing_blocks
            ));
        }
        lines.push(format!("{} GPS readings recorded.", self.gps_readings));
        for marker in &self.markers {
            lines.push(format!("Marker: {marker}"));
        }
        if self.cut_short {
            lines.push("The .unilog ends part way through a block.".into());
        }
        lines.push(if self.passed() {
            "Passed: the .unilog matches the CAN frames.".into()
        } else {
            "FAILED.".into()
        });
        lines.join("\n")
    }
}

pub fn check(dbc: &Path, unilog: &Path, candump: &Path) -> Result<Report, String> {
    let dbc = std::fs::read(dbc).map_err(|error| format!("{}: {error}", dbc.display()))?;
    let dbc = DbcDocument::from_bytes(&dbc).map_err(|error| error.to_string())?;
    let map = ChannelMap::new(Some(dbc), &Settings::default());
    let capture = Capture::read(
        File::open(unilog).map_err(|error| format!("{}: {error}", unilog.display()))?,
    )
    .map_err(|error| error.to_string())?;
    let names: Vec<&str> = capture.channels.iter().map(|c| c.name.as_str()).collect();
    let ours: Vec<&str> = map.channels.iter().map(|c| c.name.as_str()).collect();
    if names != ours {
        return Err(
            "The .unilog's channels are not this DBC's: it was recorded with another DBC.".into(),
        );
    }
    let document = crate::replay::open(candump)?;
    let mut report = Report {
        markers: capture
            .markers
            .iter()
            .map(|(_, text)| text.clone())
            .collect(),
        cut_short: capture.cut_short,
        ..Report::default()
    };
    // Where each group has been read to.
    let mut read = vec![0usize; capture.groups.len()];
    let mut values = Vec::new();
    for frame in document.frames_with().map_err(|error| error.to_string())? {
        let frame = frame.map_err(|error| error.to_string())?;
        report.frames += 1;
        let ours = Frame::new(frame.frame_id, frame.extended, &frame.payload);
        let Some(first) = map.decode(&ours, &mut values) else {
            continue;
        };
        report.decoded_frames += 1;
        let Some(group) = capture
            .groups
            .iter()
            .position(|group| group.first == first && group.width == values.len())
        else {
            report.missing_blocks += 1;
            continue;
        };
        let at = read[group];
        let group_data = &capture.groups[group];
        if at >= group_data.seconds.len() {
            report.missing_blocks += 1;
            continue;
        }
        read[group] += 1;
        let stamp = frame.time.literal.parse::<f64>().unwrap_or(f64::NAN);
        if (group_data.seconds[at] - stamp).abs() > 1e-6 {
            report.mismatches += 1;
            report.first_mismatch.get_or_insert_with(|| {
                format!(
                    "frame at {} recorded at {} s",
                    frame.time.literal, group_data.seconds[at]
                )
            });
        }
        let recorded = &group_data.values[at * group_data.width..(at + 1) * group_data.width];
        for (offset, (want, got)) in values.iter().zip(recorded).enumerate() {
            report.values += 1;
            let same = want == got || (want.is_nan() && got.is_nan());
            if !same {
                report.mismatches += 1;
                report.first_mismatch.get_or_insert_with(|| {
                    format!(
                        "{} at {} s: {want} from the frame, {got} recorded",
                        map.channels[first + offset].name,
                        frame.time.literal
                    )
                });
            }
        }
    }
    for (index, group) in capture.groups.iter().enumerate() {
        if group.first == map.gps_first {
            report.gps_readings += group.seconds.len();
        } else {
            report.extra_blocks += group.seconds.len() - read[index];
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::tests::{DBC, map};
    use crate::clock::Clock;
    use crate::gps::Reading;
    use crate::live::{Event, Live, Worker};
    use crate::recording::Session;
    use std::sync::{Arc, Mutex, mpsc};

    /// The desk proof end to end without hardware: frames go through the
    /// same worker the dash runs, and the recording is checked.
    #[test]
    fn a_recording_matches_its_frames() {
        let folder = crate::recording::tests::scratch("check");
        let map = Arc::new(map());
        let session = Session::start(&folder, "car", "test", &map.channels, "can0").unwrap();
        let live = Arc::new(Mutex::new(Live::new(map.channels.len())));
        let worker = Worker {
            map: map.clone(),
            live: live.clone(),
            clock: Clock::new(),
            session: Some(session),
            interface: "vcan0".into(),
        };
        let (events, receiver) = mpsc::channel();
        let handle = std::thread::spawn(move || worker.run(receiver));
        for step in 0..500u64 {
            let rpm = (800 + step * 13) as u16;
            let [high, low] = rpm.to_be_bytes();
            let micros = step * 1_000;
            events
                .send(Event::Can(
                    micros,
                    Frame::new(
                        1600,
                        false,
                        &[high, low, 0x03, 0xe8, 0xff, 0x10, step as u8, 0],
                    ),
                ))
                .unwrap();
            events
                .send(Event::Can(
                    micros + 300,
                    Frame::new(1601, false, &[0, 0x64, 0x01, 0x2c, 0x03, 0xe8, 0, 0]),
                ))
                .unwrap();
            // A frame the DBC does not know is kept in the candump only.
            events
                .send(Event::Can(
                    micros + 600,
                    Frame::new(0x7e8, false, &[1, 2, 3]),
                ))
                .unwrap();
            if step % 100 == 0 {
                events
                    .send(Event::Fix(
                        micros + 900,
                        Reading {
                            speed_kmh: step as f64,
                            latitude: -33.86,
                            longitude: 151.21,
                            heading: 90.0,
                            altitude: 45.0,
                            satellites: 9.0,
                            fix: 1,
                            utc: None,
                        },
                    ))
                    .unwrap();
            }
        }
        drop(events);
        handle.join().unwrap();
        {
            let live = live.lock().unwrap();
            assert_eq!(live.frames, 1500);
            assert_eq!(live.unknown_frames, 500);
        }
        let dbc = folder.join("car.dbc");
        std::fs::write(&dbc, DBC).unwrap();
        let report = check(
            &dbc,
            &folder.join("0001 car.unilog"),
            &folder.join("0001 car.candump.gz"),
        )
        .unwrap();
        assert!(report.passed(), "{}", report.text());
        assert_eq!(report.frames, 1500);
        assert_eq!(report.decoded_frames, 1000);
        assert_eq!(report.values, 4000);
        assert_eq!(report.gps_readings, 5);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
