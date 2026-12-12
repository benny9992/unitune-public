use super::*;
use std::io::Cursor;

fn proposal(capture: &CanTuningCapture, duration: u8) -> OrdinaryProposal {
    let (session, profile) = super::super::tests::source();
    calculate_can(
        &session,
        &profile,
        capture,
        &OrdinaryRequest {
            bindings: suggested_can_bindings(capture),
            layer_index: 1,
            minimum_residence_tenths: duration,
        },
        || false,
    )
    .unwrap()
}

#[test]
fn disk_and_memory_capture_preserve_full_decisions_metrics_and_digest_across_large_ties() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"(1) can0 640#0000000103202710\n(1) can0 641#0000006400000000\n(1) can0 64F#0000D20000000000\n");
    // One exact-time group larger than ledger and aggregation memory buffers.
    for i in 0..20003 {
        bytes.extend_from_slice(if i % 2 == 0 {
            b"(2.00000000000000000001) can0 651#6E00000000000000\n"
        } else {
            b"(2.00000000000000000001) can0 651#5A00000000000000\n"
        });
    }
    bytes.extend_from_slice(b"(2.00000000000000000001) can0 640#0000000103202710\n");
    let memory =
        CanTuningCapture::from_bytes_with(&bytes, "SYNTHETIC-ties.log", false, tests::DBC, &|| {
            false
        })
        .unwrap();
    let disk = CanTuningCapture::from_reader_with(
        Cursor::new(&bytes),
        "SYNTHETIC-ties.log",
        false,
        tests::DBC,
        &|| false,
    )
    .unwrap();
    assert_eq!(memory.source_hash(), disk.source_hash());
    assert_eq!(memory.dbc_hash(), disk.dbc_hash());
    assert_eq!(
        memory.source().decompressed_hash(),
        disk.source().decompressed_hash()
    );
    assert!(disk.source().is_disk_backed());
    assert!(disk.source().source_bytes().is_none());
    for minimum in [0, 1, 8] {
        let a = proposal(&memory, minimum);
        let b = proposal(&disk, minimum);
        assert_eq!(
            a.result().legacy_result_view(&memory).unwrap(),
            b.result().legacy_result_view(&disk).unwrap()
        );
        assert_eq!(
            a.result().legacy_result_digest(&memory).unwrap(),
            b.result().legacy_result_digest(&disk).unwrap()
        );
        assert_eq!(b.result().accepted(), 20003);
        assert_eq!(a.decisions().len(), b.decisions().len());
        for (a, b) in a.decisions().iter().zip(b.decisions().iter()) {
            assert_eq!(a.unwrap(), b.unwrap());
        }
        let last = b.evidence_page(20002, 1).unwrap();
        assert_eq!(last[0].ordinal(), 20002);
        assert!(last[0].inputs()[0].unwrap().frame_index() > last[0].anchor_frame());
        assert_eq!(
            disk.frame(last[0].anchor_frame()).unwrap().time.literal,
            "2.00000000000000000001"
        );
    }
}

#[test]
fn streamed_calculation_cancel_retires_without_a_prefix_or_changed_source() {
    let mut bytes = tests::LOG.to_vec();
    for _ in 0..10000 {
        bytes.extend_from_slice(b"(102.000000) can0 651#6E00000000000000\n");
    }
    let capture = CanTuningCapture::from_reader_with(
        Cursor::new(&bytes),
        "SYNTHETIC-cancel.log",
        false,
        tests::DBC,
        &|| false,
    )
    .unwrap();
    let (session, profile) = super::super::tests::source();
    let request = OrdinaryRequest {
        bindings: suggested_can_bindings(&capture),
        layer_index: 1,
        minimum_residence_tenths: 0,
    };
    let mut calls = 0;
    let result = calculate_can(&session, &profile, &capture, &request, || {
        calls += 1;
        calls > 5000
    });
    assert_eq!(result.unwrap_err().code, "TUNING_RETIRED");
    assert!(session.changes().is_empty());
    let complete = calculate_can(&session, &profile, &capture, &request, || false).unwrap();
    assert_eq!(complete.decisions().len(), 10002);
    assert_eq!(capture.source_hash(), crate::offline_file::hash(&bytes));
}
