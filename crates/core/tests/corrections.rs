use ecuworkbench_core::corrections::*;
use ecuworkbench_core::corrections::{CorrectionMethod, scalar_correction};
use ecuworkbench_core::{
    CalibrationDocument, CalibrationSession,
    log::LogDocument,
    package_units::{DisplayProfile, PackageUnits},
};
#[path = "support/synthetic_ld.rs"]
mod ld_fixture;
#[allow(dead_code)]
#[path = "support/synthetic_package.rs"]
mod synthetic;

fn context() -> (CalibrationSession, DisplayProfile) {
    let source = String::from_utf8(synthetic::fuel_configuration())
        .unwrap()
        .replace(
            "<Cell Site=\"0,0,0\">.8125</Cell>",
            "<Cell Site=\"0,0,0\">.3125</Cell>",
        );
    let document = CalibrationDocument::load(source.as_bytes(), "synthetic-corrections").unwrap();
    let profile = PackageUnits::from_bytes(synthetic::PACKAGE, "synthetic")
        .unwrap()
        .bind(&document)
        .unwrap();
    (CalibrationSession::new(document), profile)
}
const NAMES: [&str; 11] = [
    "Engine Speed",
    "Manifold Pressure",
    "Exhaust.Lambda.Normalised",
    "Mixture Aim",
    "Coolant Temperature",
    "Engine Run Time",
    "Engine Overrun State",
    "Selected idle flag",
    "Selected crank flag",
    "Selected launch flag",
    "Selected cut flag",
];
const UNITS: [&str; 11] = ["rpm", "kPa", "LA", "LA", "C", "s", "", "", "", "", ""];
fn log(rows: &str) -> LogDocument {
    LogDocument::from_motec_csv(
        format!(
            "Format,MoTeC CSV File\nTime,{}\ns,{}\n{rows}",
            NAMES.join(","),
            UNITS.join(",")
        )
        .as_bytes(),
        "synthetic.csv",
    )
    .unwrap()
}
fn request(log: &LogDocument) -> CorrectionRequest {
    CorrectionRequest {
        method: CorrectionMethod::RecordedNormalised,
        bindings: CorrectionRole::required(CorrectionMethod::RecordedNormalised)
            .into_iter()
            .map(|role| {
                let index = match role {
                    CorrectionRole::EngineSpeed => 0,
                    CorrectionRole::ManifoldPressure => 1,
                    CorrectionRole::NormalisedLambda => 2,
                    CorrectionRole::MixtureAim => 3,
                    CorrectionRole::Coolant => 4,
                    CorrectionRole::EngineRunTime => 5,
                    CorrectionRole::Overrun => 6,
                    CorrectionRole::Idle => 7,
                    CorrectionRole::Cranking => 8,
                    CorrectionRole::Launch => 9,
                    CorrectionRole::FuelCut => 10,
                    _ => unreachable!(),
                };
                CorrectionBinding {
                    role,
                    channel_id: log.channels()[index].id().into(),
                    inactive_value: Some(0.),
                    inactive_confirmed: true,
                }
            })
            .collect(),
        region: CorrectionRegion {
            x_sites: vec![0],
            y_sites: vec![0],
            z_site: 0,
        },
        minimum_residence_tenths: 0,
    }
}

// Losing the named operation order, trim or per-record clamp changes these independently fixed bits.
#[test]
fn scalar_profiles_match_recorded_reference_bits_and_bounds() {
    for (method, baseline, lambda, aim, trim, expected) in [
        (
            CorrectionMethod::RecordedNormalised,
            1.,
            1.,
            1.,
            None,
            0x3f800000,
        ),
        (
            CorrectionMethod::RecordedNormalised,
            1.,
            1.1,
            1.,
            None,
            0x3f8ccccd,
        ),
        (
            CorrectionMethod::RecordedNormalised,
            0.1,
            0.2,
            1.,
            None,
            0x3dcccccd,
        ),
        (
            CorrectionMethod::RecordedNormalised,
            1.5,
            2.,
            1.,
            None,
            0x40000000,
        ),
        (
            CorrectionMethod::OrdinaryBank1Trim,
            1.,
            1.1,
            1.,
            Some(0.9),
            0x3f7d70a4,
        ),
        (
            CorrectionMethod::OrdinaryBank1Trim,
            1.,
            0.1,
            1.,
            Some(2.),
            0x3e4ccccd,
        ),
    ] {
        let result = scalar_correction(method, baseline, lambda, aim, trim).unwrap();
        assert_eq!(result.after_clamp_ratio.to_bits(), expected);
        assert_eq!(
            result.clamped,
            result.before_clamp_ratio != result.after_clamp_ratio
        );
    }
}

// Invalid lambda/aim and absent trim must reject rather than manufacture a unity operand.
#[test]
fn scalar_rejects_missing_nonpositive_nonfinite_and_out_of_range_operands() {
    for (method, baseline, lambda, aim, trim, code) in [
        (
            CorrectionMethod::RecordedNormalised,
            1.,
            0.199,
            1.,
            None,
            "LAMBDA_OUT_OF_RANGE",
        ),
        (
            CorrectionMethod::RecordedNormalised,
            1.,
            1.,
            0.199,
            None,
            "MIXTURE_AIM_BELOW_MINIMUM",
        ),
        (
            CorrectionMethod::RecordedNormalised,
            f64::NAN,
            1.,
            1.,
            None,
            "NONPOSITIVE_OR_NONFINITE",
        ),
        (
            CorrectionMethod::OrdinaryBank1Trim,
            1.,
            1.,
            1.,
            None,
            "MISSING_TRIM",
        ),
        (
            CorrectionMethod::OrdinaryBank1Trim,
            1.,
            2.,
            1.,
            Some(1.05),
            "LAMBDA_OUT_OF_RANGE",
        ),
    ] {
        assert_eq!(
            scalar_correction(method, baseline, lambda, aim, trim)
                .unwrap_err()
                .issues[0]
                .code,
            code
        );
    }
}

// Treating rounded labels as operands, ties-even quantization or automatic staging corrupts the proposal.
#[test]
fn analysis_half_up_preview_preserves_source_and_cap_is_only_visual() {
    let (session, profile) = context();
    let log = log("0,500,100,1,1,80,10,0,0,0,0,0\n");
    let request = request(&log);
    assert!(readiness(&session, &profile, &log, &request).is_empty());
    let original = session.build_export().unwrap();
    let preview = calculate(&session, &profile, &log, &request, |_, _| false).unwrap();
    assert_eq!(
        (preview.accepted, preview.rejected, preview.cells.len()),
        (1, 0, 1)
    );
    let cell = &preview.cells[0];
    assert_eq!(cell.median_ratio, 0.3125);
    assert_eq!(cell.suggested_percent, "31.3");
    assert_eq!(cell.proposed_native.parse::<f32>().unwrap(), 0.313_f32);
    assert_eq!(display_capped_change(25., 10.), Some(10.));
    assert_eq!(display_capped_change(-25., 10.), Some(-10.));
    assert_eq!(preview.cells[0].suggested_percent, "31.3");
    assert_eq!(session.build_export().unwrap(), original);
    assert_eq!(session.revision(), 0);
    assert!(preview.is_current(&session, &profile, &log, &request));
}

// Missing state declarations and unrelated runtime/normalized channel names cannot silently become eligible.
#[test]
fn analysis_readiness_reports_every_missing_role_and_unconfirmed_state() {
    let (session, profile) = context();
    let log = log("0,500,100,1,1,80,10,0,0,0,0,0\n");
    let mut request = request(&log);
    request.bindings.clear();
    let issues = readiness(&session, &profile, &log, &request);
    assert_eq!(
        issues
            .iter()
            .filter(|issue| issue.code == "MISSING_CHANNEL")
            .count(),
        11
    );
    request = self::request(&log);
    request
        .bindings
        .iter_mut()
        .find(|binding| binding.role == CorrectionRole::Idle)
        .unwrap()
        .inactive_confirmed = false;
    assert!(
        readiness(&session, &profile, &log, &request)
            .iter()
            .any(|issue| issue.code == "UNCONFIRMED_STATE"
                && issue.role == Some(CorrectionRole::Idle))
    );
    request = self::request(&log);
    request.bindings[2].channel_id = log.channels()[3].id().into();
    let issues = readiness(&session, &profile, &log, &request);
    assert!(
        issues
            .iter()
            .any(|issue| issue.code == "UNSUPPORTED_IDENTITY")
    );
    assert!(issues.iter().any(|issue| issue.code == "DUPLICATE_CHANNEL"));
}

// Active idle/crank/launch/cut and overrun must exclude records without changing measurements or the tune.
#[test]
fn analysis_required_state_exclusions_have_exact_counts_and_overrun_attribution() {
    let (session, profile) = context();
    let log = log(concat!(
        "0,500,100,1,1,80,10,0,0,0,0,0\n",
        "1,500,100,1,1,80,10,1,0,0,0,0\n",
        "2,500,100,1,1,80,10,0,1,0,0,0\n",
        "3,500,100,1,1,80,10,0,0,1,0,0\n",
        "4,500,100,1,1,80,10,0,0,0,1,0\n",
        "5,500,100,1,1,80,10,0,0,0,0,1\n",
        "6,500,100,1,1,80,6,0,0,0,0,0\n",
        "7,500,100,1,1,59.9,10,0,0,0,0,0\n",
        "8,500,100,2.1,1,80,10,0,0,0,0,0\n",
        "9,500,100,1,0.1,80,10,0,0,0,0,0\n"
    ));
    let request = request(&log);
    let preview = calculate(&session, &profile, &log, &request, |_, _| false).unwrap();
    assert_eq!((preview.accepted, preview.rejected), (1, 9));
    for code in [
        "OVERRUN_ACTIVE",
        "IDLE_ACTIVE",
        "CRANKING_ACTIVE",
        "LAUNCH_ACTIVE",
        "FUEL_CUT_ACTIVE",
        "ENGINE_RUNTIME_TOO_SHORT",
        "COOLANT_OUT_OF_RANGE",
        "LAMBDA_OUT_OF_RANGE",
        "MIXTURE_AIM_BELOW_MINIMUM",
    ] {
        assert_eq!(preview.reasons.get(code), Some(&1), "{code}");
    }
    assert_eq!(preview.overrun_excluded_cells.get(&[0, 0, 0]), Some(&1));
}

// Preview identity must include draft/history revision; explicit stage is one existing atomic undoable action.
#[test]
fn analysis_preview_freshness_cancel_and_grouped_stage_are_explicit() {
    let (mut session, profile) = context();
    let log = log("0,500,100,1,1,80,10,0,0,0,0,0\n");
    let request = request(&log);
    let original = session.build_export().unwrap();
    let preview = calculate(&session, &profile, &log, &request, |_, _| false).unwrap();
    let proposals: Vec<_> = preview
        .cells
        .iter()
        .map(|cell| (cell.cell_id.as_str(), cell.proposed_native.as_str()))
        .collect();
    assert_eq!(session.stage_many(&proposals).unwrap(), 1);
    assert!(!preview.is_current(&session, &profile, &log, &request));
    assert!(session.undo());
    assert_eq!(session.build_export().unwrap(), original);
    assert!(!preview.is_current(&session, &profile, &log, &request));
    let error = calculate(&session, &profile, &log, &request, |_, _| true).unwrap_err();
    assert_eq!(error.issues[0].code, "CANCELLED");
}

// A residence threshold must use exact decimal time rather than an f64 value rounded up to0.1.
#[test]
fn analysis_duration_and_outside_region_use_exact_supported_coordinates() {
    let (session, profile) = context();
    let log = log(
        "0,500,100,1,1,80,10,0,0,0,0,0\n0.09999999999999999999,500,100,1,1,80,10,0,0,0,0,0\n0.1,500,100,1,1,80,10,0,0,0,0,0\n0.2,501,100,1,1,80,10,0,0,0,0,0\n",
    );
    let mut request = request(&log);
    request.minimum_residence_tenths = 1;
    let preview = calculate(&session, &profile, &log, &request, |_, _| false).unwrap();
    assert_eq!((preview.accepted, preview.rejected), (1, 3));
    assert_eq!(preview.reasons.get("CELL_DURATION_TOO_SHORT"), Some(&2));
    assert_eq!(preview.reasons.get("OUTSIDE_REGION"), Some(&1));
}

// Ordinary lambda must retain Bank1 trim arithmetic and cannot impersonate the normalized method.
#[test]
fn analysis_ordinary_profile_uses_explicit_bank1_trim_and_refuses_substitution() {
    let (session, profile) = context();
    let mut names = NAMES.to_vec();
    names[2] = "Exhaust.Lambda";
    names.push("Fuel Closed Loop Control Bank 1 Trim");
    let mut units = UNITS.to_vec();
    units.push("ratio");
    let log = LogDocument::from_motec_csv(
        format!(
            "Format,MoTeC CSV File\nTime,{}\ns,{}\n0,500,100,1.1,1,80,10,0,0,0,0,0,0.9\n",
            names.join(","),
            units.join(",")
        )
        .as_bytes(),
        "ordinary.csv",
    )
    .unwrap();
    let mut request = request(&log);
    request.method = CorrectionMethod::OrdinaryBank1Trim;
    request
        .bindings
        .iter_mut()
        .find(|binding| binding.role == CorrectionRole::NormalisedLambda)
        .unwrap()
        .role = CorrectionRole::ExhaustLambda;
    request.bindings.push(CorrectionBinding {
        role: CorrectionRole::Bank1Trim,
        channel_id: log.channels()[11].id().into(),
        inactive_value: None,
        inactive_confirmed: false,
    });
    let preview = calculate(&session, &profile, &log, &request, |_, _| false).unwrap();
    assert_eq!(preview.cells[0].suggested_percent, "30.9");
    request.method = CorrectionMethod::RecordedNormalised;
    request
        .bindings
        .retain(|binding| binding.role != CorrectionRole::Bank1Trim);
    request
        .bindings
        .iter_mut()
        .find(|binding| binding.role == CorrectionRole::ExhaustLambda)
        .unwrap()
        .role = CorrectionRole::NormalisedLambda;
    assert!(
        readiness(&session, &profile, &log, &request)
            .iter()
            .any(|issue| issue.code == "UNSUPPORTED_IDENTITY")
    );
}

// Sample navigation must not hold slow channels or promote invalid native markers into calculations.
#[test]
fn analysis_native_profile_uses_only_exact_intersections_and_valid_native_markers() {
    let (session, profile) = context();
    let values = [500_f32, 100., 1., 1., 80., 10., 0., 0., 0., 0., 0.];
    let specs: Vec<_> = NAMES
        .iter()
        .zip(UNITS)
        .enumerate()
        .map(|(index, (name, unit))| {
            let fast = index == 0;
            let mut markers = vec![(0, 0), (1, 0)];
            if index == 4 {
                markers.extend([(0, 1), (1, 2)]);
            }
            ld_fixture::ChannelSpec {
                name,
                unit,
                rate: if fast { 10 } else { 5 },
                tag: 7,
                samples: vec![values[index].to_bits(); if fast { 4 } else { 2 }],
                markers,
            }
        })
        .collect();
    let bytes = ld_fixture::build(&specs);
    let log = LogDocument::from_motec_ld(&bytes, "synthetic.ld").unwrap();
    let request = request(&log);
    let preview = calculate(&session, &profile, &log, &request, |_, _| false).unwrap();
    assert_eq!(
        (preview.total_rows, preview.accepted, preview.rejected),
        (4, 1, 3)
    );
    assert_eq!(preview.reasons.get("MISSING_EXACT_SAMPLE"), Some(&2));
    assert_eq!(preview.reasons.get("SOURCE_INVALID"), Some(&1));
    assert_eq!(
        preview.records[0]
            .sample_indices
            .iter()
            .find(|(role, _)| *role == CorrectionRole::Coolant)
            .unwrap()
            .1,
        0
    );
    assert_eq!(log.source_bytes(), bytes);
}

// Stored duplicates, holes, protected cells and absent Z headings must block rather than infer active shape.
#[test]
fn analysis_region_rejects_ambiguous_holes_and_protected_targets() {
    let (session, profile) = context();
    let log = log("0,500,100,1,1,80,10,0,0,0,0,0\n");
    let mut request = request(&log);
    request.region.x_sites = vec![0, 1];
    request.region.y_sites = vec![0, 1];
    request.region.z_site = 1;
    assert!(
        readiness(&session, &profile, &log, &request)
            .iter()
            .any(|issue| issue.code == "MISSING_CELL")
    );
    let source = String::from_utf8(synthetic::fuel_configuration())
        .unwrap()
        .replace(
            "<Cell Site=\"0,1,0\">200000</Cell>",
            "<Cell Site=\"0,1,0\">100000</Cell>",
        );
    let document = CalibrationDocument::load(source.as_bytes(), "duplicate").unwrap();
    let profile = PackageUnits::from_bytes(synthetic::PACKAGE, "synthetic")
        .unwrap()
        .bind(&document)
        .unwrap();
    let session = CalibrationSession::new(document);
    request.region.z_site = 0;
    assert!(
        readiness(&session, &profile, &log, &request)
            .iter()
            .any(|issue| issue.code == "AMBIGUOUS_REGION")
    );
    let source = String::from_utf8(synthetic::fuel_configuration())
        .unwrap()
        .replace(
            "<Cell Site=\"0,0,0\">.8125</Cell>",
            "<Cell Site=\"0,0,0\" State=\"1\">.8125</Cell>",
        );
    let document = CalibrationDocument::load(source.as_bytes(), "protected").unwrap();
    let profile = PackageUnits::from_bytes(synthetic::PACKAGE, "synthetic")
        .unwrap()
        .bind(&document)
        .unwrap();
    let session = CalibrationSession::new(document);
    assert!(
        readiness(&session, &profile, &log, &request)
            .iter()
            .any(|issue| issue.code == "PROTECTED_TARGET")
    );
}

// Checked duration arithmetic must explicitly reject unrepresentable timestamps and never float-round them.
#[test]
fn analysis_extreme_residence_clock_is_reported_in_readiness() {
    let (session, profile) = context();
    let log = log("1e100,500,100,1,1,80,10,0,0,0,0,0\n");
    let mut request = request(&log);
    request.minimum_residence_tenths = 1;
    assert!(
        readiness(&session, &profile, &log, &request)
            .iter()
            .any(|issue| issue.code == "RESIDENCE_CLOCK_UNSUPPORTED")
    );
    request.minimum_residence_tenths = 0;
    assert_eq!(
        calculate(&session, &profile, &log, &request, |_, _| false)
            .unwrap()
            .accepted,
        1
    );
}

// Cancellation arriving during aggregation must prevent the final preview from publishing.
#[test]
fn analysis_cancel_at_publication_discards_aggregated_preview() {
    let (session, profile) = context();
    let log = log("0,500,100,1,1,80,10,0,0,0,0,0\n");
    let request = request(&log);
    let mut completed_callbacks = 0;
    let result = calculate(&session, &profile, &log, &request, |processed, total| {
        if processed == total {
            completed_callbacks += 1;
        }
        completed_callbacks >= 2
    });
    assert_eq!(result.unwrap_err().issues[0].code, "CANCELLED");
    assert_eq!(session.revision(), 0);
}

// Taking input medians before the equation or clamping after the aggregate produces a different result.
#[test]
fn analysis_aggregates_clamped_record_results_and_keeps_unclamped_evidence() {
    let (session, profile) = context();
    let log = log("0,500,100,1,1,80,10,0,0,0,0,0\n1,500,100,1.9,0.2,80,10,0,0,0,0,0\n");
    let request = request(&log);
    let preview = calculate(&session, &profile, &log, &request, |_, _| false).unwrap();
    assert_eq!(preview.cells[0].median_ratio, 1.15625);
    assert_eq!(preview.cells[0].suggested_percent, "115.6");
    assert_eq!(preview.cells[0].clamped_records, 1);
    assert!(
        preview.records[1]
            .result
            .as_ref()
            .unwrap()
            .before_clamp_ratio
            > 2.
    );
    assert_eq!(
        preview.records[1]
            .result
            .as_ref()
            .unwrap()
            .after_clamp_ratio,
        2.
    );
}

// Confirmed custom flags need their declared inactive value; ECU uptime still cannot substitute runtime.
#[test]
fn analysis_state_declarations_and_runtime_identity_are_not_guessed() {
    let (session, profile) = context();
    let log = log("0,500,100,1,1,80,10,0,1,0,0,0\n");
    let mut request = request(&log);
    request
        .bindings
        .iter_mut()
        .find(|binding| binding.role == CorrectionRole::Idle)
        .unwrap()
        .inactive_value = Some(1.);
    assert_eq!(
        calculate(&session, &profile, &log, &request, |_, _| false)
            .unwrap()
            .accepted,
        1
    );
    let mut names = NAMES;
    names[5] = "ECU.Uptime";
    let uptime = LogDocument::from_motec_csv(
        format!(
            "Format,MoTeC CSV File\nTime,{}\ns,{}\n0,500,100,1,1,80,10,0,0,0,0,0\n",
            names.join(","),
            UNITS.join(",")
        )
        .as_bytes(),
        "uptime.csv",
    )
    .unwrap();
    assert!(
        readiness(&session, &profile, &uptime, &self::request(&uptime))
            .iter()
            .any(|issue| issue.role == Some(CorrectionRole::EngineRunTime)
                && issue.code == "UNSUPPORTED_IDENTITY")
    );
}

// An unknown overrun state is an exclusion attributable to its mapped cell, even when it is not active1.
#[test]
fn analysis_unknown_overrun_keeps_separate_cell_exclusion_count() {
    let (session, profile) = context();
    let log = log("0,500,100,1,1,80,10,NaN,0,0,0,0\n");
    let request = request(&log);
    let preview = calculate(&session, &profile, &log, &request, |_, _| false).unwrap();
    assert_eq!((preview.accepted, preview.rejected), (0, 1));
    assert_eq!(preview.overrun_excluded_cells.get(&[0, 0, 0]), Some(&1));
}
