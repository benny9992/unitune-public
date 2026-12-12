//! Playing a CAN dump as if it came off the bus, at its own pace, for
//! trying the dash on a PC. (At the desk on the Pi, can-utils' `canplayer`
//! plays the dump into a virtual CAN port instead, so the dash reads it
//! through SocketCAN just as it reads the car.)

use std::fs::File;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use ecuworkbench_core::log::can::CanDocument;

use crate::clock::Clock;
use crate::frame::Frame;
use crate::live::Event;

pub fn open(path: &Path) -> Result<CanDocument, String> {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase());
    if extension.as_deref() == Some("unilog") {
        return Err(
            "that is a .unilog; the dash plays CAN dumps (candump's .log, or .log.gz)".into(),
        );
    }
    let mut head = [0u8; 2];
    let gzip = {
        use std::io::Read;
        let mut file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
        file.read(&mut head).map_err(|error| error.to_string())? == 2 && head == [0x1f, 0x8b]
    };
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    CanDocument::from_reader_with(file, name, gzip, &|| false).map_err(|error| error.to_string())
}

/// Play every frame at the gaps it was recorded with, `speed` times as
/// fast, again from the start each time if `again` is set.
pub fn run(path: std::path::PathBuf, again: bool, speed: f64, clock: Clock, events: Sender<Event>) {
    let _ = events.send(Event::CanNote(format!("Opening {}.", path.display())));
    let document = match open(&path) {
        Ok(document) => document,
        Err(error) => {
            let _ = events.send(Event::CanNote(format!(
                "The dump could not be read: {error}"
            )));
            return;
        }
    };
    let speed = if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        1.0
    };
    loop {
        let _ = events.send(Event::CanNote(format!("Playing {}.", path.display())));
        let Ok(frames) = document.frames_with() else {
            return;
        };
        let started = Instant::now();
        let mut first = None;
        for frame in frames.flatten() {
            let Ok(stamp) = frame.time.literal.parse::<f64>() else {
                continue;
            };
            let at = (stamp - *first.get_or_insert(stamp)).max(0.0) / speed;
            let wait = Duration::from_secs_f64(at).saturating_sub(started.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
            let frame = Frame::new(frame.frame_id, frame.extended, &frame.payload);
            if events.send(Event::Can(clock.micros(), frame)).is_err() {
                return;
            }
        }
        if !again {
            let _ = events.send(Event::CanNote("The dump has played to its end.".into()));
            return;
        }
    }
}
