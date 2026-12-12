//! Live data from a connected ECU, and recordings of it.
//!
//! The same for every ECU: a plugin opens a [`LiveLink`], which hands over
//! blocks of values as they arrive. A [`Recorder`] writes those blocks to a
//! capture file, and [`Capture`] reads one back.

use std::io::{BufRead, Read, Write};

use serde::{Deserialize, Serialize};

use super::{EcuError, EcuResult};

/// One value the ECU can send while it runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveChannel {
    pub name: String,
    pub unit: String,
    /// How often this channel is sent, in samples a second.
    pub rate_hz: f64,
    /// What each value means, for a channel that holds one of a few named
    /// states (a warning that is OK, Active or Disabled). Empty for a
    /// plain number.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<(i64, String)>,
}

/// How to reach the ECU and how much to ask of it.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveOptions {
    /// Network address, with or without a port.
    pub address: String,
    /// No channel is asked for faster than this, whatever its own rate.
    pub max_rate_hz: f64,
}

/// A running connection to an ECU. Values arrive in blocks: the channels a
/// block covers are consecutive in [`LiveLink::channels`].
pub trait LiveLink: Send {
    fn channels(&self) -> &[LiveChannel];
    /// Wait up to `wait` for data and pass on each block that arrived:
    /// seconds since the connection started, the index of the block's first
    /// channel, and its values. A value the ECU marks invalid is NaN.
    fn read(
        &mut self,
        wait: std::time::Duration,
        sink: &mut dyn FnMut(f64, usize, &[f32]),
    ) -> EcuResult<()>;
    /// Stop the stream and let go of the ECU. Safe to call twice.
    fn close(&mut self);
    /// What the ECU has said in words since this was last asked, oldest
    /// first: its own warnings and notes, where it sends any.
    fn said(&mut self) -> Vec<Said> {
        Vec::new()
    }
    /// Read `length` bytes of what the ECU holds from `first`, on this
    /// connection, without stopping the stream. Nothing is changed.
    fn holds(
        &mut self,
        _first: u32,
        _length: usize,
        _notes: &mut Vec<String>,
    ) -> EcuResult<Vec<u8>> {
        Err(EcuError::not_supported(
            "This connection cannot read the ECU's values.",
        ))
    }
    /// Make a change [`super::TuneDocument::live_change`] worked out, on
    /// this connection, without stopping the stream. **This changes the
    /// ECU.** Every value is read before, to see the ECU holds what was
    /// expected, and read back after; nothing is saved in the ECU. `notes`
    /// gets the conversation with the ECU, for when it goes wrong.
    fn change(&mut self, _places: &[super::Place], _notes: &mut Vec<String>) -> EcuResult<()> {
        Err(EcuError::not_supported(
            "This connection cannot write to the ECU.",
        ))
    }
    /// Have the ECU save what it holds now, so it is still there after
    /// the ignition has been off. **This writes the ECU's permanent
    /// memory.** `keep` is what [`super::TuneDocument::live_keep`] worked
    /// out.
    fn keep(&mut self, _keep: &super::Keep, _notes: &mut Vec<String>) -> EcuResult<super::Kept> {
        Err(EcuError::not_supported(
            "This connection cannot save in the ECU.",
        ))
    }
}

/// A line of text the ECU sent of its own accord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub text: String,
    /// Meant for the tuner, such as a warning the tune raises, rather than
    /// the ECU's own housekeeping.
    pub for_tuner: bool,
}

const MAGIC: &str = "unitune capture 1";
/// File name ending of a capture.
pub const CAPTURE_EXTENSION: &str = "unilog";
const MAX_HEADER_BYTES: u64 = 16 * 1024 * 1024;
/// The "first channel" that says a block is a marker's text.
const MARKER: u32 = u32::MAX;
/// Largest capture read into memory, in values.
pub const MAX_CAPTURE_VALUES: usize = 400_000_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Header {
    format: String,
    /// What the recording came from, such as the ECU and its tune.
    source: String,
    channels: Vec<LiveChannel>,
}

/// Writes live blocks to a compressed capture file as they arrive.
pub struct Recorder {
    out: flate2::write::GzEncoder<Box<dyn Write + Send>>,
    channels: usize,
    /// Bytes handed to the file so far, before compression.
    pub written: u64,
    pub blocks: u64,
}

impl Recorder {
    pub fn new(
        out: Box<dyn Write + Send>,
        source: &str,
        channels: &[LiveChannel],
    ) -> EcuResult<Self> {
        let mut out = flate2::write::GzEncoder::new(out, flate2::Compression::fast());
        let header = serde_json::to_vec(&Header {
            format: MAGIC.to_owned(),
            source: source.to_owned(),
            channels: channels.to_vec(),
        })
        .map_err(|error| EcuError::invalid(error.to_string()))?;
        out.write_all(&header)
            .and_then(|()| out.write_all(b"\n"))
            .map_err(failed)?;
        Ok(Self {
            out,
            channels: channels.len(),
            written: header.len() as u64 + 1,
            blocks: 0,
        })
    }

    pub fn block(&mut self, seconds: f64, first: usize, values: &[f32]) -> EcuResult<()> {
        let inside = first
            .checked_add(values.len())
            .is_some_and(|end| end <= self.channels);
        let (Ok(first), Ok(count), true) =
            (u32::try_from(first), u16::try_from(values.len()), inside)
        else {
            return Err(EcuError::invalid(
                "A live block does not fit the channel list.",
            ));
        };
        let mut record = Vec::with_capacity(14 + values.len() * 4);
        record.extend(seconds.to_le_bytes());
        record.extend(first.to_le_bytes());
        record.extend(count.to_le_bytes());
        for value in values {
            record.extend(value.to_le_bytes());
        }
        self.out.write_all(&record).map_err(failed)?;
        self.written += record.len() as u64;
        self.blocks += 1;
        Ok(())
    }

    /// Note a moment in the recording, such as "hesitation here".
    pub fn marker(&mut self, seconds: f64, text: &str) -> EcuResult<()> {
        // A marker is a block whose first channel is past any real one and
        // whose "values" are the text, padded to whole values.
        let mut bytes: Vec<u8> = text.bytes().take(400).collect();
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        let mut record = Vec::with_capacity(14 + bytes.len());
        record.extend(seconds.to_le_bytes());
        record.extend(MARKER.to_le_bytes());
        record.extend(((bytes.len() / 4) as u16).to_le_bytes());
        record.extend(bytes);
        self.out.write_all(&record).map_err(failed)?;
        self.written += record.len() as u64;
        Ok(())
    }

    /// Push everything recorded so far out to the file, so that a crash
    /// from here on loses nothing before this point.
    pub fn flush(&mut self) -> EcuResult<()> {
        self.out.flush().map_err(failed)
    }

    /// Finish the file. A capture that is not finished may lose its end.
    pub fn finish(self) -> EcuResult<()> {
        self.out
            .finish()
            .and_then(|mut out| out.flush())
            .map_err(failed)
    }
}

fn failed(error: std::io::Error) -> EcuError {
    EcuError::unavailable(format!("The capture file could not be written: {error}"))
}

/// The blocks of one kind in a capture: the same consecutive channels,
/// sampled together each time.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureGroup {
    pub first: usize,
    pub width: usize,
    pub seconds: Vec<f64>,
    /// `width` values for each entry of `seconds`, one sample after another.
    pub values: Vec<f32>,
}

/// A capture read back into memory.
#[derive(Debug, Clone, PartialEq)]
pub struct Capture {
    pub source: String,
    pub channels: Vec<LiveChannel>,
    pub groups: Vec<CaptureGroup>,
    /// Moments noted while recording: when, and what was written.
    pub markers: Vec<(f64, String)>,
    pub duration: f64,
    /// The file ended part way through a block, as after a crash or a
    /// pulled plug. Everything before that is kept.
    pub cut_short: bool,
}

impl Capture {
    /// Whether these first bytes of a file look like a capture.
    pub fn looks_like(head: &[u8]) -> bool {
        head.starts_with(&[0x1f, 0x8b])
    }

    pub fn read(source: impl Read) -> EcuResult<Self> {
        let bad = |what: &str| EcuError::invalid(format!("This is not a unitune capture: {what}."));
        let mut input = std::io::BufReader::new(flate2::read::GzDecoder::new(source));
        let mut line = Vec::new();
        input
            .by_ref()
            .take(MAX_HEADER_BYTES)
            .read_until(b'\n', &mut line)
            .map_err(|_| bad("it does not open"))?;
        let header: Header =
            serde_json::from_slice(&line).map_err(|_| bad("its first line is not a header"))?;
        if header.format != MAGIC {
            return Err(bad("it is a different kind or version"));
        }
        let mut capture = Self {
            source: header.source,
            channels: header.channels,
            groups: Vec::new(),
            markers: Vec::new(),
            duration: 0.0,
            cut_short: false,
        };
        let mut by_first = std::collections::BTreeMap::new();
        let mut total = 0usize;
        let mut head = [0u8; 14];
        let mut body = Vec::new();
        loop {
            match read_whole(&mut input, &mut head) {
                Filled::Yes => {}
                Filled::Nothing => break,
                Filled::Part => {
                    capture.cut_short = true;
                    break;
                }
            }
            let seconds = f64::from_le_bytes(head[..8].try_into().expect("eight bytes"));
            let first = u32::from_le_bytes(head[8..12].try_into().expect("four bytes"));
            let width = usize::from(u16::from_le_bytes(
                head[12..].try_into().expect("two bytes"),
            ));
            if first == MARKER && seconds.is_finite() {
                body.resize(width * 4, 0);
                if !matches!(read_whole(&mut input, &mut body), Filled::Yes) && width > 0 {
                    capture.cut_short = true;
                    break;
                }
                let text: Vec<u8> = body.iter().copied().take_while(|byte| *byte != 0).collect();
                capture.markers.push((
                    seconds.max(0.0),
                    String::from_utf8_lossy(&text).into_owned(),
                ));
                capture.duration = capture.duration.max(seconds);
                continue;
            }
            let first = first as usize;
            if first + width > capture.channels.len() || !seconds.is_finite() || seconds < 0.0 {
                return Err(bad("a block does not fit its channel list"));
            }
            body.resize(width * 4, 0);
            if !matches!(read_whole(&mut input, &mut body), Filled::Yes) && width > 0 {
                capture.cut_short = true;
                break;
            }
            total += width;
            if total > MAX_CAPTURE_VALUES {
                return Err(EcuError::unavailable(
                    "This capture is too long to open in one piece.",
                ));
            }
            let index = *by_first.entry((first, width)).or_insert_with(|| {
                capture.groups.push(CaptureGroup {
                    first,
                    width,
                    seconds: Vec::new(),
                    values: Vec::new(),
                });
                capture.groups.len() - 1
            });
            let group = &mut capture.groups[index];
            group.seconds.push(seconds);
            group.values.extend(
                body.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|bytes| f32::from_le_bytes(*bytes)),
            );
            capture.duration = capture.duration.max(seconds);
        }
        Ok(capture)
    }

    /// The group that carries a channel and the channel's place in it.
    pub fn place(&self, channel: usize) -> Option<(&CaptureGroup, usize)> {
        self.groups
            .iter()
            .find(|group| (group.first..group.first + group.width).contains(&channel))
            .map(|group| (group, channel - group.first))
    }
}

enum Filled {
    Yes,
    Nothing,
    Part,
}

fn read_whole(input: &mut impl Read, buffer: &mut [u8]) -> Filled {
    let mut done = 0;
    while done < buffer.len() {
        match input.read(&mut buffer[done..]) {
            Ok(0) | Err(_) => break,
            Ok(count) => done += count,
        }
    }
    if done == buffer.len() {
        Filled::Yes
    } else if done == 0 {
        Filled::Nothing
    } else {
        Filled::Part
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn channels() -> Vec<LiveChannel> {
        [
            "Engine Speed",
            "Inlet Manifold Pressure",
            "Coolant Temperature",
        ]
        .iter()
        .map(|name| LiveChannel {
            name: (*name).to_owned(),
            unit: "x".to_owned(),
            rate_hz: 20.0,
            states: Vec::new(),
        })
        .collect()
    }

    #[test]
    fn a_capture_reads_back_what_was_recorded_and_survives_a_cut_end() {
        let file = Shared::default();
        let mut recorder = Recorder::new(Box::new(file.clone()), "test car", &channels()).unwrap();
        recorder.block(0.0, 0, &[900.0, 40.0]).unwrap();
        recorder.block(0.02, 2, &[81.5]).unwrap();
        recorder.block(0.05, 0, &[950.0, f32::NAN]).unwrap();
        recorder.marker(0.03, "hesitation here").unwrap();
        assert!(
            recorder.block(0.1, 2, &[1.0, 2.0]).is_err(),
            "past the list"
        );
        assert_eq!(recorder.blocks, 3);
        recorder.finish().unwrap();
        let bytes = file.0.lock().unwrap().clone();
        assert!(Capture::looks_like(&bytes));

        let capture = Capture::read(&bytes[..]).unwrap();
        assert_eq!(capture.source, "test car");
        assert_eq!(capture.channels, channels());
        assert_eq!(capture.groups.len(), 2);
        assert_eq!(capture.duration, 0.05);
        assert_eq!(capture.markers, [(0.03, "hesitation here".to_owned())]);
        assert!(!capture.cut_short);
        let (group, column) = capture.place(1).unwrap();
        assert_eq!((group.first, group.width, column), (0, 2, 1));
        assert_eq!(group.seconds, [0.0, 0.05]);
        assert_eq!(group.values[1], 40.0);
        assert!(group.values[3].is_nan());
        assert_eq!(capture.place(2).unwrap().0.values, [81.5]);

        // Never finished, as after a crash: everything up to the last
        // flush is read back, and what came after it is all that is lost.
        let file = Shared::default();
        let mut recorder = Recorder::new(Box::new(file.clone()), "cut", &channels()).unwrap();
        for step in 0..2010 {
            recorder
                .block(f64::from(step) * 0.01, 0, &[1.0, 2.0])
                .unwrap();
            if step == 1999 {
                recorder.flush().unwrap();
            }
        }
        let bytes = file.0.lock().unwrap().clone();
        std::mem::forget(recorder);
        let capture = Capture::read(&bytes[..]).unwrap();
        assert!(capture.groups[0].seconds.len() >= 2000);
        // A file torn part way through a write still opens.
        let capture = Capture::read(&bytes[..bytes.len() - 7]).unwrap();
        assert!(capture.groups[0].seconds.len() > 1000);

        assert!(Capture::read(&b"not a capture"[..]).is_err());
    }
}
