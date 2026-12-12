//! One recording per power cycle: a `.unilog` that unitune opens, and the
//! raw CAN frames beside it as a gzipped candump.
//!
//! Key off cuts the dash's power, so nothing here is ever finished
//! normally. Instead both files are sealed every couple of seconds: the
//! `.unilog`'s compressor is flushed to a whole block and the file synced,
//! the candump's frames since the last seal are written as one complete
//! gzip member and synced, and the two lengths are written to a small
//! `.sealed` file beside them. At the next start, any file longer than its
//! sealed length is cut back to it, so a power cut loses only what came
//! after the last seal and never leaves half-written data that a reader
//! could stumble on. unitune reads a `.unilog` that ends at a seal up to
//! that point, and reads a candump of whole gzip members.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ecuworkbench_core::ecu::live::{LiveChannel, Recorder};
use flate2::{Compression, write::GzEncoder};

use crate::clock::{Wall, seconds};
use crate::frame::{Frame, candump_line};

pub const UNILOG: &str = "unilog";
pub const CANDUMP: &str = "candump.gz";
const SEALED: &str = "sealed";

/// Seconds between seals: the most a power cut can lose.
pub const SEAL_EVERY: f64 = 2.0;

/// Writes through to a file and syncs it on flush, counting what it wrote.
struct Synced {
    file: File,
    written: Arc<AtomicU64>,
}

impl Write for Synced {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.file.write(bytes)?;
        self.written.fetch_add(count as u64, Ordering::SeqCst);
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
}

pub struct Session {
    folder: PathBuf,
    number: u32,
    profile: String,
    stem: String,
    recorder: Recorder,
    unilog_written: Arc<AtomicU64>,
    candump: File,
    candump_written: u64,
    /// Candump lines since the last seal.
    pending: Vec<u8>,
    bus: String,
    last_seal: f64,
    pub named_from_gps: bool,
}

fn stem(number: u32, profile: &str, wall: Option<&Wall>) -> String {
    let profile: String = profile
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    match wall {
        Some(wall) => format!("{number:04} {profile} {}", wall.file_part()),
        None => format!("{number:04} {profile}"),
    }
}

/// The next free number in the folder: one past the highest file name
/// that starts with a number.
fn next_number(folder: &Path) -> u32 {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let digits: String = name.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        })
        .max()
        .map_or(1, |highest| highest + 1)
}

impl Session {
    pub fn start(
        folder: &Path,
        profile: &str,
        source: &str,
        channels: &[LiveChannel],
        bus: &str,
    ) -> io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        let number = next_number(folder);
        let stem = stem(number, profile, None);
        let open = |extension: &str| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(folder.join(format!("{stem}.{extension}")))
        };
        let unilog_written = Arc::new(AtomicU64::new(0));
        let recorder = Recorder::new(
            Box::new(Synced {
                file: open(UNILOG)?,
                written: unilog_written.clone(),
            }),
            source,
            channels,
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        let candump = open(CANDUMP)?;
        let mut session = Self {
            folder: folder.to_owned(),
            number,
            profile: profile.to_owned(),
            stem,
            recorder,
            unilog_written,
            candump,
            candump_written: 0,
            pending: Vec::new(),
            bus: bus.to_owned(),
            last_seal: 0.0,
            named_from_gps: false,
        };
        session.seal(0.0)?;
        Ok(session)
    }

    pub fn file_name(&self) -> String {
        format!("{}.{UNILOG}", self.stem)
    }

    pub fn bytes(&self) -> u64 {
        self.unilog_written.load(Ordering::SeqCst) + self.candump_written
    }

    pub fn frame(
        &mut self,
        micros: u64,
        frame: &Frame,
        first: Option<usize>,
        values: &[f32],
    ) -> io::Result<()> {
        candump_line(micros, &self.bus, frame, &mut self.pending);
        if let Some(first) = first {
            self.block(micros, first, values)?;
        }
        Ok(())
    }

    pub fn block(&mut self, micros: u64, first: usize, values: &[f32]) -> io::Result<()> {
        self.recorder
            .block(seconds(micros), first, values)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    pub fn marker(&mut self, micros: u64, text: &str) -> io::Result<()> {
        self.recorder
            .marker(seconds(micros), text)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    /// Seal when it is time to; returns whether it did.
    pub fn seal_if_due(&mut self, now_seconds: f64) -> io::Result<bool> {
        if now_seconds - self.last_seal < SEAL_EVERY {
            return Ok(false);
        }
        self.seal(now_seconds)?;
        Ok(true)
    }

    pub fn seal(&mut self, now_seconds: f64) -> io::Result<()> {
        self.recorder
            .flush()
            .map_err(|error| io::Error::other(error.to_string()))?;
        if !self.pending.is_empty() {
            let mut member = GzEncoder::new(Vec::new(), Compression::fast());
            member.write_all(&self.pending)?;
            let member = member.finish()?;
            self.candump.write_all(&member)?;
            self.candump.sync_data()?;
            self.candump_written += member.len() as u64;
            self.pending.clear();
        }
        self.write_sealed(&self.stem)?;
        self.last_seal = now_seconds;
        Ok(())
    }

    fn write_sealed(&self, stem: &str) -> io::Result<()> {
        let text = format!(
            "{UNILOG} {}\n{CANDUMP} {}\n",
            self.unilog_written.load(Ordering::SeqCst),
            self.candump_written
        );
        let path = self.folder.join(format!("{stem}.{SEALED}"));
        let fresh = self.folder.join(format!("{stem}.{SEALED}.new"));
        let mut file = File::create(&fresh)?;
        file.write_all(text.as_bytes())?;
        file.sync_data()?;
        std::fs::rename(fresh, path)
    }

    /// Put the date and time in the file names once the GPS gives them,
    /// since the Pi has no clock of its own.
    pub fn name_from(&mut self, wall: &Wall) -> io::Result<()> {
        let new = stem(self.number, &self.profile, Some(wall));
        // The new seal goes first, so a power cut part way leaves the old
        // names with the old seal or the new names with the new one.
        self.write_sealed(&new)?;
        for extension in [UNILOG, CANDUMP] {
            std::fs::rename(
                self.folder.join(format!("{}.{extension}", self.stem)),
                self.folder.join(format!("{new}.{extension}")),
            )?;
        }
        let _ = std::fs::remove_file(self.folder.join(format!("{}.{SEALED}", self.stem)));
        self.stem = new;
        self.named_from_gps = true;
        Ok(())
    }

    /// Finish both files properly, for a dash closed on purpose.
    pub fn finish(mut self, now_seconds: f64) -> io::Result<()> {
        self.seal(now_seconds)?;
        let sealed = self.folder.join(format!("{}.{SEALED}", self.stem));
        self.recorder
            .finish()
            .map_err(|error| io::Error::other(error.to_string()))?;
        std::fs::remove_file(sealed)
    }
}

/// Cut every file left by a power cut back to its last seal. Returns the
/// names of the files that had to be cut.
pub fn repair(folder: &Path) -> Vec<String> {
    let mut cut = Vec::new();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return cut;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(&format!(".{SEALED}.new")) {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let Some(stem) = name.strip_suffix(&format!(".{SEALED}")) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut whole = true;
        for line in text.lines() {
            let Some((extension, length)) = line.split_once(' ') else {
                whole = false;
                continue;
            };
            let Ok(length) = length.trim().parse::<u64>() else {
                whole = false;
                continue;
            };
            let file = folder.join(format!("{stem}.{extension}"));
            let Ok(meta) = std::fs::metadata(&file) else {
                continue;
            };
            if meta.len() > length {
                let done = OpenOptions::new()
                    .write(true)
                    .open(&file)
                    .and_then(|f| f.set_len(length).and_then(|()| f.sync_all()));
                match done {
                    Ok(()) => cut.push(format!("{stem}.{extension}")),
                    Err(_) => whole = false,
                }
            }
        }
        if whole {
            let _ = std::fs::remove_file(&path);
        }
    }
    cut.sort();
    cut
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::channels::tests::map;
    use ecuworkbench_core::ecu::live::Capture;
    use ecuworkbench_core::log::can::CanDocument;

    pub(crate) fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "unitune-dash-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn frame(rpm: u16) -> Frame {
        let [high, low] = rpm.to_be_bytes();
        Frame::new(1600, false, &[high, low, 0x03, 0xe8, 0x00, 0xfa, 0, 0])
    }

    #[test]
    fn a_power_cut_loses_only_what_came_after_the_last_seal() {
        let folder = scratch("cut");
        let map = map();
        let mut session = Session::start(&folder, "car", "test", &map.channels, "can0").unwrap();
        let mut values = Vec::new();
        for step in 0..300u64 {
            let micros = step * 20_000;
            let frame = frame(1000 + step as u16);
            let first = map.decode(&frame, &mut values);
            session.frame(micros, &frame, first, &values).unwrap();
            session.seal_if_due(seconds(micros)).unwrap();
        }
        // The last seal was at 4.0 s; the 0.98 s after it were never sealed.
        let name = session.file_name();
        let stem = name.strip_suffix(".unilog").unwrap().to_owned();
        // Power cut: the recorder is dropped unfinished, and half a block
        // of garbage lands after the sealed end, as a torn write might.
        drop(session);
        for extension in [UNILOG, CANDUMP] {
            let mut file = OpenOptions::new()
                .append(true)
                .open(folder.join(format!("{stem}.{extension}")))
                .unwrap();
            file.write_all(&[0x5a; 77]).unwrap();
        }
        let cut = repair(&folder);
        assert_eq!(cut.len(), 2, "{cut:?}");
        assert!(!folder.join(format!("{stem}.sealed")).exists());

        let capture =
            Capture::read(File::open(folder.join(format!("{stem}.unilog"))).unwrap()).unwrap();
        assert_eq!(capture.channels.len(), map.channels.len());
        let group = &capture.groups[0];
        assert_eq!(group.seconds.len(), 201, "frames up to the 4.0 s seal");
        assert_eq!(group.values[0], 1000.0);
        assert_eq!(group.values[200 * group.width], 1200.0);

        let can = CanDocument::from_reader_with(
            File::open(folder.join(format!("{stem}.candump.gz"))).unwrap(),
            "cut.candump.gz",
            true,
            &|| false,
        )
        .unwrap();
        let frames: Vec<_> = can.frames_with().unwrap().map(Result::unwrap).collect();
        // Frames go to the candump in whole seals: up to the 4.0 s one.
        assert_eq!(frames.len(), 201);
        assert_eq!(frames[200].time.literal, "4.000000");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn files_take_the_gps_time_and_number_on() {
        let folder = scratch("names");
        let map = map();
        let mut session = Session::start(&folder, "my car", "test", &map.channels, "can0").unwrap();
        assert_eq!(session.file_name(), "0001 my_car.unilog");
        session.marker(1_000, "Started").unwrap();
        session
            .name_from(&Wall {
                year: 2026,
                month: 12,
                day: 12,
                hour: 14,
                minute: 30,
                second: 0,
                utc: false,
            })
            .unwrap();
        session.seal(1.0).unwrap();
        assert_eq!(session.file_name(), "0001 my_car 2026-12-12 1430.unilog");
        session.finish(1.0).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "0001 my_car 2026-12-12 1430.candump.gz",
                "0001 my_car 2026-12-12 1430.unilog"
            ]
        );
        let next = Session::start(&folder, "car", "test", &map.channels, "can0").unwrap();
        assert_eq!(next.file_name(), "0002 car.unilog");
        let capture =
            Capture::read(File::open(folder.join("0001 my_car 2026-12-12 1430.unilog")).unwrap())
                .unwrap();
        assert_eq!(capture.markers, [(0.001, "Started".to_owned())]);
        assert!(!capture.cut_short);
        drop(next);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
