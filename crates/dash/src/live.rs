//! What the screens show, kept up to date by one worker thread that takes
//! every CAN frame and GPS reading, decodes it, records it and seals the
//! recording.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::channels::ChannelMap;
use crate::clock::{Clock, Utc, seconds};
use crate::frame::Frame;
use crate::gps::{Reading, Status};
use crate::recording::Session;

/// Set when the system asks the dash to stop (shutdown, `systemctl stop`):
/// the worker finishes the recording and the window closes.
pub static STOP: AtomicBool = AtomicBool::new(false);

pub fn stopping() -> bool {
    STOP.load(Ordering::Relaxed)
}

pub enum Event {
    Can(u64, Frame),
    CanNote(String),
    Fix(u64, Reading),
    Gps(Status),
    /// The window closed: finish the recording and stop.
    Stop,
}

#[derive(Debug, Clone, Default)]
pub struct Recording {
    pub file: String,
    pub bytes: u64,
    pub error: Option<String>,
}

/// Everything the screens read, behind one lock.
#[derive(Debug, Clone)]
pub struct Live {
    pub values: Vec<f32>,
    /// When each channel last came, in microseconds; 0 for never.
    pub seen: Vec<u64>,
    pub now: u64,
    pub frames: u64,
    pub frames_per_second: f64,
    pub unknown_frames: u64,
    /// The last frame the DBC does not describe: its id, and whether it
    /// was an extended (29-bit) id.
    pub unknown_id: Option<(u32, bool)>,
    pub can_note: String,
    pub gps: Status,
    pub fix: Option<Reading>,
    pub utc: Option<Utc>,
    pub recording: Option<Recording>,
    /// Frames the CAN chip and Linux reported dropped since the start.
    pub missed: Option<(u64, u64)>,
    pub bitrate: Option<u32>,
    /// Files cut back to their last seal at this start.
    pub repaired: Vec<String>,
    /// Distance from GPS speed this power cycle, km.
    pub trip_km: f64,
}

impl Live {
    pub fn new(channels: usize) -> Self {
        Self {
            values: vec![f32::NAN; channels],
            seen: vec![0; channels],
            now: 0,
            frames: 0,
            frames_per_second: 0.0,
            unknown_frames: 0,
            unknown_id: None,
            can_note: String::new(),
            gps: Status::default(),
            fix: None,
            utc: None,
            recording: None,
            missed: None,
            bitrate: None,
            repaired: Vec::new(),
            trip_km: 0.0,
        }
    }

    /// A channel's value if it came in the last two seconds.
    pub fn fresh(&self, channel: usize) -> Option<f64> {
        let seen = *self.seen.get(channel)?;
        let value = *self.values.get(channel)?;
        (seen > 0 && self.now.saturating_sub(seen) < 2_000_000 && value.is_finite())
            .then_some(f64::from(value))
    }

    /// Whether any CAN channel has a live value.
    pub fn any_can(&self, can_channels: usize) -> bool {
        (0..can_channels).any(|channel| self.fresh(channel).is_some())
    }
}

/// Where the worker records, and what it reads.
pub struct Worker {
    pub map: Arc<ChannelMap>,
    pub live: Arc<Mutex<Live>>,
    pub clock: Clock,
    pub session: Option<Session>,
    pub interface: String,
}

impl Worker {
    /// Run until every sender has gone, then finish the recording.
    pub fn run(mut self, events: Receiver<Event>) {
        let mut values = Vec::new();
        let mut counted = (0u64, 0u64);
        let mut last_second = 0u64;
        let mut last_fix: Option<(u64, f64)> = None;
        let start_missed = self.missed();
        loop {
            let event = match events.recv_timeout(Duration::from_millis(100)) {
                _ if stopping() => Ok(Event::Stop),
                event => event,
            };
            let now = self.clock.micros();
            let shared = self.live.clone();
            let mut live = shared.lock().expect("live state");
            live.now = now;
            match event {
                Ok(Event::Can(micros, frame)) => {
                    live.frames += 1;
                    let first = self.map.decode(&frame, &mut values);
                    match first {
                        Some(first) => {
                            for (offset, value) in values.iter().enumerate() {
                                live.values[first + offset] = *value;
                                live.seen[first + offset] = micros;
                            }
                        }
                        None => {
                            live.unknown_frames += 1;
                            live.unknown_id = Some((frame.id, frame.extended));
                        }
                    }
                    drop(live);
                    let result = self
                        .session
                        .as_mut()
                        .map(|session| session.frame(micros, &frame, first, &values));
                    self.note(result);
                }
                Ok(Event::Fix(micros, reading)) => {
                    let first = self.map.gps_first;
                    for (offset, value) in reading.values().iter().enumerate() {
                        live.values[first + offset] = *value;
                        live.seen[first + offset] = micros;
                    }
                    if reading.speed_kmh.is_finite() {
                        if let Some((then, speed)) = last_fix {
                            let hours = (micros.saturating_sub(then)) as f64 / 3.6e9;
                            if hours < 1.0 / 3600.0 {
                                live.trip_km += (speed + reading.speed_kmh) / 2.0 * hours;
                            }
                        }
                        last_fix = Some((micros, reading.speed_kmh));
                    } else {
                        last_fix = None;
                    }
                    live.fix = Some(reading);
                    if let Some(utc) = reading.utc {
                        live.utc = Some(utc);
                    }
                    drop(live);
                    let mut result = self
                        .session
                        .as_mut()
                        .map(|session| session.block(micros, first, &reading.values()));
                    if let (Some(session), Some(utc), true) =
                        (self.session.as_mut(), reading.utc, reading.fix > 0)
                        && !session.named_from_gps
                    {
                        let wall = utc.wall();
                        let text = format!(
                            "GPS time {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
                            utc.year, utc.month, utc.day, utc.hour, utc.minute, utc.second
                        );
                        result = Some(
                            session
                                .marker(micros, &text)
                                .and_then(|()| session.name_from(&wall)),
                        );
                    }
                    self.note(result);
                }
                Ok(Event::Gps(status)) => {
                    let model = status.model.clone();
                    let had = live.gps.model.clone();
                    live.gps = status;
                    drop(live);
                    if let Some(model) = model.filter(|model| Some(model) != had.as_ref()) {
                        let result = self
                            .session
                            .as_mut()
                            .map(|session| session.marker(now, &format!("GPS: {model}")));
                        self.note(result);
                    }
                }
                Ok(Event::CanNote(note)) => {
                    live.can_note = note;
                    drop(live);
                }
                Err(RecvTimeoutError::Timeout) => drop(live),
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    drop(live);
                    if let Some(session) = self.session.take() {
                        let _ = session.finish(seconds(now));
                    }
                    return;
                }
            }
            if now.saturating_sub(last_second) >= 1_000_000 {
                let frames = self.live.lock().expect("live state").frames;
                let rate = (frames - counted.0) as f64 / ((now - counted.1) as f64 / 1e6);
                counted = (frames, now);
                last_second = now;
                let missed = self.missed().zip(start_missed).map(|(now, start)| {
                    (now.0.saturating_sub(start.0), now.1.saturating_sub(start.1))
                });
                let mut live = self.live.lock().expect("live state");
                live.frames_per_second = rate;
                live.missed = missed;
                if let Some(session) = &self.session {
                    live.recording = Some(Recording {
                        file: session.file_name(),
                        bytes: session.bytes(),
                        error: None,
                    });
                }
            }
            if let Some(session) = self.session.as_mut() {
                let result = session.seal_if_due(seconds(now)).map(|_| ());
                self.note(Some(result));
            }
        }
    }

    fn missed(&self) -> Option<(u64, u64)> {
        #[cfg(target_os = "linux")]
        {
            crate::socketcan::missed(&self.interface)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// A failed write stops the recording, so a full card does not stall
    /// the dash; the failure stays on show.
    fn note(&mut self, result: Option<std::io::Result<()>>) {
        if let Some(Err(error)) = result {
            let file = self.session.take().map(|session| session.file_name());
            self.live.lock().expect("live state").recording = Some(Recording {
                file: file.unwrap_or_default(),
                bytes: 0,
                error: Some(format!("Recording stopped: {error}")),
            });
        }
    }
}
