use ecuworkbench_core::tracking::{EfficiencyTracker, LogChannelMapping, TrackingErrorKind};
use ecuworkbench_core::{
    CalibrationDocument, CalibrationSession,
    log::LogDocument,
    package_units::{DisplayProfile, PackageUnits},
};
#[allow(dead_code)]
#[path = "support/synthetic_package.rs"]
mod synthetic;

fn context(source: &[u8]) -> (CalibrationDocument, DisplayProfile) {
    let document = CalibrationDocument::load(source, "synthetic-tracking").unwrap();
    let profile = PackageUnits::from_bytes(synthetic::PACKAGE, "synthetic-package")
        .unwrap()
        .bind(&document)
        .unwrap();
    (document, profile)
}
fn csv(units: &str, rows: &str) -> LogDocument {
    LogDocument::from_motec_csv(
        format!("Format,MoTeC CSV File\nTime,Repeated,Repeated,Lambda\ns,{units},LA\n{rows}")
            .as_bytes(),
        "synthetic-tracking.csv",
    )
    .unwrap()
}
fn mapping(log: &LogDocument) -> LogChannelMapping {
    LogChannelMapping::bind(log, log.channels()[0].id(), log.channels()[1].id()).unwrap()
}
fn changed_fuel(replacement: impl FnOnce(&str) -> String) -> Vec<u8> {
    String::from_utf8(synthetic::fuel_configuration())
        .unwrap()
        .replace(synthetic::FUEL_TABLES, &replacement(synthetic::FUEL_TABLES))
        .into_bytes()
}

// Missing tracking, rounded headings, or swapped axis coordinates would lose these four IDs.
#[test]
fn cursor_sample_tracks_four_exact_stored_efficiency_corners() {
    let source = synthetic::fuel_configuration();
    let document = CalibrationDocument::load(&source, "synthetic-tracking").unwrap();
    let profile = PackageUnits::from_bytes(synthetic::PACKAGE, "synthetic-package")
        .unwrap()
        .bind(&document)
        .unwrap();
    let log = LogDocument::from_motec_csv(
        b"Format,MoTeC CSV File\nTime,RPM,Manifold Pressure,Lambda\ns,rpm,kPa,LA\n0,750,150,.9\n",
        "synthetic-tracking.csv",
    )
    .unwrap();
    let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
    let mapping =
        LogChannelMapping::bind(&log, log.channels()[0].id(), log.channels()[1].id()).unwrap();
    let point = tracker.locate(&log, &mapping, 0).unwrap();
    assert_eq!(point.row, 0);
    assert_eq!((point.rpm, point.pressure_kpa), (750.0, 150.0));
    assert_eq!(
        point.coordinates,
        [[0, 0, 0], [1, 0, 0], [0, 1, 0], [1, 1, 0]]
    );
    assert_eq!(
        point.cell_ids,
        [
            "item:Engine.Efficiency.Value/Body/0,0,0",
            "item:Engine.Efficiency.Value/Body/1,0,0",
            "item:Engine.Efficiency.Value/Body/0,1,0",
            "item:Engine.Efficiency.Value/Body/1,1,0",
        ]
    );
    assert_eq!(document.source_hash(), tracker.calibration_hash());
    assert_eq!(profile.identity(), tracker.profile_identity());
    assert_eq!(tracker.table_id(), "item:Engine.Efficiency.Value");
    assert_eq!(tracker.z_site(), 0);
    assert_eq!(mapping.source_hash(), log.source_hash());
    assert_eq!(mapping.rpm_channel_id(), log.channels()[0].id());
    assert_eq!(mapping.pressure_channel_id(), log.channels()[1].id());
}

// A nearest-cell implementation, wrong pressure scale, or name-based mapping loses these results.
#[test]
fn exact_headings_and_pa_units_resolve_one_or_two_cells_by_channel_identity() {
    let (document, profile) = context(&synthetic::fuel_configuration());
    let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
    let log = csv("rpm,Pa", "0,500,150000,.9\n1,1000,200000,1\n");
    let mapping = mapping(&log);
    assert_ne!(mapping.rpm_channel_id(), mapping.pressure_channel_id());
    assert_eq!(
        tracker.locate(&log, &mapping, 0).unwrap().coordinates,
        [[0, 0, 0], [0, 1, 0]]
    );
    let exact = tracker.locate(&log, &mapping, 1).unwrap();
    assert_eq!(exact.coordinates, [[1, 1, 0]]);
    assert_eq!(exact.pressure_kpa, 200.0);
}

// Rounded package axis labels would falsely accept 1000.2 RPM as an exact upper heading.
#[test]
fn tracking_uses_precise_axis_values_not_painted_heading_labels() {
    let source = changed_fuel(|fuel| fuel.replacen(">6000</Cell>", ">6001</Cell>", 1));
    let (document, profile) = context(&source);
    let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
    let log = csv("rpm,kPa", "0,1000.16,150,.9\n1,1000.2,150,.9\n");
    let mapping = mapping(&log);
    assert_eq!(tracker.locate(&log, &mapping, 0).unwrap().cell_ids.len(), 4);
    assert_eq!(
        tracker.locate(&log, &mapping, 1).unwrap_err().kind(),
        TrackingErrorKind::OutOfRange
    );
}

// Reserve duplicates must neither disable unrelated interior points nor choose a guessed active site.
#[test]
fn duplicate_reserve_groups_are_ambiguous_only_when_used_as_bounds() {
    let source = changed_fuel(|fuel| {
        fuel.replacen(
            "</Cells></X>",
            "<Cell Site=\"2,0,0\">0</Cell><Cell Site=\"3,0,0\">0</Cell></Cells></X>",
            1,
        )
        .replacen(
            "</Cells></Y>",
            "<Cell Site=\"0,3,0\">0</Cell></Cells></Y>",
            1,
        )
    });
    let document = CalibrationDocument::load(&source, "synthetic-reserves").unwrap();
    let definition = synthetic::DEFINITION_XML
        .replace("MaxSites=\"2\"", "MaxSites=\"4\"")
        .replace("MaxSites=\"3\"", "MaxSites=\"4\"");
    let profile = PackageUnits::from_bytes(
        &synthetic::package_from_xml(&definition),
        "synthetic-reserves",
    )
    .unwrap()
    .bind(&document)
    .unwrap();
    let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
    let log = csv(
        "rpm,kPa",
        "0,750,150,.9\n1,250,150,.9\n2,0,150,.9\n3,750,50,.9\n4,750,0,.9\n",
    );
    let mapping = mapping(&log);
    assert_eq!(
        tracker.locate(&log, &mapping, 0).unwrap().coordinates,
        [[0, 0, 0], [1, 0, 0], [0, 1, 0], [1, 1, 0]]
    );
    for row in 1..5 {
        assert_eq!(
            tracker.locate(&log, &mapping, row).unwrap_err().kind(),
            TrackingErrorKind::AmbiguousHeading
        );
    }
}

// Omitting a bounding body site cannot silently turn a rectangle into a different cell selection.
#[test]
fn missing_or_protected_bounding_body_cells_are_unavailable() {
    let missing = changed_fuel(|fuel| fuel.replacen("<Cell Site=\"1,1,0\">1.5</Cell>", "", 1));
    let protected = changed_fuel(|fuel| {
        fuel.replacen(
            "<Cell Site=\"1,1,0\">1.5</Cell>",
            "<Cell Site=\"1,1,0\" State=\"1\">1.5</Cell>",
            1,
        )
    });
    let log = csv("rpm,kPa", "0,750,150,.9\n");
    let mapping = mapping(&log);
    for (source, expected) in [
        (missing, TrackingErrorKind::MissingCell),
        (protected, TrackingErrorKind::ProtectedCell),
    ] {
        let (document, profile) = context(&source);
        let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
        assert_eq!(
            tracker.locate(&log, &mapping, 0).unwrap_err().kind(),
            expected
        );
    }
}

// Opaque flagged axis State cannot be interpreted as a usable physical heading.
#[test]
fn flagged_axes_are_rejected_and_known_zero_state_forms_remain_usable() {
    for state in ["1", "unknown", ""] {
        let source = changed_fuel(|fuel| {
            fuel.replacen(
                "<Cell Site=\"1,0,0\">6000</Cell>",
                &format!("<Cell Site=\"1,0,0\" State=\"{state}\">6000</Cell>"),
                1,
            )
        });
        let (document, profile) = context(&source);
        assert_eq!(
            EfficiencyTracker::prepare(&document, &profile, 0)
                .unwrap_err()
                .kind(),
            TrackingErrorKind::InvalidAxis
        );
    }
    let source = changed_fuel(|fuel| {
        fuel.replacen(
            "<Cell Site=\"1,0,0\">6000</Cell>",
            "<Cell Site=\"1,0,0\" State=\"000\">6000</Cell>",
            1,
        )
    });
    let (document, profile) = context(&source);
    let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
    let log = csv("rpm,kPa", "0,750,150,.9\n");
    assert_eq!(
        tracker
            .locate(&log, &mapping(&log), 0)
            .unwrap()
            .cell_ids
            .len(),
        4
    );
}

// Equal physical Z headings do not identify a slice; only the explicitly selected stored site does.
#[test]
fn manual_z_site_is_preserved_despite_duplicate_physical_z_values() {
    let (document, profile) = context(&synthetic::fuel_configuration());
    let tracker = EfficiencyTracker::prepare(&document, &profile, 1).unwrap();
    let log = csv("rpm,kPa", "0,500,100,.9\n");
    assert_eq!(tracker.z_site(), 1);
    assert_eq!(
        tracker.locate(&log, &mapping(&log), 0).unwrap().coordinates,
        [[0, 0, 1]]
    );
    assert_eq!(
        EfficiencyTracker::prepare(&document, &profile, 2)
            .unwrap_err()
            .kind(),
        TrackingErrorKind::InvalidSlice
    );
}

// A stale profile or mapping cannot silently attach observations from another immutable source.
#[test]
fn source_and_profile_identity_changes_require_explicit_rebinding() {
    let (document, profile) = context(&synthetic::fuel_configuration());
    let other_source = changed_fuel(|fuel| fuel.replacen(">.8125</Cell>", ">.9</Cell>", 1));
    let other_document = CalibrationDocument::load(&other_source, "synthetic-other").unwrap();
    assert_eq!(
        EfficiencyTracker::prepare(&other_document, &profile, 0)
            .unwrap_err()
            .kind(),
        TrackingErrorKind::ProfileMismatch
    );
    let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
    let log = csv("rpm,kPa", "0,750,150,.9\n");
    let old_mapping = mapping(&log);
    let other_log = csv("rpm,kPa", "0,800,150,.9\n");
    assert_eq!(
        tracker
            .locate(&other_log, &old_mapping, 0)
            .unwrap_err()
            .kind(),
        TrackingErrorKind::SourceMismatch
    );
}

// A similarly named channel or a pressure reference conversion must not be guessed.
#[test]
fn mappings_require_distinct_existing_ids_and_exact_supported_units() {
    let log = csv("rpm,kPa", "0,750,150,.9\n");
    for (rpm, pressure) in [
        ("missing", log.channels()[1].id()),
        (log.channels()[0].id(), "missing"),
        (log.channels()[0].id(), log.channels()[0].id()),
    ] {
        assert_eq!(
            LogChannelMapping::bind(&log, rpm, pressure)
                .unwrap_err()
                .kind(),
            TrackingErrorKind::MissingMapping
        );
    }
    for units in ["RPM,kPa", "rpm,psi", "rpm,bar", "rpm,kPa a", "rpm,"] {
        let log = csv(units, "0,750,150,.9\n");
        assert_eq!(
            LogChannelMapping::bind(&log, log.channels()[0].id(), log.channels()[1].id())
                .unwrap_err()
                .kind(),
            TrackingErrorKind::UnsupportedUnit
        );
    }
}

// Missing readings and values beyond the stored ranges must clear the result, never clamp/fill it.
#[test]
fn gaps_bad_readings_and_outside_points_do_not_produce_cell_ids() {
    let (document, profile) = context(&synthetic::fuel_configuration());
    let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
    let log = csv(
        "rpm,kPa",
        "0,,150,.9\n1,NaN,150,.9\n2,750,NaN,.9\n3,750,,.9\n4,unknown,150,.9\n5,1e9999,150,.9\n6,499,150,.9\n7,1001,150,.9\n8,750,-1,.9\n9,750,201,.9\n",
    );
    let mapping = mapping(&log);
    for row in 0..6 {
        assert_eq!(
            tracker.locate(&log, &mapping, row).unwrap_err().kind(),
            TrackingErrorKind::MissingSample
        );
    }
    for row in 6..10 {
        assert_eq!(
            tracker.locate(&log, &mapping, row).unwrap_err().kind(),
            TrackingErrorKind::OutOfRange
        );
    }
    assert_eq!(
        tracker.locate(&log, &mapping, 10).unwrap_err().kind(),
        TrackingErrorKind::MissingSample
    );
}

// Tracking must not consume staged calibration edits, rewrite log bytes, or create undo actions.
#[test]
fn tracking_preserves_source_bytes_staged_changes_and_undo_redo() {
    let source = synthetic::fuel_configuration();
    let (document, profile) = context(&source);
    let tracker = EfficiencyTracker::prepare(&document, &profile, 0).unwrap();
    let mut session = CalibrationSession::new(document);
    session
        .stage("item:Engine.Efficiency.Value/Body/1,0,0", ".5")
        .unwrap();
    let export = session.build_export().unwrap();
    let revision = session.revision();
    let log = csv("rpm,kPa", "0,750,150,.9\n1,500,100,1\n");
    let bytes = log.source_bytes().to_vec();
    let mapping = mapping(&log);
    for row in 0..2 {
        tracker.locate(&log, &mapping, row).unwrap();
    }
    assert_eq!(session.revision(), revision);
    assert_eq!(session.changes().len(), 1);
    assert_eq!(session.build_export().unwrap(), export);
    assert_eq!(log.source_bytes(), bytes);
    assert!(session.undo());
    assert_eq!(session.build_export().unwrap(), source);
    assert!(session.redo());
    assert_eq!(session.build_export().unwrap(), export);
}
