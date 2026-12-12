use ecuworkbench_core::{CalibrationChange, CalibrationDocument, CalibrationSession};

const XML: &str = "<?xml version='1.0'?>\r\n<Configuration Locale='keep'><Unknown Note='é 猫'/><!-- unchanged -->\r\n<Parameter Name='Engine.Offset'><Cell Type='f32' Unit='ratio'> 1.00 </Cell></Parameter>\r\n<Table Name='Engine.Map'><X><Cells Type='f32' Unit='rpm'><Cell Site='0,0,0'>1000</Cell></Cells></X><Body><Cells Type='f32' Unit='ratio'><Cell Site='0,0,0'><![CDATA[ 2.00 ]]></Cell><Cell Site='1,0,0'>-0.000E+00</Cell><Cell Site='2,0,0' State='4'>5</Cell></Cells></Body></Table>\r\n<Parameter Name='Engine.Mode'><Cell Type='enum'>10</Cell></Parameter></Configuration>";
const P: &str = "item:Engine.Offset/Parameter/0,0,0";
const A: &str = "item:Engine.Map/Body/0,0,0";
const B: &str = "item:Engine.Map/Body/1,0,0";
const FLAGGED: &str = "item:Engine.Map/Body/2,0,0";
const AXIS: &str = "item:Engine.Map/X/0,0,0";
const ENUM: &str = "item:Engine.Mode/Parameter/0,0,0";

fn session() -> CalibrationSession {
    CalibrationSession::new(CalibrationDocument::load(XML.as_bytes(), "batch synthetic").unwrap())
}

// Repeating single-cell stage would expose partially undone paste values.
#[test]
fn batch_is_one_history_action_between_single_edits() {
    let mut s = session();
    assert!(s.stage(P, "1.5").unwrap());
    assert_eq!(s.stage_many(&[(A, "3.5"), (B, "0")]).unwrap(), 2);
    assert!(s.stage(P, "4.5").unwrap());
    assert!(s.undo());
    assert_eq!(s.value(P).unwrap(), "1.5");
    assert!(s.undo());
    assert_eq!(
        s.value(A).unwrap(),
        "2.00",
        "one Undo must restore every batch cell"
    );
    assert_eq!(s.value(B).unwrap(), "-0.000E+00");
    assert!(s.undo());
    assert_eq!(s.build_export().unwrap(), XML.as_bytes());
    assert!(!s.undo());
    assert!(s.redo());
    assert_eq!(s.value(P).unwrap(), "1.5");
    assert!(s.redo());
    assert_eq!(s.value(A).unwrap(), "3.5");
    assert_eq!(s.value(B).unwrap(), "0");
    assert!(s.redo());
    assert_eq!(s.value(P).unwrap(), "4.5");
    assert!(!s.redo());
}

// A late bad number, protected cell or foreign ID must not leave an earlier edit or clear redo.
#[test]
fn late_invalid_targets_leave_values_export_history_and_redo_untouched() {
    for (bad_id, text) in [
        (P, "NaN"),
        (P, "1e40"),
        (P, "1e-50"),
        (P, "1e-4000"),
        (P, "1,5"),
        (P, ""),
        (FLAGGED, "5"),
        (AXIS, "1000"),
        (ENUM, "10"),
        ("foreign-cell", "2"),
    ] {
        let mut s = session();
        s.stage(P, "1.5").unwrap();
        assert!(s.undo());
        let before_revision = s.revision();
        assert!(s.preview_many(&[(A, "3.5"), (bad_id, text)]).is_err());
        assert!(
            s.stage_many(&[(A, "3.5"), (bad_id, text)]).is_err(),
            "accepted {bad_id}={text}"
        );
        assert_eq!(
            s.value(A).unwrap(),
            "2.00",
            "late rejection must be atomic for {bad_id}={text}"
        );
        assert_eq!(s.build_export().unwrap(), XML.as_bytes());
        assert!(s.changes().is_empty());
        assert!(!s.can_undo());
        assert_eq!(s.revision(), before_revision);
        assert!(s.redo(), "failed batch must preserve actual redo action");
        assert_eq!(s.value(P).unwrap(), "1.5");
        assert_eq!(s.value(A).unwrap(), "2.00");
    }
}

// Duplicate IDs are ambiguous even when both proposals are numerically unchanged.
#[test]
fn duplicate_ids_reject_changes_and_noops_before_any_mutation() {
    for proposals in [[(A, "3"), (A, "4")], [(A, "2.0"), (A, "2.00")]] {
        let mut s = session();
        s.stage(P, "1.5").unwrap();
        s.undo();
        let revision = s.revision();
        assert!(
            s.preview_many(&proposals).is_err(),
            "duplicate preview must be rejected"
        );
        assert!(
            s.stage_many(&proposals).is_err(),
            "duplicate batch must be rejected"
        );
        assert_eq!(s.value(A).unwrap(), "2.00");
        assert_eq!(s.revision(), revision);
        assert!(!s.can_undo());
        assert!(s.redo());
        assert_eq!(s.value(P).unwrap(), "1.5");
    }
}

// Reusing changes() for preview would show original-before values or unrelated staged cells.
#[test]
fn preview_is_nonmutating_current_before_and_only_requested_changes_in_input_order() {
    let mut s = session();
    s.stage(P, "1.5").unwrap();
    s.stage(A, "3.5").unwrap();
    let before_export = s.build_export().unwrap();
    let before_changes = s.changes();
    let revision = s.revision();
    let preview = s
        .preview_many(&[(B, " 0\r\n"), (A, "2"), (P, "1.5000000")])
        .unwrap();
    assert_eq!(
        preview,
        [
            CalibrationChange {
                cell_id: B.into(),
                item_name: "Engine.Map".into(),
                site: "1,0,0".into(),
                before: "-0.000E+00".into(),
                after: "0".into()
            },
            CalibrationChange {
                cell_id: A.into(),
                item_name: "Engine.Map".into(),
                site: "0,0,0".into(),
                before: "3.5".into(),
                after: "2.00".into()
            },
        ]
    );
    assert_eq!(s.revision(), revision);
    assert_eq!(s.changes(), before_changes);
    assert_eq!(s.build_export().unwrap(), before_export);
    assert_eq!(
        s.stage_many(&[(B, "0"), (A, "2"), (P, "1.5000000")])
            .unwrap(),
        2
    );
    assert_eq!(s.value(A).unwrap(), "2.00");
    assert_eq!(
        s.changes().len(),
        2,
        "source-equal restoration removes A from staged changes"
    );
    assert!(s.undo());
    assert_eq!(s.build_export().unwrap(), before_export);
    assert_eq!(s.changes(), before_changes);
}

// Empty/equivalent proposals must not consume redo or expose unrelated changes in preview.
#[test]
fn empty_and_numerically_equivalent_batches_preserve_redo_and_revision() {
    let mut s = session();
    s.stage(P, "1.5").unwrap();
    s.undo();
    let revision = s.revision();
    for proposals in [&[][..], &[(P, "1.00000004"), (A, "2e0"), (B, "-0")][..]] {
        assert!(s.preview_many(proposals).unwrap().is_empty());
        assert_eq!(s.stage_many(proposals).unwrap(), 0);
        assert_eq!(s.revision(), revision);
        assert!(!s.can_undo());
        assert!(s.can_redo());
    }
    assert!(s.redo());
    assert_eq!(s.value(P).unwrap(), "1.5");
    assert!(s.preview_many(&[(P, "1.5000000")]).unwrap().is_empty());
}

// Batch normalization must retain existing finite-f32 boundaries and signed-zero identity.
#[test]
fn batch_normalizes_boundaries_source_reversion_and_signed_zero_like_single_stage() {
    let mut s = session();
    let proposals = [
        (P, "1.401298464324817e-45"),
        (A, "3.4028234663852886e38"),
        (B, "+0"),
    ];
    let preview = s.preview_many(&proposals).unwrap();
    assert_eq!(
        preview.iter().map(|c| c.after.as_str()).collect::<Vec<_>>(),
        ["1E-45", "3.4028235E+38", "0"]
    );
    assert_eq!(s.stage_many(&proposals).unwrap(), 3);
    for (id, bits) in [(P, 1_u32), (A, 0x7f7fffff), (B, 0)] {
        assert_eq!(s.value(id).unwrap().parse::<f32>().unwrap().to_bits(), bits);
    }
    assert_eq!(s.stage_many(&[(P, "1"), (A, "2"), (B, "-0")]).unwrap(), 3);
    assert_eq!(s.value(P).unwrap(), "1.00");
    assert_eq!(s.value(A).unwrap(), "2.00");
    assert_eq!(s.value(B).unwrap(), "-0.000E+00");
    assert!(s.changes().is_empty());
    assert_eq!(s.build_export().unwrap(), XML.as_bytes());
    assert!(s.undo());
    assert_eq!(s.value(P).unwrap(), "1E-45");
    assert_eq!(s.value(A).unwrap(), "3.4028235E+38");
    assert_eq!(s.value(B).unwrap(), "0");
}

// A valid new batch clears the abandoned future, and Undo must restore all cells together.
#[test]
fn successful_batch_clears_redo_as_one_action() {
    let mut s = session();
    s.stage(P, "1.5").unwrap();
    s.undo();
    assert_eq!(s.stage_many(&[(A, "3.5"), (B, "0")]).unwrap(), 2);
    assert!(!s.can_redo());
    assert!(!s.redo());
    assert!(s.undo());
    assert_eq!(s.build_export().unwrap(), XML.as_bytes());
    assert!(!s.can_undo());
}

// Returning to the same visible values through history must still invalidate stale previews.
#[test]
fn revision_advances_once_per_changed_action_and_is_preserved_by_clone_and_export() {
    let mut s = session();
    assert_eq!(s.revision(), 0);
    assert!(!s.undo());
    assert!(!s.redo());
    assert!(!s.stage(P, "1.00000004").unwrap());
    assert!(s.stage(P, "bad").is_err());
    assert_eq!(s.revision(), 0);
    s.stage(P, "1.5").unwrap();
    assert_eq!(s.revision(), 1);
    s.stage_many(&[(A, "3.5"), (B, "0")]).unwrap();
    assert_eq!(s.revision(), 2);
    let visible = s.build_export().unwrap();
    assert!(s.undo());
    assert_eq!(s.revision(), 3);
    assert!(s.redo());
    assert_eq!(s.revision(), 4);
    assert_eq!(s.build_export().unwrap(), visible);
    assert_eq!(s.clone().revision(), 4);
    assert_eq!(s.revision(), 4);
}

fn encoded(text: &str, form: usize) -> Vec<u8> {
    match form {
        0 => text.as_bytes().to_vec(),
        1 => [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat(),
        2 | 4 => [
            if form == 2 { vec![0xff, 0xfe] } else { vec![] },
            text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ]
        .concat(),
        _ => [
            if form == 3 { vec![0xfe, 0xff] } else { vec![] },
            text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        ]
        .concat(),
    }
}

// Batch history must leave existing exact-span export behavior unchanged in all supported encodings.
#[test]
fn batch_export_patches_only_intended_interiors_in_six_encodings() {
    for form in 0..6 {
        let declaration = if form < 2 { "utf-8" } else { "utf-16" };
        let xml = XML.replace(
            "version='1.0'",
            &format!("version='1.0' encoding='{declaration}'"),
        );
        let bytes = encoded(&xml, form);
        let mut s = CalibrationSession::new(
            CalibrationDocument::load(&bytes, "batch encoded synthetic").unwrap(),
        );
        assert_eq!(s.stage_many(&[(P, "-3.5"), (A, "21.25")]).unwrap(), 2);
        let expected = xml
            .replace("> 1.00 <", "> -3.5 <")
            .replace("<![CDATA[ 2.00 ]]>", "<![CDATA[ 21.25 ]]>");
        assert_eq!(s.build_export().unwrap(), encoded(&expected, form));
        let reopened =
            CalibrationDocument::load(&s.build_export().unwrap(), "reopened batch").unwrap();
        assert_eq!(reopened.cell(P).unwrap().original_text(), "-3.5");
        assert_eq!(reopened.cell(A).unwrap().original_text(), "21.25");
        assert_eq!(reopened.cell(B).unwrap().original_text(), "-0.000E+00");
        assert!(s.undo());
        assert_eq!(s.build_export().unwrap(), bytes);
    }
}
