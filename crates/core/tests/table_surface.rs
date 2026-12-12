use ecuworkbench_core::{
    CalibrationDocument, CalibrationSession,
    package_units::{DisplayProfile, PackageUnits},
    table_surface::{TableSurfaceOperation as Op, TableSurfacePreview as Preview},
};
#[allow(dead_code)]
#[path = "support/synthetic_package.rs"]
mod synthetic;

fn fixture(
    name: &str,
    unit: &str,
    xs: &[&str],
    ys: &[&str],
    values: &[&str],
    states: &[(usize, &str)],
) -> CalibrationSession {
    assert_eq!(values.len(), xs.len() * ys.len());
    let mut xml = format!(
        "<?xml version='1.0'?>\r\n<Configuration Synthetic='true'><Unknown Keep='é 猫'/><!-- keep --><Table Name='{name}'><X><Cells Type='f32' Unit='rpm'>"
    );
    for (x, value) in xs.iter().enumerate() {
        xml.push_str(&format!("<Cell Site='{x},0,0'>{value}</Cell>"));
    }
    xml.push_str("</Cells></X><Y><Cells Type='f32' Unit='Pa'>");
    for (y, value) in ys.iter().enumerate() {
        xml.push_str(&format!("<Cell Site='0,{y},0'>{value}</Cell>"));
    }
    xml.push_str(&format!(
        "</Cells></Y><Body><Cells Type='f32' Unit='{unit}'>"
    ));
    for (i, value) in values.iter().enumerate() {
        let state = states
            .iter()
            .find(|(index, _)| *index == i)
            .map_or(String::new(), |(_, value)| format!(" State='{value}'"));
        xml.push_str(
            &format!(
                "<Cell Site='{}, {},0'{state}><![CDATA[ {value} ]]></Cell>",
                i % xs.len(),
                i / xs.len()
            )
            .replace(", ", ","),
        );
    }
    xml.push_str("</Cells></Body></Table></Configuration>\r\n");
    CalibrationSession::new(CalibrationDocument::load(xml.as_bytes(), "synthetic surface").unwrap())
}
fn ids(s: &CalibrationSession) -> Vec<&str> {
    s.document().items()[0]
        .cells()
        .iter()
        .map(|c| c.id())
        .collect()
}
fn raw(s: &CalibrationSession, op: Op, columns: usize) -> Preview {
    Preview::new(s, None, &ids(s), columns, op).unwrap()
}
fn values(p: &Preview) -> Vec<f32> {
    p.cells().iter().map(|c| c.after.parse().unwrap()).collect()
}
fn line() -> CalibrationSession {
    fixture(
        "Engine.Map",
        "ratio",
        &["1000", "2000", "4000"],
        &["0"],
        &["10", "99", "40"],
        &[],
    )
}
fn box_fixture() -> CalibrationSession {
    fixture(
        "Engine.Map",
        "ratio",
        &["1000", "2000", "4000"],
        &["0", "25", "100"],
        &["10", "99", "40", "99", "99", "99", "50", "99", "80"],
        &[],
    )
}

// Missing interpolation or use of indices instead of physical spacing changes20 to25.
#[test]
fn interpolate_line_uses_axis_spacing_preserves_endpoints_and_grouped_undo() {
    let mut s = line();
    let before = s.build_export().unwrap();
    let p = raw(&s, Op::Interpolate, 3);
    assert_eq!(values(&p), [10.0, 20.0, 40.0]);
    assert_eq!(p.changed_count(), 1);
    assert_eq!(s.build_export().unwrap(), before);
    assert_eq!(s.revision(), 0);
    assert_eq!(p.stage(&mut s).unwrap(), 1);
    assert!(s.undo());
    assert_eq!(s.build_export().unwrap(), before);
    assert!(s.redo());
    assert_eq!(s.value("item:Engine.Map/Body/1,0,0").unwrap(), "20");
}
// Row/column-index weighting would make this center45 rather than30.
#[test]
fn box_interpolation_uses_four_frozen_corners_and_both_physical_axes() {
    let s = box_fixture();
    let p = raw(&s, Op::Interpolate, 3);
    assert_eq!(
        values(&p),
        [10.0, 20.0, 40.0, 20.0, 30.0, 50.0, 50.0, 60.0, 80.0]
    );
    assert_eq!(p.changed_count(), 5);
}
// A running in-place kernel would contaminate adjacent cells and include boundary/corner cells.
#[test]
fn smooth_is_one_frozen_cardinal_pass_and_preserves_selected_perimeter() {
    let s = fixture(
        "Engine.Map",
        "ratio",
        &["0", "1", "2", "3"],
        &["0", "1", "2"],
        &[
            "10", "10", "10", "10", "10", "90", "50", "10", "10", "10", "10", "10",
        ],
        &[],
    );
    let p = raw(&s, Op::Smooth, 4);
    assert_eq!(
        values(&p),
        [
            10.0, 10.0, 10.0, 10.0, 10.0, 34.0, 34.0, 10.0, 10.0, 10.0, 10.0, 10.0
        ]
    );
    assert_eq!(p.changed_count(), 2);
    let center = fixture(
        "Engine.Map",
        "ratio",
        &["0", "1", "2"],
        &["0", "1", "2"],
        &["10", "10", "10", "10", "90", "10", "10", "10", "10"],
        &[],
    );
    assert_eq!(values(&raw(&center, Op::Smooth, 3))[4], 26.0);
}
// Line Smooth is a three-point mean and cannot modify either endpoint.
#[test]
fn smooth_line_is_three_point_and_handles_vertical_and_reversed_orders() {
    let s = line();
    assert_eq!(values(&raw(&s, Op::Smooth, 3)), [10.0, 149.0 / 3.0, 40.0]);
    let s = fixture(
        "Engine.Map",
        "ratio",
        &["0"],
        &["100", "25", "0"],
        &["40", "99", "10"],
        &[],
    );
    assert_eq!(values(&raw(&s, Op::Smooth, 1)), [40.0, 149.0 / 3.0, 10.0]);
    assert_eq!(values(&raw(&s, Op::Interpolate, 1)), [40.0, 17.5, 10.0]);
}
// Choosing X/Y must retain every per-line endpoint instead of treating the block as one corner box.
#[test]
fn horizontal_and_vertical_modes_interpolate_each_selected_line() {
    let s = box_fixture();
    assert_eq!(
        values(&raw(&s, Op::InterpolateX, 3)),
        [10.0, 20.0, 40.0, 99.0, 99.0, 99.0, 50.0, 60.0, 80.0]
    );
    assert_eq!(
        values(&raw(&s, Op::InterpolateY, 3)),
        [10.0, 99.0, 40.0, 20.0, 99.0, 50.0, 50.0, 99.0, 80.0]
    );
    let order = ids(&s);
    let reversed = [
        order[8], order[7], order[6], order[5], order[4], order[3], order[2], order[1], order[0],
    ];
    assert_eq!(
        values(&Preview::new(&s, None, &reversed, 3, Op::Interpolate).unwrap()),
        [80.0, 60.0, 50.0, 50.0, 30.0, 20.0, 40.0, 20.0, 10.0]
    );
}
// Requiring anchors to be editable would make normal read-only interpolation endpoints unusable.
#[test]
fn unchanged_readonly_anchors_are_inputs_but_protected_targets_reject_atomically() {
    let mut s = fixture(
        "Engine.Map",
        "ratio",
        &["1000", "2000", "4000"],
        &["0"],
        &["10", "99", "40"],
        &[(0, "4"), (2, "8")],
    );
    let before = s.build_export().unwrap();
    let p = raw(&s, Op::Interpolate, 3);
    assert_eq!(p.changed_count(), 1);
    assert_eq!(p.stage(&mut s).unwrap(), 1);
    assert!(s.undo());
    assert_eq!(s.build_export().unwrap(), before);
    let s = fixture(
        "Engine.Map",
        "ratio",
        &["0", "1", "2"],
        &["0"],
        &["10", "99", "40"],
        &[(1, "4")],
    );
    let before = s.build_export().unwrap();
    for op in [Op::Smooth, Op::Interpolate] {
        assert!(Preview::new(&s, None, &ids(&s), 3, op).is_err());
    }
    assert_eq!(s.revision(), 0);
    assert_eq!(s.build_export().unwrap(), before);
}
// Missing/duplicate/turning axis sites must never silently fall back to index interpolation.
#[test]
fn invalid_axes_reject_interpolation_but_do_not_prevent_smoothing() {
    for xs in [["0", "0", "2"], ["0", "2", "1"]] {
        let s = fixture("Engine.Map", "ratio", &xs, &["0"], &["10", "99", "40"], &[]);
        for op in [Op::Interpolate, Op::InterpolateX] {
            assert!(Preview::new(&s, None, &ids(&s), 3, op).is_err());
        }
        assert!(Preview::new(&s, None, &ids(&s), 3, Op::Smooth).is_ok());
    }
    let s = line();
    let xml = String::from_utf8(s.build_export().unwrap())
        .unwrap()
        .replace("<Cell Site='1,0,0'>2000</Cell>", "");
    let s =
        CalibrationSession::new(CalibrationDocument::load(xml.as_bytes(), "missing axis").unwrap());
    assert!(Preview::new(&s, None, &ids(&s), 3, Op::Interpolate).is_err());
    assert!(Preview::new(&s, None, &ids(&s), 3, Op::Smooth).is_ok());
}
// Broken shape, repeated identity or a mixed row cannot become a partial operation.
#[test]
fn invalid_geometry_and_too_small_regions_reject_without_history() {
    let s = box_fixture();
    let all = ids(&s);
    for (selected, columns) in [
        (vec![], 3),
        (all.clone(), 0),
        (all.clone(), 4),
        (vec![all[0], all[0], all[2]], 3),
        (vec![all[0], all[3], all[2]], 3),
        (vec![all[0], all[1], all[3], all[4]], 3),
    ] {
        assert!(Preview::new(&s, None, &selected, columns, Op::Smooth).is_err());
    }
    for op in [
        Op::Smooth,
        Op::Interpolate,
        Op::InterpolateX,
        Op::InterpolateY,
    ] {
        assert!(Preview::new(&s, None, &[all[0], all[1]], 2, op).is_err());
    }
    assert!(
        Preview::new(
            &s,
            None,
            &[all[0], all[1], all[3], all[4]],
            2,
            Op::Interpolate
        )
        .is_err()
    );
    assert_eq!(s.revision(), 0);
    assert!(!s.can_undo());
}
// A preview made before another write must not stage even if its selected body looks unchanged.
#[test]
fn stale_source_revision_and_staged_current_values_are_respected() {
    let mut s = line();
    let old = raw(&s, Op::Interpolate, 3);
    s.stage("item:Engine.Map/Body/0,0,0", "13").unwrap();
    assert!(old.stage(&mut s).is_err());
    assert_eq!(values(&raw(&s, Op::Interpolate, 3)), [13.0, 22.0, 40.0]);
    let mut other = fixture(
        "Engine.Map",
        "ratio",
        &["1000", "2000", "4000"],
        &["0"],
        &["11", "99", "40"],
        &[],
    );
    assert!(old.stage(&mut other).is_err());
}
// A uniform selection is a no-op, including signed zero and exact source formatting.
#[test]
fn noops_preserve_signed_zero_source_tokens_and_history() {
    for value in ["-0.000E+00", " 1.00 "] {
        let mut s = fixture(
            "Engine.Map",
            "ratio",
            &["0", "1", "2"],
            &["0"],
            &[value, value, value],
            &[],
        );
        let before = s.build_export().unwrap();
        for op in [Op::Smooth, Op::Interpolate] {
            let p = raw(&s, op, 3);
            assert_eq!(p.changed_count(), 0);
            assert_eq!(p.stage(&mut s).unwrap(), 0);
            assert_eq!(s.revision(), 0);
            assert!(!s.can_undo());
            assert_eq!(s.build_export().unwrap(), before);
        }
    }
}

fn profiled(name: &str, unit: &str, values: &[&str]) -> (CalibrationSession, DisplayProfile) {
    let mut s = fixture(name, unit, &["1000", "2000", "4000"], &["0"], values, &[]);
    // Package axis metadata matches the generated configuration; all numbers are synthetic.
    let mut xml = String::from_utf8(s.build_export().unwrap())
        .unwrap()
        .replace("Unit='rpm'", "Unit='deg/s'");
    if name == "Ignition.Timing.Main" {
        xml = xml
            .replace(
                "<Y><Cells Type='f32' Unit='Pa'>",
                "<Y><Cells Type='f32' Unit='ratio'>",
            )
            .replace(
                "<Body>",
                "<Z><Cells Type='enum' Unit=''><Cell Site='0,0,0'>0</Cell></Cells></Z><Body>",
            );
    } else if name == "Engine.Efficiency.Value" {
        xml = xml.replace(
            "<Body>",
            "<Z><Cells Type='f32' Unit='Pa'><Cell Site='0,0,0'>5000</Cell></Cells></Z><Body>",
        );
    } else if name == "Pressure.Map" {
        let supported = std::str::from_utf8(synthetic::CONFIGURATION)
            .unwrap()
            .split_once("<Group Name=\"\">")
            .unwrap()
            .1
            .split_once("</Group>")
            .unwrap()
            .0;
        xml = xml.replace("</Configuration>", &format!("{supported}</Configuration>"));
    }
    s = CalibrationSession::new(
        CalibrationDocument::load(xml.as_bytes(), "profiled surface").unwrap(),
    );
    let definition = synthetic::DEFINITION_XML.replace("MaxSites=\"2\"", "MaxSites=\"3\"");
    let p = PackageUnits::from_bytes(
        &synthetic::package_from_xml(&definition),
        "synthetic package",
    )
    .unwrap()
    .bind(s.document())
    .unwrap();
    (s, p)
}
// Treating display % as ratio or timing degrees as BTDC would export the wrong sign/scale.
#[test]
fn display_projection_and_limits_remain_the_existing_native_authority() {
    for (name, unit, source, expected, display_unit) in [
        (
            "Ignition.Timing.Main",
            "deg",
            ["-10", "-90", "-40"],
            "-20",
            "°BTDC",
        ),
        (
            "Engine.Efficiency.Value",
            "ratio",
            [".5", "1.9", ".8"],
            "0.6",
            "%",
        ),
        (
            "Pressure.Map",
            "Pa",
            ["100000", "200000", "130000"],
            "110000",
            "kPa",
        ),
    ] {
        let (s, profile) = profiled(name, unit, &source);
        let p = Preview::new(&s, Some(&profile), &ids(&s), 3, Op::Interpolate).unwrap();
        assert_eq!(p.cells()[1].after, expected);
        assert_eq!(p.cells()[1].display_unit, display_unit);
    }
    let (s, profile) = profiled("Ignition.Timing.Main", "deg", &["-100", "-20", "-110"]);
    assert!(Preview::new(&s, Some(&profile), &ids(&s), 3, Op::Interpolate).is_err());
    let other = line();
    assert!(Preview::new(&other, Some(&profile), &ids(&other), 3, Op::Smooth).is_err());
}

// Numeric surface results use the existing direct-f32 conversion, not a shortest-decimal f64 hop.
#[test]
fn interpolation_midpoints_and_nonzero_underflow_use_native_f32_rules() {
    let s = fixture(
        "Engine.Map",
        "ratio",
        &["0", "1", "2"],
        &["0"],
        &["1", "2", "1.00000011920928955078125"],
        &[],
    );
    assert_eq!(
        values(&raw(&s, Op::Interpolate, 3))[1].to_bits(),
        1.0_f32.to_bits()
    );
    let s = fixture(
        "Engine.Map",
        "ratio",
        &["0", "1", "2"],
        &["0"],
        &["1.401298464324817e-45", "0", "0"],
        &[],
    );
    assert!(Preview::new(&s, None, &ids(&s), 3, Op::Smooth).is_err());
    let s = fixture(
        "Engine.Map",
        "ratio",
        &["0", "2", "3"],
        &["0"],
        &["1.401298464324817e-45", "0", "0"],
        &[],
    );
    assert!(Preview::new(&s, None, &ids(&s), 3, Op::Interpolate).is_err());
}

// A foreign table/plane/axis/parameter is not a legitimate extension of a surface rectangle.
#[test]
fn nonbody_and_cross_plane_or_table_inputs_are_rejected() {
    let s = line();
    let original = String::from_utf8(s.build_export().unwrap()).unwrap();
    let expanded=original.replace("</Cells></Body>","<Cell Site='2,0,1'>40</Cell></Cells></Body>").replace("</Configuration>","<Parameter Name='Other.Value'><Cell Type='f32' Unit='ratio'>5</Cell></Parameter><Table Name='Other.Map'><Body><Cells Type='f32' Unit='ratio'><Cell Site='2,0,0'>40</Cell></Cells></Body></Table></Configuration>");
    let s =
        CalibrationSession::new(CalibrationDocument::load(expanded.as_bytes(), "mixed").unwrap());
    for last in [
        "item:Engine.Map/Body/2,0,1",
        "item:Other.Map/Body/2,0,0",
        "item:Engine.Map/X/2,0,0",
        "item:Other.Value/Parameter/0,0,0",
    ] {
        assert!(
            Preview::new(
                &s,
                None,
                &[
                    "item:Engine.Map/Body/0,0,0",
                    "item:Engine.Map/Body/1,0,0",
                    last
                ],
                3,
                Op::Smooth
            )
            .is_err()
        );
    }
    let s = fixture(
        "Engine.Map",
        "ratio",
        &["0", "1", "2"],
        &["0"],
        &["NaN", "99", "40"],
        &[],
    );
    assert!(Preview::new(&s, None, &ids(&s), 3, Op::Smooth).is_err());
}
