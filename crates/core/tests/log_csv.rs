use ecuworkbench_core::log::{
    LogDocument, LogMetadataKind, NumericValue, SourceValidity, load_motec_csv, load_motec_csv_with,
};
use sha2::Digest;
use std::{cell::Cell, fs, io::Write};

fn sample(body: &str) -> Vec<u8> {
    format!("Format,MoTeC CSV File\nTime,RPM\ns,rpm\n{body}").into_bytes()
}
fn rejected(bytes: &[u8], code: &str, record: Option<usize>, column: Option<usize>) {
    let failure =
        LogDocument::from_motec_csv(bytes, "synthetic.csv").expect_err("must reject whole source");
    assert_eq!(failure.code(), code, "{failure}");
    assert_eq!(failure.record(), record, "{failure}");
    assert_eq!(failure.column(), column, "{failure}");
    assert!(failure.to_string().contains(code));
}

// Defect: rejecting a supported literal export or losing byte/field/source-row evidence.
#[test]
fn supported_literal_csv_retains_bytes_fields_and_common_source_grid() {
    let bytes = b"\xef\xbb\xbf\"Format\",\"MoTeC CSV File\"\r\n\"Origin Time\",\"170.130\",\"s\"\r\n\"Time\",\"Engine, Speed\",\"He said \"\"yes\"\"\"\r\n\"s\",\"rpm\",\"\"\r\n\r\n0.000,001,\"first\r\nsecond\"\r\n0.100,-0.0,\"\"";
    let log = LogDocument::from_motec_csv(bytes, "literal.csv").expect("supported literal CSV");
    assert_eq!(log.source_bytes(), bytes);
    assert_eq!(log.source_name(), "literal.csv");
    assert_eq!(log.row_count(), 2);
    assert_eq!(log.channels()[0].name(), "Engine, Speed");
    assert_eq!(log.channels()[0].unit(), "rpm");
    assert_eq!(log.channels()[1].name(), "He said \"yes\"");
    assert_eq!(log.channels()[1].values()[0].literal(), "first\r\nsecond");
    assert_eq!(log.channels()[0].values()[0].literal(), "001");
    assert_eq!(log.times()[0].literal(), "0.000");
    assert_eq!(log.times()[1].approximate_seconds(), Some(0.1));
    assert_eq!(log.row_source_record(0), Some(6));
    assert_eq!(log.row_source_record(1), Some(7));
    assert_eq!(log.metadata()[1].fields(), &["Origin Time", "170.130", "s"]);
    assert_eq!(log.metadata()[2].kind(), LogMetadataKind::ChannelNames);
    assert!(std::ptr::eq(log.source_bytes(), log.clone().source_bytes()));
    assert!(std::ptr::eq(log.channels(), log.clone().channels()));
}

// Defect: accepting unterminated, embedded or trailing-content quote syntax.
#[test]
fn malformed_quoting_is_a_located_whole_import_error() {
    for row in ["0,\"open", "0,un\"quoted\n", "0,\"closed\"tail\n"] {
        rejected(&sample(row), "CSV_SYNTAX", Some(4), Some(1));
    }
}

// Defect: padding/discarding cells or accepting malformed/duplicate/backward time.
#[test]
fn malformed_time_is_a_located_whole_import_error() {
    for time in [
        "NaN", "Infinity", " 0", "0 ", ".", "1e", "1e1025", "1e-1025",
    ] {
        rejected(
            &sample(&format!("{time},1\n")),
            "CSV_TIME",
            Some(4),
            Some(0),
        );
    }
    for rows in ["0,1\n+0.0,2\n", "1,1\n0.9,2\n", "-0,1\n0,2\n"] {
        rejected(&sample(rows), "CSV_TIME", Some(5), Some(0));
    }
}

// Defect: signed exponent overflow panics instead of returning a typed import failure.
#[test]
fn hostile_signed_exponents_return_typed_errors_without_panicking() {
    for time in [
        "1e-2147483648",
        "1.1e-2147483648",
        "1e2147483647",
        "1e99999999999999999999999",
    ] {
        rejected(
            &sample(&format!("{time},1\n")),
            "CSV_TIME",
            Some(4),
            Some(0),
        );
    }
}

// Defect: silently padding a short row or discarding extra source observations.
#[test]
fn malformed_width_is_a_located_whole_import_error() {
    for row in ["0\n", "0,1,2\n", "0,1\n\n"] {
        let record = if row.starts_with("0,1\n") { 5 } else { 4 };
        rejected(&sample(row), "CSV_ROW_WIDTH", Some(record), None);
    }
}

// Defect: using rounded f64 comparisons to reject valid exact neighbors or accept duplicates.
#[test]
fn exact_neighbor_timestamps_survive_binary_float_collapse_and_extreme_coordinates() {
    let log = LogDocument::from_motec_csv(
        &sample("9007199254740992,1\n9007199254740993,2\n"),
        "neighbor.csv",
    )
    .unwrap();
    assert!(log.times()[0] < log.times()[1]);
    assert_eq!(
        log.times()[0].approximate_seconds(),
        log.times()[1].approximate_seconds()
    );
    assert_eq!(log.times()[1].literal(), "9007199254740993");
    let tiny = LogDocument::from_motec_csv(
        &sample("-1e1024,1\n-.005,2\n-0.0,3\n+1e-1024,4\n.1,5\n1e1024,6\n"),
        "extreme.csv",
    )
    .unwrap();
    assert!(tiny.times().windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(tiny.times()[0].approximate_seconds(), None);
    assert_eq!(tiny.times()[3].approximate_seconds(), None);
    assert_eq!(tiny.times()[5].approximate_seconds(), None);
    rejected(
        &sample("1.00000000000000000000001,1\n1.000000000000000000000010,2\n"),
        "CSV_TIME",
        Some(5),
        Some(0),
    );
    let neighbors = LogDocument::from_motec_csv(
        &sample("1.00000000000000000000001,1\n1.00000000000000000000002,2\n"),
        "decimal-neighbor.csv",
    )
    .unwrap();
    assert!(neighbors.times()[0] < neighbors.times()[1]);
}

// Defect: conflating blanks/nonfinite/overflow/underflow and finite values or merging names.
#[test]
fn numeric_classification_identity_and_unknown_validity_preserve_literals() {
    let bytes = b"Format,MoTeC CSV File\nTime,,,Valid\ns,,%Trim,flag\n0,,1e999,NaN\n1,-0.0,1e-999,Infinity\n2,001,--, 1\n3,1_000,0x10,-inf\n";
    let log = LogDocument::from_motec_csv(bytes, "classify.csv").unwrap();
    assert_eq!(log.channels()[0].name(), "");
    assert_eq!(log.channels()[1].name(), "");
    assert_eq!(log.channels()[1].unit(), "%Trim");
    assert_ne!(log.channels()[0].id(), log.channels()[1].id());
    assert!(log.channels()[0].id().contains(log.source_hash()));
    let expected = [
        [
            NumericValue::Blank,
            NumericValue::Finite(-0.0),
            NumericValue::Finite(1.0),
            NumericValue::Unsupported,
        ],
        [
            NumericValue::OutOfRange,
            NumericValue::OutOfRange,
            NumericValue::Unsupported,
            NumericValue::Unsupported,
        ],
        [
            NumericValue::NonFinite,
            NumericValue::NonFinite,
            NumericValue::Unsupported,
            NumericValue::NonFinite,
        ],
    ];
    for (channel, expected) in log.channels().iter().zip(expected) {
        for (value, expected) in channel.values().iter().zip(expected) {
            assert_eq!(value.numeric(), expected, "{}", value.literal());
            assert_eq!(value.source_validity(), SourceValidity::Unknown);
        }
    }
    assert!(
        matches!(log.channels()[0].values()[1].numeric(), NumericValue::Finite(n) if n.is_sign_negative())
    );
    let mut with_bom = b"\xef\xbb\xbf".to_vec();
    with_bom.extend_from_slice(bytes);
    let bom = LogDocument::from_motec_csv(&with_bom, "classify.csv").unwrap();
    assert_ne!(log.source_hash(), bom.source_hash());
    assert_ne!(log.channels()[0].id(), bom.channels()[0].id());
    let digest = sha2::Sha256::digest(bytes);
    assert_eq!(log.source_hash(), format!("{digest:x}"));
}

// Defect: accepting ambiguous profile/encoding/units or inventing rows for an empty export.
#[test]
fn profile_encoding_and_empty_dataset_are_explicit() {
    rejected(
        b"format,MoTeC CSV File\nTime,RPM\ns,rpm\n",
        "CSV_FORMAT",
        Some(1),
        None,
    );
    rejected(
        b"Format,MoTeC CSV File\nFormat,MoTeC CSV File\n",
        "CSV_FORMAT",
        Some(2),
        None,
    );
    rejected(b"Format,MoTeC CSV File\n", "CSV_HEADER", None, None);
    rejected(
        b"Format,MoTeC CSV File\nTime\ns\n",
        "CSV_HEADER",
        Some(2),
        None,
    );
    rejected(
        b"Format,MoTeC CSV File\nTime,RPM\n",
        "CSV_UNITS",
        None,
        None,
    );
    rejected(
        b"Format,MoTeC CSV File\nTime,RPM\nms,rpm\n",
        "CSV_UNITS",
        Some(3),
        None,
    );
    rejected(
        b"Format,MoTeC CSV File\nTime,RPM\ns\n",
        "CSV_UNITS",
        Some(3),
        None,
    );
    rejected(
        b"Format,MoTeC CSV File\nTime,RPM\ns,rpm\n\n\n\n",
        "CSV_HEADER",
        Some(6),
        None,
    );
    rejected(b"\xff", "CSV_ENCODING", None, None);
    rejected(b"Format,MoTeC CSV File\0", "CSV_ENCODING", None, None);
    for separators in ["", "\n", "\n\n", ",\n,\n"] {
        let empty = LogDocument::from_motec_csv(&sample(separators), "empty.csv").unwrap();
        assert_eq!(empty.row_count(), 0);
        assert_eq!(empty.channels()[0].values().len(), 0);
    }
}

// Defect: allocating/accepting oversized fields, channel counts, preamble or observations; clipping.
#[test]
fn bounded_profile_limits_reject_whole_source() {
    rejected(&vec![b'x'; 16 * 1024 * 1024 + 1], "CSV_LIMIT", None, None);
    rejected(
        &sample(&format!("0,{}\n", "x".repeat(64 * 1024 + 1))),
        "CSV_LIMIT",
        Some(4),
        Some(1),
    );
    let channels = format!(
        "Format,MoTeC CSV File\nTime,{}\ns,{}\n",
        vec!["RPM"; 4097].join(","),
        vec!["rpm"; 4097].join(",")
    );
    rejected(channels.as_bytes(), "CSV_LIMIT", Some(2), None);
    let preamble = format!(
        "Format,MoTeC CSV File\n{}Time,RPM\ns,rpm\n",
        "Meta,x\n".repeat(128)
    );
    rejected(preamble.as_bytes(), "CSV_LIMIT", Some(129), None);
    let wide = format!(
        "Format,MoTeC CSV File\nTime,{}\ns,{}\n{}",
        vec!["x"; 1000].join(","),
        vec!["u"; 1000].join(","),
        (0..1001)
            .map(|n| format!("{n},{}\n", vec!["1"; 1000].join(",")))
            .collect::<String>()
    );
    rejected(wide.as_bytes(), "CSV_LIMIT", Some(1004), None);
    rejected(
        &sample(&format!("{},1\n", "1".repeat(129))),
        "CSV_TIME",
        Some(4),
        Some(0),
    );
}

// Supplementary boundary coverage: catch off-by-one limits or UTF-8/finite-subnormal loss.
#[test]
fn exact_supported_boundaries_preserve_unicode_and_finite_subnormal() {
    let boundary = sample(&format!("0,{}\n", "x".repeat(64 * 1024)));
    let log = LogDocument::from_motec_csv(&boundary, "field-boundary.csv").unwrap();
    assert_eq!(log.channels()[0].values()[0].literal().len(), 64 * 1024);
    let channels = format!(
        "Format,MoTeC CSV File\nTime,{}\ns,{}\n",
        vec![""; 4096].join(","),
        vec![""; 4096].join(",")
    );
    assert_eq!(
        LogDocument::from_motec_csv(channels.as_bytes(), "channel-boundary.csv")
            .unwrap()
            .channels()
            .len(),
        4096
    );
    let unicode = "Format,MoTeC CSV File\nNote,\"未知\r\ntext\"\nTime,Température\ns,°C\n0,4.9406564584124654e-324\n";
    let log = LogDocument::from_motec_csv(unicode.as_bytes(), "unicode.csv").unwrap();
    assert_eq!(log.channels()[0].name(), "Température");
    assert_eq!(log.channels()[0].unit(), "°C");
    assert_eq!(log.metadata()[1].fields(), &["Note", "未知\r\ntext"]);
    assert_eq!(
        log.channels()[0].values()[0].numeric(),
        NumericValue::Finite(f64::from_bits(1))
    );
}

// Defect: ignoring cancellation, publishing partial reads or missing read-time file changes.
#[test]
fn selected_file_read_is_cancellable_reports_progress_and_detects_change() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let original = sample("0,1\n1,2\n");
    file.write_all(&original).unwrap();
    let mut progress = Vec::new();
    let cancelled = load_motec_csv_with(file.path(), &|| true, &mut |done, total| {
        progress.push((done, total))
    })
    .unwrap_err();
    assert_eq!(cancelled.code(), "CSV_CANCELLED");
    assert!(progress.is_empty());
    let loaded = load_motec_csv_with(file.path(), &|| false, &mut |done, total| {
        progress.push((done, total))
    })
    .unwrap();
    assert_eq!(loaded.source_bytes(), original);
    assert_eq!(
        progress.last(),
        Some(&(original.len() as u64, original.len() as u64))
    );
    assert!(progress.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    let changed = Cell::new(false);
    let error = load_motec_csv_with(file.path(), &|| false, &mut |done, _| {
        if done > 0 && !changed.replace(true) {
            fs::write(file.path(), sample("0,8\n1,9\n2,7\n")).unwrap();
        }
    })
    .unwrap_err();
    assert_eq!(error.code(), "CSV_SOURCE_CHANGED");
    fs::write(file.path(), &original).unwrap();
    let cancel = Cell::new(false);
    let error = load_motec_csv_with(file.path(), &|| cancel.get(), &mut |done, _| {
        if done > 0 {
            cancel.set(true);
        }
    })
    .unwrap_err();
    assert_eq!(error.code(), "CSV_CANCELLED");
    let missing = file.path().with_extension("missing");
    assert_eq!(load_motec_csv(missing).unwrap_err().code(), "CSV_IO");
    assert_eq!(fs::read(file.path()).unwrap(), original);
}

// Supplementary lifecycle coverage: cancellation must stop a bounded read and a parse already underway.
#[test]
fn cancellation_stops_between_read_chunks_and_during_record_parsing() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let source = sample(
        &(0..20_000)
            .map(|row| format!("{row},1\n"))
            .collect::<String>(),
    );
    assert!(source.len() > 2 * 64 * 1024);
    file.write_all(&source).unwrap();
    let cancel = Cell::new(false);
    let bytes_reported = Cell::new(0);
    let stopped = load_motec_csv_with(file.path(), &|| cancel.get(), &mut |done, _| {
        bytes_reported.set(done);
        if done > 0 {
            cancel.set(true);
        }
    })
    .unwrap_err();
    assert_eq!(stopped.code(), "CSV_CANCELLED");
    assert_eq!(bytes_reported.get(), 64 * 1024);
    let read_complete = Cell::new(false);
    let checks_after_capture = Cell::new(0);
    let stopped = load_motec_csv_with(
        file.path(),
        &|| {
            if !read_complete.get() {
                return false;
            }
            checks_after_capture.set(checks_after_capture.get() + 1);
            checks_after_capture.get() >= 100
        },
        &mut |done, total| {
            if done == total {
                read_complete.set(true);
            }
        },
    )
    .unwrap_err();
    assert_eq!(stopped.code(), "CSV_CANCELLED");
    assert_eq!(checks_after_capture.get(), 100);
    assert_eq!(fs::read(file.path()).unwrap(), source);
}
