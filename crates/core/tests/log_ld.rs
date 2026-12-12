//! Native behavior through the production public reader; all bytes are invented.
#[path = "support/synthetic_ld.rs"]
mod fixture;
use ecuworkbench_core::log::{
    LogDocument, LogFormat, NumericValue, SourceValidity, load_motec_log_with,
};
use fixture::{ChannelSpec, build, get32, put16, put32, synthetic_ld};
use std::{
    cell::Cell,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

// Detects sentinel inclusion, lost full names, eager CSV-like arrays and unequal-grid pairing.
#[test]
fn native_channels_keep_original_bytes_independent_clocks_and_validity() {
    let bytes = synthetic_ld();
    let doc = LogDocument::from_motec_ld(&bytes, "invented.ld")
        .expect("native reader must accept supported neutral M1 profile");
    assert_eq!(doc.format(), LogFormat::NativeM1Ld);
    assert_eq!(doc.source_bytes(), bytes);
    assert_eq!(doc.channels().len(), 2);
    assert!(doc.times().is_empty());
    assert_eq!(doc.channels()[0].name(), "Synthetic Engine Speed");
    assert_eq!(doc.channels()[1].unit(), "kPa");
    assert_ne!(doc.channels()[0].id(), doc.channels()[1].id());
    assert!(doc.channels()[0].values().is_empty());
    assert_eq!(doc.channels()[0].sample_count(), 4);
    assert_eq!(doc.channels()[1].sample_rate_hz(), Some(5));
    assert_eq!(doc.native_reference_rate_hz(), Some(10));
    assert_eq!(doc.row_count(), 5);
    assert_eq!(doc.row_seconds(4), Some(0.4));
    assert_eq!(doc.row_seconds(5), None);
    assert_eq!(doc.sample_seconds(1, 2), Some(0.4));
    assert_eq!(doc.sample_seconds(1, 3), None);
    assert_eq!(doc.sample_index_at_row(1, 1), None);
    assert_eq!(doc.sample_index_at_row(1, 2), Some(1));
    assert_eq!(doc.sample_index_at_row(0, 4), None);
    assert_eq!(
        doc.channels()[0].numeric_at(1),
        Some(NumericValue::Finite(1500.0))
    );
    assert_eq!(
        doc.channels()[1].sample(0).unwrap().numeric(),
        NumericValue::Finite(90.0)
    );
    assert_eq!(
        doc.channels()[1].sample(0).unwrap().source_validity(),
        SourceValidity::NativeInvalid
    );
    assert_eq!(
        doc.channels()[1].validity_at(1),
        Some(SourceValidity::NativeValid)
    );
    assert_eq!(doc.channels()[1].numeric_at(3), None);
    assert!(doc.row_source_record(0).is_none());
    let clone = doc.clone();
    assert!(std::ptr::eq(
        doc.source_bytes().as_ptr(),
        clone.source_bytes().as_ptr()
    ));
    assert_eq!(bytes, synthetic_ld());
}

// Detects interpreting all four encodings as unsigned or losing nonfinite and signed zero.
#[test]
fn native_storage_types_decode_raw_signed_values_without_numeric_coercion() {
    let specs = [
        ChannelSpec {
            name: "Enum",
            unit: "",
            rate: 1,
            tag: 3,
            samples: vec![(-2i16) as u16 as u32, 32767],
            markers: vec![(0, 0), (1, 0)],
        },
        ChannelSpec {
            name: "Signed",
            unit: "rpm",
            rate: 1,
            tag: 5,
            samples: vec![i32::MIN as u32, i32::MAX as u32],
            markers: vec![(0, 0), (1, 0)],
        },
        ChannelSpec {
            name: "Unsigned",
            unit: "count",
            rate: 1,
            tag: 6,
            samples: vec![0, u32::MAX],
            markers: vec![(0, 0), (1, 0)],
        },
        ChannelSpec {
            name: "Float",
            unit: "ratio",
            rate: 1,
            tag: 7,
            samples: vec![
                (-0.0f32).to_bits(),
                f32::NAN.to_bits(),
                f32::INFINITY.to_bits(),
            ],
            markers: vec![(0, 0), (1, 0)],
        },
    ];
    let doc = LogDocument::from_motec_ld(&build(&specs), "types.ld").unwrap();
    assert_eq!(
        doc.channels()[0].numeric_at(0),
        Some(NumericValue::Finite(-2.0))
    );
    assert_eq!(
        doc.channels()[1].numeric_at(0),
        Some(NumericValue::Finite(-2147483648.0))
    );
    assert_eq!(
        doc.channels()[1].numeric_at(1),
        Some(NumericValue::Finite(2147483647.0))
    );
    assert_eq!(
        doc.channels()[2].numeric_at(1),
        Some(NumericValue::Finite(4294967295.0))
    );
    let NumericValue::Finite(zero) = doc.channels()[3].numeric_at(0).unwrap() else {
        panic!("signed zero lost")
    };
    assert!(zero.is_sign_negative());
    assert_eq!(doc.channels()[3].sample(0).unwrap().literal(), "-0");
    assert_eq!(
        doc.channels()[3].numeric_at(1),
        Some(NumericValue::NonFinite)
    );
    assert_eq!(doc.channels()[3].sample(2).unwrap().literal(), "inf");
}

// Detects treating held finite values as valid, wrong half-open ranges or duplicate transitions.
#[test]
fn native_marker_transitions_preserve_invalid_payloads_and_duplicate_boundaries() {
    let doc = LogDocument::from_motec_ld(
        &build(&[ChannelSpec {
            name: "Held",
            unit: "ratio",
            rate: 5,
            tag: 7,
            samples: vec![123f32.to_bits(); 6],
            markers: vec![(0, 0), (1, 1), (0, 3), (1, 3), (0, 4), (1, 6)],
        }]),
        "held.ld",
    )
    .unwrap();
    assert_eq!(
        (0..6)
            .map(|i| doc.channels()[0].validity_at(i).unwrap())
            .collect::<Vec<_>>(),
        vec![
            SourceValidity::NativeInvalid,
            SourceValidity::NativeValid,
            SourceValidity::NativeValid,
            SourceValidity::NativeValid,
            SourceValidity::NativeInvalid,
            SourceValidity::NativeInvalid
        ]
    );
    assert_eq!(
        doc.channels()[0].numeric_at(5),
        Some(NumericValue::Finite(123.0))
    );
}

// Detects rounding a slower channel onto a reference tick and excluding its final duration.
#[test]
fn native_nondivisor_rates_use_exact_integer_intersections_and_ceiling_duration() {
    let doc = LogDocument::from_motec_ld(
        &build(&[
            ChannelSpec {
                name: "Three",
                unit: "",
                rate: 3,
                tag: 7,
                samples: vec![0],
                markers: vec![(0, 0), (1, 0)],
            },
            ChannelSpec {
                name: "Two",
                unit: "",
                rate: 2,
                tag: 7,
                samples: vec![0, 0],
                markers: vec![(0, 0), (1, 0)],
            },
        ]),
        "rates.ld",
    )
    .unwrap();
    assert_eq!(doc.row_count(), 3);
    assert_eq!(doc.row_seconds(2), Some(2.0 / 3.0));
    assert_eq!(doc.sample_seconds(1, 1), Some(0.5));
    assert_eq!(doc.sample_index_at_row(1, 0), Some(0));
    assert_eq!(doc.sample_index_at_row(1, 1), None);
    assert_eq!(doc.sample_index_at_row(1, 2), None);
}

fn reject(bytes: &[u8], code: &str) {
    let failure = LogDocument::from_motec_ld(bytes, "damaged.ld").unwrap_err();
    assert_eq!(failure.code(), code, "{failure}");
}
// Detects relaxing narrow identity-scale profile or accepting an unrelated LD family.
#[test]
fn native_unknown_family_storage_or_scale_is_explicitly_rejected() {
    let original = synthetic_ld();
    let first = get32(&original, 8);
    for offset in [first + 24, first + 26, first + 28, first + 30] {
        let mut bytes = original.clone();
        put16(&mut bytes, offset, 2);
        reject(&bytes, "LD_UNSUPPORTED");
    }
    let mut bytes = original.clone();
    bytes[0x4a] = b'A';
    reject(&bytes, "LD_UNSUPPORTED");
    let mut bytes = original.clone();
    put16(&mut bytes, first + 18, 99);
    reject(&bytes, "LD_UNSUPPORTED");
    let mut bytes = original;
    put16(&mut bytes, first + 20, 2);
    reject(&bytes, "LD_UNSUPPORTED");
}

// Detects trusting overlapping/out-of-file pointers, back links, wrong counts or truncated data.
#[test]
fn native_structure_rejects_pointer_overlap_cycles_and_incomplete_payloads() {
    let original = synthetic_ld();
    let first = get32(&original, 8);
    let second = get32(&original, first + 4);
    let sentinel = get32(&original, second + 4);
    let validity = first + 124;
    let properties = get32(&original, first + 0x78);
    let mutations = [
        (0x24, 0x6e1),
        (first, 4),
        (first + 4, first as u32),
        (first + 8, get32(&original, 12) as u32 - 4),
        (first + 0x74, first as u32),
        (first + 0x78, (validity + 20) as u32),
        (validity + 8, (validity + 43) as u32),
        (properties + 2, (properties + 69) as u32),
        (sentinel + 8, original.len() as u32 - 4),
    ];
    for (at, value) in mutations {
        let mut bytes = original.clone();
        put32(&mut bytes, at, value);
        reject(&bytes, "LD_STRUCTURE");
    }
    let mut bytes = original.clone();
    put16(&mut bytes, 0x56, 2);
    reject(&bytes, "LD_STRUCTURE");
    reject(&original[..original.len() - 1], "LD_STRUCTURE");
}

// Detects unknown validity states, missing transitions, rate mismatch and markers beyond the samples.
#[test]
fn native_malformed_validity_and_properties_never_publish_partial_channels() {
    let original = synthetic_ld();
    let first = get32(&original, 8);
    let validity = first + 124;
    let properties = get32(&original, first + 0x78);
    for (at, value) in [
        (validity + 2, 11),
        (validity + 44, 2),
        (validity + 44, 1),
        (validity + 50, 0),
    ] {
        let mut bytes = original.clone();
        put16(&mut bytes, at, value);
        reject(&bytes, "LD_STRUCTURE");
    }
    let mut bytes = original.clone();
    put32(&mut bytes, validity + 52, 99);
    reject(&bytes, "LD_STRUCTURE");
    let mut bytes = original.clone();
    put32(&mut bytes, properties + 70, 2);
    reject(&bytes, "LD_UNSUPPORTED");
    let mut bytes = original;
    put16(&mut bytes, properties + 70 + 14, u16::MAX);
    reject(&bytes, "LD_STRUCTURE");
}

struct TempLog(PathBuf);
impl TempLog {
    fn new(extension: &str, bytes: &[u8]) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "ecu-native-{}-{}.{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed),
            extension
        ));
        std::fs::write(&path, bytes).unwrap();
        Self(path)
    }
}
impl Drop for TempLog {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
// Detects routing binary bytes through the CSV parser and unsupported extension fallback guessing.
#[test]
fn generic_log_loader_dispatches_by_explicit_extension_and_retains_csv_contract() {
    let bytes = synthetic_ld();
    let file = TempLog::new("LD", &bytes);
    let mut progress = vec![];
    let doc = load_motec_log_with(&file.0, &|| false, &mut |read, total| {
        progress.push((read, total))
    })
    .unwrap();
    assert_eq!(doc.format(), LogFormat::NativeM1Ld);
    assert_eq!(doc.source_bytes(), bytes);
    assert_eq!(
        progress.last(),
        Some(&(bytes.len() as u64, bytes.len() as u64))
    );
    let csv = TempLog::new(
        "csv",
        b"Format,MoTeC CSV File\nTime,RPM\ns,rpm\n0,1000\n0.2,2000\n",
    );
    let doc = load_motec_log_with(&csv.0, &|| false, &mut |_, _| {}).unwrap();
    assert_eq!(doc.format(), LogFormat::MotecCsv);
    assert_eq!(doc.channels()[0].sample(1).unwrap().literal(), "2000");
    assert_eq!(
        doc.channels()[0].validity_at(1),
        Some(SourceValidity::Unknown)
    );
    assert_eq!(doc.row_seconds(1), Some(0.2));
    assert_eq!(doc.sample_index_at_row(0, 1), Some(1));
    let wrong = TempLog::new("bin", &bytes);
    assert_eq!(
        load_motec_log_with(&wrong.0, &|| false, &mut |_, _| {})
            .unwrap_err()
            .code(),
        "LOG_FORMAT"
    );
}

// Detects an importer ignoring cancellation before read or during the metadata parse.
#[test]
fn native_loader_cancellation_never_returns_a_document() {
    let file = TempLog::new("ld", &synthetic_ld());
    assert_eq!(
        load_motec_log_with(&file.0, &|| true, &mut |_, _| {})
            .unwrap_err()
            .code(),
        "LD_CANCELLED"
    );
    let calls = Cell::new(0usize);
    let result = load_motec_log_with(
        &file.0,
        &|| {
            calls.set(calls.get() + 1);
            calls.get() > 5
        },
        &mut |_, _| {},
    );
    assert_eq!(result.unwrap_err().code(), "LD_CANCELLED");
}

// Detects bounds bypass before file interpretation and an unbounded display reference grid.
#[test]
fn native_source_and_navigation_budgets_reject_without_clipping() {
    reject(&vec![0; 256 * 1024 * 1024 + 1], "LD_LIMIT");
    let bytes = build(&[ChannelSpec {
        name: "Long",
        unit: "",
        rate: 1,
        tag: 3,
        samples: vec![0; 16_000_001],
        markers: vec![(0, 0), (1, 0)],
    }]);
    reject(&bytes, "LD_LIMIT");
}
