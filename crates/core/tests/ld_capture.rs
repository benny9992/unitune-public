//! A native M1 `.ld` log's named states, and the log written as a unitune
//! capture, through the production public readers; all bytes are invented
//! except in the optional test, which reads a real log when given one.
#[path = "support/synthetic_ld.rs"]
mod fixture;
use ecuworkbench_core::{
    ecu::{live::Capture, motec_m1::ld_as_capture},
    log::{LogDocument, NumericValue, SourceValidity},
};
use fixture::{ChannelSpec, build, build_with_states, put32};
use std::{
    io::Read,
    sync::{Arc, Mutex},
};

const CLOSED_LOOP: &[(i16, &str)] = &[(0, "Disabled"), (1, "Enabled")];
const WARNING: &[(i16, &str)] = &[(-2, "Limit"), (-1, "Active"), (0, "OK"), (1, "Disabled")];

fn channels() -> Vec<ChannelSpec<'static>> {
    vec![
        ChannelSpec {
            name: "Engine.Speed",
            unit: "rpm",
            rate: 10,
            tag: 7,
            samples: [800.0f32, 900.0, 1000.0, 1100.0].map(f32::to_bits).to_vec(),
            // The first sample is marked invalid.
            markers: vec![(0, 0), (1, 1)],
        },
        ChannelSpec {
            name: "Fuel.Closed Loop.Enable",
            unit: "",
            rate: 1,
            tag: 3,
            samples: vec![0, 1],
            markers: vec![(0, 0), (1, 0)],
        },
        ChannelSpec {
            name: "Ignition.Timing",
            unit: "dBTDC",
            rate: 10,
            tag: 7,
            samples: [10.5f32, 12.0, 15.0, 20.0].map(f32::to_bits).to_vec(),
            markers: vec![(0, 0), (1, 0)],
        },
        ChannelSpec {
            name: "Exhaust.Lambda.Warning",
            unit: "",
            rate: 1,
            tag: 3,
            samples: vec![(-2i16) as u16 as u32, 1],
            markers: vec![(0, 0), (1, 0)],
        },
    ]
}

fn synthetic() -> Vec<u8> {
    build_with_states(
        &channels(),
        &[(7, &[(0, "Off")]), (501, CLOSED_LOOP), (503, WARNING)],
    )
}

fn named(listed: &[(i16, &str)]) -> Vec<(i64, String)> {
    listed
        .iter()
        .map(|(value, name)| (i64::from(*value), (*name).to_owned()))
        .collect()
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// Detects names read from the wrong enumeration, a damaged table taken as
// good, and a log without a table refused instead of read without names.
#[test]
fn a_logs_own_table_names_its_state_channels_and_a_damaged_one_names_none() {
    let doc = LogDocument::from_motec_ld(&synthetic(), "states.ld").unwrap();
    let read = doc.channels();
    assert!(read[0].states().is_empty());
    assert_eq!(read[1].states(), named(CLOSED_LOOP));
    assert!(read[2].states().is_empty());
    assert_eq!(read[3].states(), named(WARNING));
    assert_eq!(read[3].numeric_at(0), Some(NumericValue::Finite(-2.0)));
    let details = doc.native_details().unwrap();
    assert_eq!(
        (
            details.device.as_str(),
            details.serial,
            details.date.as_str(),
            details.time.as_str(),
            details.comment.as_str()
        ),
        ("M1", 12345, "06/12/2026", "19:37:40", "coolant")
    );

    // A table of another version, or one whose count runs past it, is not
    // read; the log still opens, with numbers and no names.
    for damage in [(0x700, 2), (0x704, 4)] {
        let mut bytes = synthetic();
        put32(&mut bytes, damage.0, damage.1);
        let doc = LogDocument::from_motec_ld(&bytes, "damaged.ld").unwrap();
        assert!(
            doc.channels().iter().all(|c| c.states().is_empty()),
            "{damage:?}"
        );
        assert_eq!(doc.channels().len(), 4);
    }
    let plain = LogDocument::from_motec_ld(&build(&channels()), "plain.ld").unwrap();
    assert!(plain.channels().iter().all(|c| c.states().is_empty()));
}

// Detects dotted names left in, an angle turned a second time, invalid
// samples kept as numbers, channels not grouped by rate, and blocks out of
// time order.
#[test]
fn a_native_log_becomes_a_capture_named_and_laid_out_as_a_live_recording() {
    let doc = LogDocument::from_motec_ld(&synthetic(), "S1_12345.ld").unwrap();
    let file = Shared::default();
    let made = ld_as_capture(&doc, Box::new(file.clone())).unwrap();
    assert_eq!((made.channels, made.named, made.seconds), (4, 2, 1.0));
    let bytes = file.0.lock().unwrap().clone();
    let capture = Capture::read(&bytes[..]).unwrap();
    assert_eq!(
        capture.source,
        "MoTeC M1 12345, logged 06/12/2026 19:37:40 (coolant), from S1_12345.ld"
    );
    let listed: Vec<(&str, &str, f64)> = capture
        .channels
        .iter()
        .map(|c| (c.name.as_str(), c.unit.as_str(), c.rate_hz))
        .collect();
    assert_eq!(
        listed,
        [
            ("Engine Speed", "rpm", 10.0),
            ("Ignition Timing", "°BTDC", 10.0),
            ("Fuel Closed Loop Enable", "", 1.0),
            ("Exhaust Lambda Warning", "", 1.0),
        ]
    );
    assert_eq!(capture.channels[2].states, named(CLOSED_LOOP));
    assert_eq!(capture.channels[3].states, named(WARNING));
    assert!(capture.channels[0].states.is_empty());
    assert_eq!(capture.duration, 1.0);
    assert!(capture.markers.is_empty() && !capture.cut_short);

    let (fast, column) = capture.place(0).unwrap();
    assert_eq!((fast.first, fast.width, column), (0, 2, 0));
    assert_eq!(fast.seconds, [0.0, 0.1, 0.2, 0.3]);
    let speed: Vec<f32> = fast.values.iter().step_by(2).copied().collect();
    assert!(speed[0].is_nan(), "marked invalid in the log");
    assert_eq!(speed[1..], [900.0, 1000.0, 1100.0]);
    let timing: Vec<f32> = fast.values.iter().skip(1).step_by(2).copied().collect();
    assert_eq!(timing, [10.5, 12.0, 15.0, 20.0], "already before TDC");
    let (slow, _) = capture.place(3).unwrap();
    assert_eq!((slow.first, slow.width), (2, 2));
    assert_eq!(slow.seconds, [0.0, 1.0]);
    assert_eq!(slow.values, [0.0, -2.0, 1.0, 1.0]);

    // Every block in time order, as a live recording writes them.
    let mut plain = Vec::new();
    flate2::read::GzDecoder::new(&bytes[..])
        .read_to_end(&mut plain)
        .unwrap();
    let mut at = plain.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    let mut times = Vec::new();
    while at < plain.len() {
        let seconds = f64::from_le_bytes(plain[at..at + 8].try_into().unwrap());
        let width = u16::from_le_bytes(plain[at + 12..at + 14].try_into().unwrap());
        times.push(seconds);
        at += 14 + usize::from(width) * 4;
    }
    assert_eq!(times, [0.0, 0.0, 0.1, 0.2, 0.3, 1.0]);
}

// Detects a log with no readings written as an empty capture, which the
// Logs screen would refuse with a less useful message.
#[test]
fn a_log_with_no_readings_is_not_written() {
    let empty = vec![ChannelSpec {
        name: "Engine.Speed",
        unit: "rpm",
        rate: 10,
        tag: 7,
        samples: Vec::new(),
        markers: Vec::new(),
    }];
    let doc = LogDocument::from_motec_ld(&build(&empty), "empty.ld").unwrap();
    let error = ld_as_capture(&doc, Box::new(Shared::default())).unwrap_err();
    assert_eq!(error.message, "This log holds no readings.");
}

/// A real log, when one is given: `ECUWB_LD` names it, and `ECUWB_LD_OUT`
/// where the capture goes (beside the log, as `.unilog`, if not given).
/// Every value read back from the capture is checked against the log.
#[test]
fn optional_real_ld_capture() {
    let Some(path) = std::env::var_os("ECUWB_LD") else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    let out = std::env::var_os("ECUWB_LD_OUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| path.with_extension("unilog"));
    let doc =
        ecuworkbench_core::log::load_motec_log_with(&path, &|| false, &mut |_, _| {}).unwrap();
    let file = std::io::BufWriter::new(std::fs::File::create(&out).unwrap());
    let made = ld_as_capture(&doc, Box::new(file)).unwrap();
    let capture =
        Capture::read(std::io::BufReader::new(std::fs::File::open(&out).unwrap())).unwrap();
    assert!(!capture.cut_short);
    assert_eq!(capture.channels.len(), doc.channels().len());
    // The capture lists the log's channels fastest first, in the log's
    // order within a rate.
    let mut order: Vec<usize> = (0..doc.channels().len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(doc.channels()[i].sample_rate_hz()));
    let (mut values, mut invalid) = (0usize, 0usize);
    for (listed, &original) in order.iter().enumerate() {
        let source = &doc.channels()[original];
        let (group, column) = capture.place(listed).unwrap();
        let rate = f64::from(source.sample_rate_hz().unwrap());
        assert_eq!(capture.channels[listed].rate_hz, rate);
        assert_eq!(capture.channels[listed].states, source.states());
        for (sample, seconds) in group.seconds.iter().enumerate() {
            assert_eq!(*seconds, sample as f64 / rate);
            let got = group.values[sample * group.width + column];
            let valid = source.validity_at(sample) == Some(SourceValidity::NativeValid);
            match source.numeric_at(sample) {
                Some(NumericValue::Finite(value)) if valid => {
                    assert_eq!(got, value as f32, "{} at {sample}", source.name());
                }
                _ => {
                    assert!(got.is_nan(), "{} at {sample}", source.name());
                    invalid += 1;
                }
            }
            values += 1;
        }
    }
    println!(
        "{} -> {}: {} channels ({} with named states), {:.1} s, {values} values of which {invalid} are no reading, {} bytes",
        path.display(),
        out.display(),
        made.channels,
        made.named,
        made.seconds,
        std::fs::metadata(&out).unwrap().len()
    );
    println!("source: {}", capture.source);
    for channel in &capture.channels {
        println!(
            "  {:<50} {:<8} {:>4} Hz {}",
            channel.name,
            channel.unit,
            channel.rate_hz,
            match channel.states.len() {
                0 => String::new(),
                count => format!("{count} named states"),
            }
        );
    }
}
