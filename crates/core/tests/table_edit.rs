use ecuworkbench_core::{
    CalibrationDocument, CalibrationSession, MAX_CELLS,
    package_units::{DisplayProfile, PackageUnits},
    table_edit::{TableEditOperation as Op, TableEditPreview},
};
#[allow(dead_code)]
#[path = "support/synthetic_package.rs"]
mod synthetic;

const XML: &str = "<?xml version='1.0'?>\r\n<Configuration Locale='keep'><Unknown Note='é 猫'/><!-- unchanged -->\r\n<Parameter Name='Engine.Offset'><Cell Type='f32' Unit='ratio'> 1.00 </Cell></Parameter>\r\n<Table Name='Engine.Map'><X><Cells Type='f32' Unit='rpm'><Cell Site='0,0,0'>1000</Cell></Cells></X><Body><Cells Type='f32' Unit='ratio'><Cell Site='0,0,0'><![CDATA[ 2.00 ]]></Cell><Cell Site='1,0,0'>-0.000E+00</Cell><Cell Site='2,0,0' State='4'>5</Cell><Cell Site='0,0,1'>7</Cell><Cell Site='3,0,0'>3.4028234663852886e38</Cell><Cell Site='4,0,0'>1.401298464324817e-45</Cell><Cell Site='5,0,0'>0.1</Cell><Cell Site='6,0,0'>4</Cell></Cells></Body></Table>\r\n<Table Name='Other.Map'><Body><Cells Type='f32' Unit='ratio'><Cell Site='0,0,0'>2</Cell></Cells></Body></Table></Configuration>";
const P: &str = "item:Engine.Offset/Parameter/0,0,0";
const A: &str = "item:Engine.Map/Body/0,0,0";
const B: &str = "item:Engine.Map/Body/1,0,0";
const FLAGGED: &str = "item:Engine.Map/Body/2,0,0";
const PLANE: &str = "item:Engine.Map/Body/0,0,1";
const MAXIMUM: &str = "item:Engine.Map/Body/3,0,0";
const MINIMUM: &str = "item:Engine.Map/Body/4,0,0";
const PRECISE: &str = "item:Engine.Map/Body/5,0,0";
const FOUR: &str = "item:Engine.Map/Body/6,0,0";
const AXIS: &str = "item:Engine.Map/X/0,0,0";
const OTHER: &str = "item:Other.Map/Body/0,0,0";
const TIMING: &str = "item:Ignition.Timing.Main/Body/0,0,0";
const TIMING2: &str = "item:Ignition.Timing.Main/Body/1,0,0";
const VE: &str = "item:Engine.Efficiency.Value/Body/1,2,0";
const VE2: &str = "item:Engine.Efficiency.Value/Body/1,1,0";
const PRESSURE: &str = "item:Pressure.Map/Body/0,0,0";

fn session() -> CalibrationSession {
    CalibrationSession::new(CalibrationDocument::load(XML.as_bytes(), "block synthetic").unwrap())
}

fn with_profile() -> (CalibrationSession, DisplayProfile) {
    let xml = String::from_utf8(synthetic::fuel_configuration())
        .unwrap()
        .replace("</Group>", "<Table Name='Pressure.Map'><Body><Cells Type='f32' Unit='Pa'><Cell Site='0,0,0'>101300</Cell></Cells></Body></Table></Group>");
    let document = CalibrationDocument::load(xml.as_bytes(), "block display synthetic").unwrap();
    let profile = PackageUnits::from_bytes(synthetic::PACKAGE, "synthetic package")
        .unwrap()
        .bind(&document)
        .unwrap();
    (CalibrationSession::new(document), profile)
}

// Wrong timing sign, treating a percent delta as points, or treating kPa as Pa changes native data.
#[test]
fn displayed_operations_use_exact_native_values_and_existing_projection() {
    for (id, op, operand, before, after, unit) in [
        (TIMING, Op::Add, "1", "-25", "-26", "deg"),
        (VE, Op::PercentChange, "3", ".8", "0.824", "ratio"),
        (PRESSURE, Op::Add, "0.1", "101300", "101400", "Pa"),
        (TIMING, Op::Subtract, "1", "-25", "-24", "deg"),
        (TIMING, Op::Set, "12.5", "-25", "-12.5", "deg"),
        (VE, Op::Add, "3", ".8", "0.83", "ratio"),
        (VE, Op::Scale, "1.03", ".8", "0.824", "ratio"),
    ] {
        let (mut s, profile) = with_profile();
        let source = s.build_export().unwrap();
        let preview = TableEditPreview::new(&s, Some(&profile), &[id], op, operand).unwrap();
        assert_eq!(preview.cells().len(), 1, "missing {op:?} preview for {id}");
        let cell = &preview.cells()[0];
        assert_eq!(cell.id, id);
        assert_eq!(cell.site, s.document().cell(id).unwrap().site());
        assert_eq!(cell.unit, unit);
        assert_eq!(cell.before, before);
        assert_eq!(cell.after, after);
        assert!(cell.changed);
        assert_eq!(preview.changed_count(), 1);
        let native = s.document().cell(id).unwrap();
        assert_eq!(cell.display_before, profile.display_text(native, before));
        assert_eq!(cell.display_after, profile.display_text(native, after));
        assert_eq!(cell.display_unit, profile.display_unit(native));
        assert_eq!(s.build_export().unwrap(), source);
        assert_eq!(s.revision(), 0);
        assert_eq!(preview.stage(&mut s).unwrap(), 1);
        assert_eq!(s.value(id).unwrap(), after);
        assert!(s.undo());
        assert_eq!(s.build_export().unwrap(), source);
    }
}

// Rounding the display label or reparsing the shortest native decimal loses the actual binary32 baseline.
#[test]
fn display_numeric_helper_preserves_exact_binary32_and_unrounded_projections() {
    let (s, profile) = with_profile();
    for (id, text, expected) in [
        (TIMING, "-25", 25.0),
        (VE, ".8", 80.0000011920929),
        (PRESSURE, "101300", 101.3),
    ] {
        assert_eq!(
            profile.display_numeric_value(s.document().cell(id).unwrap(), text),
            Some(expected)
        );
    }
    let raw = session();
    let cell = raw.document().cell(PRECISE).unwrap();
    assert_eq!(
        profile.display_numeric_value(cell, "0.1"),
        Some(0.10000000149011612)
    );
    assert_eq!(profile.display_numeric_value(cell, "NaN"), None);
    assert_eq!(profile.display_numeric_value(cell, "1e-50"), None);
}

// Parsing "0.1" as f64 before adding 4e-9 rounds to the previous f32 instead of 0x3dccccce.
#[test]
fn raw_arithmetic_starts_with_exact_current_f32_and_staged_values() {
    let mut s = session();
    let preview = TableEditPreview::new(&s, None, &[PRECISE], Op::Add, "0.000000004").unwrap();
    assert_eq!(preview.cells().len(), 1);
    assert_eq!(
        preview.cells()[0].after.parse::<f32>().unwrap().to_bits(),
        0x3dcc_ccce
    );
    assert_eq!(preview.cells()[0].display_unit, "ratio");
    s.stage(A, "10").unwrap();
    let preview = TableEditPreview::new(&s, None, &[FOUR, A], Op::PercentChange, "-25").unwrap();
    assert_eq!(preview.cells().len(), 2);
    assert_eq!(preview.cells()[0].before, "4");
    assert_eq!(preview.cells()[0].after, "3");
    assert_eq!(preview.cells()[1].before, "10");
    assert_eq!(preview.cells()[1].after, "7.5");
    assert_eq!(preview.stage(&mut s).unwrap(), 2);
    assert!(s.undo());
    assert_eq!(s.value(A).unwrap(), "10");
    assert_eq!(s.value(FOUR).unwrap(), "4");
    assert!(s.undo());
    assert_eq!(s.build_export().unwrap(), XML.as_bytes());
}

// Routing Set through f64 and shortest text can cross a binary32 midpoint that direct input preserves.
#[test]
fn set_preserves_authoritative_decimal_input_rounding() {
    // This is immediately below the exact midpoint 1.000000059604644775390625.
    let operand = "1.000000059604644775390624999999999999";
    let s = session();
    assert_eq!(s.preview_many(&[(A, operand)]).unwrap()[0].after, "1");
    let preview = TableEditPreview::new(&s, None, &[A], Op::Set, operand).unwrap();
    assert_eq!(preview.cells()[0].after, "1");

    let (s, profile) = with_profile();
    let mixture = "item:Fuel.Mixture%20Aim.Main/Body/0,0,0";
    assert_eq!(
        profile
            .native_input(s.document().cell(mixture).unwrap(), operand)
            .unwrap(),
        "1"
    );
    let preview = TableEditPreview::new(&s, Some(&profile), &[mixture], Op::Set, operand).unwrap();
    assert_eq!(preview.cells()[0].after, "1");
}

// Serializing an exact arithmetic midpoint to shortest f64 text can flip the nearest-even f32 result.
#[test]
fn arithmetic_quantizes_exact_f64_midpoints_without_decimal_rounding() {
    let half_ulp = "0.000000059604644775390625"; // Exactly 2^-24.
    let mut s = session();
    s.stage(A, "1").unwrap();
    let preview = TableEditPreview::new(&s, None, &[A], Op::Add, half_ulp).unwrap();
    assert_eq!(preview.cells()[0].after, "1");
    assert_eq!(preview.changed_count(), 0);

    for id in ["item:Fuel.Mixture%20Aim.Main/Body/0,0,0", TIMING] {
        let (mut s, profile) = with_profile();
        let before = if id == TIMING { "-1" } else { "1" };
        s.stage(id, before).unwrap();
        let preview = TableEditPreview::new(&s, Some(&profile), &[id], Op::Add, half_ulp).unwrap();
        assert_eq!(preview.cells()[0].after, before);
        assert_eq!(preview.changed_count(), 0);
        let revision = s.revision();
        assert_eq!(preview.stage(&mut s).unwrap(), 0);
        assert_eq!(s.revision(), revision);
    }
}

// Arithmetic identities must preserve negative zero, source literals, redo and the session revision.
#[test]
fn identity_edits_and_same_value_set_preserve_source_bits_and_history() {
    for (ids, op, operand) in [
        (&[A, B][..], Op::Add, "0"),
        (&[A, B][..], Op::Subtract, "-0"),
        (&[A, B][..], Op::PercentChange, "0"),
        (&[B][..], Op::Set, "-0"),
        (&[PRECISE][..], Op::Set, "0.10000000149011612"),
    ] {
        let mut s = session();
        s.stage(P, "1.5").unwrap();
        s.undo();
        let revision = s.revision();
        let preview = TableEditPreview::new(&s, None, ids, op, operand).unwrap();
        assert_eq!(preview.cells().len(), ids.len());
        assert!(
            preview
                .cells()
                .iter()
                .all(|cell| !cell.changed && cell.before == cell.after)
        );
        assert_eq!(preview.changed_count(), 0);
        assert_eq!(preview.stage(&mut s).unwrap(), 0);
        assert_eq!(s.revision(), revision);
        assert_eq!(s.value(B).unwrap(), "-0.000E+00");
        assert_eq!(s.build_export().unwrap(), XML.as_bytes());
        assert!(!s.can_undo());
        assert!(s.redo());
        assert_eq!(s.value(P).unwrap(), "1.5");
    }
    let (mut s, profile) = with_profile();
    s.stage(TIMING, "-0").unwrap();
    for op in [Op::Add, Op::Subtract, Op::PercentChange, Op::Set] {
        let preview = TableEditPreview::new(&s, Some(&profile), &[TIMING], op, "0").unwrap();
        assert_eq!(preview.cells().len(), 1);
        assert_eq!(preview.cells()[0].after, "-0");
        assert_eq!(preview.stage(&mut s).unwrap(), 0);
    }
}

// Independent stages would require several Undos and fail to restore all original bytes together.
#[test]
fn grouped_stage_undo_and_redo_preserve_original_export_and_unselected_cells() {
    let mut s = session();
    let preview = TableEditPreview::new(&s, None, &[A, FOUR], Op::Set, "6").unwrap();
    assert_eq!(preview.changed_count(), 2);
    assert_eq!(preview.stage(&mut s).unwrap(), 2);
    assert_eq!(s.revision(), 1);
    assert_eq!(s.value(A).unwrap(), "6");
    assert_eq!(s.value(FOUR).unwrap(), "6");
    assert_eq!(s.value(B).unwrap(), "-0.000E+00");
    assert!(s.undo());
    assert_eq!(s.build_export().unwrap(), XML.as_bytes());
    assert!(!s.can_undo());
    assert!(s.redo());
    assert_eq!(s.value(A).unwrap(), "6");
    assert_eq!(s.value(FOUR).unwrap(), "6");
    assert!(!s.can_redo());
}

// Skipping a bad late target would silently create a partial block edit and damage redo.
#[test]
fn invalid_targets_and_operands_reject_atomically_without_history_changes() {
    let oversized = vec![A; MAX_CELLS + 1];
    let mut selections: Vec<Vec<&str>> = vec![
        vec![],
        vec![A, A],
        vec![A, FLAGGED],
        vec![A, AXIS],
        vec![A, P],
        vec![A, PLANE],
        vec![A, OTHER],
        vec![A, "item:Engine.Map/Body/99,0,0"],
        vec![A, "item:Engine.Map/Body/01,0,0"],
    ];
    selections.push(oversized);
    for ids in selections {
        let mut s = session();
        s.stage(P, "1.5").unwrap();
        s.undo();
        let revision = s.revision();
        assert!(
            TableEditPreview::new(&s, None, &ids, Op::Add, "1").is_err(),
            "accepted invalid selection starting {:?}",
            ids.first()
        );
        assert_eq!(s.build_export().unwrap(), XML.as_bytes());
        assert_eq!(s.revision(), revision);
        assert!(!s.can_undo());
        assert!(s.redo());
        assert_eq!(s.value(P).unwrap(), "1.5");
    }
    for operand in [
        "",
        " \r\n",
        "NaN",
        "inf",
        "-Infinity",
        "1,5",
        "1e309",
        "1e-4000",
        "1_000",
        "1 2",
    ] {
        for op in [Op::Set, Op::Add, Op::Subtract, Op::PercentChange] {
            let s = session();
            assert!(
                TableEditPreview::new(&s, None, &[A, FOUR], op, operand).is_err(),
                "accepted {op:?} {operand:?}"
            );
            assert_eq!(s.revision(), 0);
            assert_eq!(s.build_export().unwrap(), XML.as_bytes());
        }
    }
}

// A valid first result must never be committed when a later result overflows, underflows or violates package limits.
#[test]
fn late_result_errors_reject_the_entire_preview_without_clamping() {
    for (ids, op, operand) in [
        (&[A, MAXIMUM][..], Op::Add, "1e38"),
        (&[A, MINIMUM][..], Op::PercentChange, "-99"),
        (&[A, FOUR][..], Op::Set, "1e-50"),
        (&[A, FOUR][..], Op::PercentChange, "1e308"),
    ] {
        let s = session();
        assert!(
            TableEditPreview::new(&s, None, ids, op, operand).is_err(),
            "accepted {op:?} {operand}"
        );
        assert_eq!(s.build_export().unwrap(), XML.as_bytes());
        assert_eq!(s.revision(), 0);
    }
    let (s, profile) = with_profile();
    for (ids, operand) in [(&[VE, VE2][..], "70"), (&[TIMING, TIMING2][..], "65")] {
        assert!(TableEditPreview::new(&s, Some(&profile), ids, Op::Add, operand).is_err());
        assert_eq!(s.revision(), 0);
        assert!(s.changes().is_empty());
    }
}

// A preview must not be portable to a new source, a different staged baseline or a later history revision.
#[test]
fn source_revision_and_all_current_before_values_bind_stage() {
    let (s, profile) = with_profile();
    assert!(TableEditPreview::new(&session(), Some(&profile), &[A], Op::Add, "1").is_err());
    let preview = TableEditPreview::new(&s, Some(&profile), &[TIMING], Op::Add, "1").unwrap();
    let foreign_xml = String::from_utf8(s.build_export().unwrap())
        .unwrap()
        .replace("Synthetic=\"true\"", "Synthetic=\"different\"");
    let mut foreign = CalibrationSession::new(
        CalibrationDocument::load(foreign_xml.as_bytes(), "foreign").unwrap(),
    );
    assert!(preview.stage(&mut foreign).is_err());
    assert_eq!(foreign.revision(), 0);

    let mut original = session();
    let preview = TableEditPreview::new(&original, None, &[A, B], Op::Add, "1").unwrap();
    original.stage(P, "1.5").unwrap();
    original.undo();
    assert!(preview.stage(&mut original).is_err());
    assert_eq!(original.build_export().unwrap(), XML.as_bytes());
    assert!(original.can_redo());

    let mut first = session();
    first.stage(P, "1.5").unwrap();
    let preview = TableEditPreview::new(&first, None, &[A, B], Op::Add, "1").unwrap();
    let mut second = session();
    second.stage(B, "0").unwrap();
    assert_eq!(first.revision(), second.revision());
    assert_eq!(
        first.document().source_hash(),
        second.document().source_hash()
    );
    let before = second.build_export().unwrap();
    assert!(preview.stage(&mut second).is_err());
    assert_eq!(second.build_export().unwrap(), before);
    assert_eq!(second.revision(), 1);
}
#[test]
fn scale_uses_native_arithmetic_and_refuses_overflow_without_mutation() {
    let mut s = session();
    let source = s.build_export().unwrap();
    let identity = TableEditPreview::new(&s, None, &[A, B], Op::Scale, "1").unwrap();
    assert_eq!(identity.changed_count(), 0);
    assert_eq!(identity.stage(&mut s).unwrap(), 0);
    assert_eq!(s.revision(), 0);
    let zero = TableEditPreview::new(&s, None, &[A], Op::Scale, "0").unwrap();
    assert_eq!(zero.cells()[0].after, "0");
    assert_eq!(zero.changed_count(), 1);
    for operand in ["2", "1e308"] {
        assert!(TableEditPreview::new(&s, None, &[A, MAXIMUM], Op::Scale, operand).is_err());
        assert_eq!(s.build_export().unwrap(), source);
    }
    let scaled = TableEditPreview::new(&s, None, &[A, FOUR], Op::Scale, "1.5").unwrap();
    assert_eq!(scaled.cells()[0].after, "3");
    assert_eq!(scaled.cells()[1].after, "6");
    scaled.stage(&mut s).unwrap();
    assert!(s.undo());
    assert_eq!(s.build_export().unwrap(), source);
}
