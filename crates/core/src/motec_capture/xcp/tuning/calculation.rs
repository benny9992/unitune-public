//! Original native baseline plus exact recorded, session-isolated observations.
use super::*;
use crate::corrections::{CorrectionMethod, scalar_correction};
use crate::motec_capture::cell_preview::{Target, validate_target};
use crate::motec_capture::ordinary::{OrdinaryRequest, OrdinarySourceBinding};
use crate::motec_capture::{median, nearest, percent_text, prepare_table_axes};
use crate::{CalibrationSession, package_units::DisplayProfile};
pub fn calculate_pcap(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    capture: &PcapTuningCapture,
    request: &OrdinaryRequest,
    cancelled: &dyn Fn() -> bool,
) -> Result<PcapProposal, CaptureError> {
    calculate_pcap_at(session, profile, capture, request, None, cancelled)
        .map(|(proposal, _)| proposal)
}
pub(super) fn calculate_pcap_at(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    capture: &PcapTuningCapture,
    request: &OrdinaryRequest,
    target: Option<Target>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(PcapProposal, usize), CaptureError> {
    check(cancelled)?;
    if profile.source_hash() != capture.package_hash()
        || profile.definition_hash() != capture.definition_hash()
    {
        return Err(error(
            "PCAP_PACKAGE_MISMATCH",
            "The capture must use the exact package and definition bound to the original table.",
        ));
    }
    if request.minimum_residence_tenths > 8 {
        return Err(error(
            "TUNING_CELL_DURATION",
            "Choose0.0 through0.8seconds in0.1steps.",
        ));
    }
    let (item, axes) = prepare_table_axes(session, profile, request.layer_index)?;
    alignment::validate(capture, &request.bindings)?;
    let cells = item
        .cells()
        .iter()
        .filter(|cell| {
            cell.z() == request.layer_index
                && axes[0].iter().any(|(s, _)| *s == cell.x())
                && axes[1].iter().any(|(s, _)| *s == cell.y())
        })
        .map(|cell| (cell.coordinates(), cell))
        .collect::<BTreeMap<_, _>>();
    let anchors = capture
        .channels
        .iter()
        .find(|c| Some(&c.id) == request.bindings.get(&OrdinaryRole::ExhaustLambda))
        .expect("Validated lambda role")
        .sample_count;
    preflight_capacity(anchors, cells.len(), capture.decoded().sessions().len())?;
    if let Some(target) = target {
        validate_target(
            target,
            request.layer_index,
            cells.contains_key(&target.site),
        )?;
    }
    struct Bucket {
        ratios: Vec<f32>,
        metrics: [Vec<f64>; 5],
        clamped: usize,
        first: usize,
        last: usize,
    }
    let mut buckets = BTreeMap::<[u32; 3], Bucket>::new();
    let mut reasons = BTreeMap::new();
    let mut excluded = BTreeMap::<&'static str, BTreeMap<[u32; 3], usize>>::new();
    let mut duration_excluded = BTreeMap::new();
    let mut decisions = Vec::with_capacity(anchors);
    let mut clamped_records = 0;
    let mut outside_selected_cell = 0;
    let mut residence = BTreeMap::<usize, (Option<[u32; 3]>, Option<usize>)>::new();
    let attributed = |values: &[Option<f64>; 8]| {
        Some([
            nearest(&axes[0], values[0]?)?,
            nearest(&axes[1], values[1]?)?,
            request.layer_index,
        ])
    };
    let expected = capture.visit_alignment(&request.bindings, cancelled, |event| {
        check(cancelled)?;
        match event {
            PcapAlignmentEvent::Position {
                observation_index,
                session_index,
                inputs,
            } => {
                if request.minimum_residence_tenths > 0 {
                    let mut position = [None; 8];
                    for index in 0..2 {
                        if let Some(input) = inputs[index]
                            && let Ok(value) = numeric(capture, input)?
                        {
                            position[index] = Some(value);
                        }
                    }
                    let site = attributed(&position);
                    let current = residence.entry(session_index).or_insert((None, None));
                    if current.0 != site {
                        current.1 = site.map(|_| observation_index);
                        current.0 = site;
                    }
                    if site.is_none() {
                        current.1 = None;
                    }
                }
            }
            PcapAlignmentEvent::Anchor {
                ordinal,
                observation_index,
                inputs,
            } => {
                let anchor = &capture.decoded.observations()[observation_index];
                let mut values = [None; 8];
                let mut failure = None;
                for (index, role) in OrdinaryRole::ALL.into_iter().enumerate() {
                    let Some(input) = inputs[index] else {
                        failure = Some(("MISSING_PRIOR_INPUT", Some(role)));
                        break;
                    };
                    let origin = capture.decoded.observations().get(input).ok_or_else(|| {
                        error(
                            "TUNING_PCAP_SOURCE",
                            "An aligned original observation is missing.",
                        )
                    })?;
                    if origin.session_index() != anchor.session_index()
                        || origin.time().compare_coordinate(anchor.time())
                            == std::cmp::Ordering::Greater
                    {
                        failure = Some(("CAN_PAIRING", Some(role)));
                        break;
                    }
                    match numeric(capture, input)? {
                        Ok(value) => values[index] = Some(value),
                        Err(reason) => {
                            failure = Some((reason, Some(role)));
                            break;
                        }
                    }
                }
                let site = attributed(&values);
                if failure.is_none()
                    && site.is_some()
                    && target.is_some_and(|target| Some(target.site) != site)
                {
                    outside_selected_cell += 1;
                    return Ok(());
                }
                let mut scalar = None;
                if failure.is_none() {
                    let decoded = values.map(|v| v.expect("All required source values"));
                    failure = if site.is_none() {
                        Some(("OUTSIDE_NATIVE_AXES", None))
                    } else if !(60.0..=100.0).contains(&decoded[5]) {
                        Some(("COOLANT_OUT_OF_RANGE", None))
                    } else if decoded[6] <= 6.0 {
                        Some(("ENGINE_RUNTIME_TOO_SHORT", None))
                    } else if decoded[7] != 0.0 {
                        Some(("ENGINE_OVERRUN_NOT_DISABLED", None))
                    } else {
                        None
                    };
                    if failure.is_none() && request.minimum_residence_tenths > 0 {
                        let eligible = if let Some((current, Some(start))) =
                            residence.get(&anchor.session_index())
                        {
                            if *current == site {
                                capture.decoded.observations()[*start]
                                    .time()
                                    .reached(anchor.time(), request.minimum_residence_tenths)?
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !eligible {
                            failure = Some(("CELL_DURATION_TOO_SHORT", None));
                        }
                    }
                    if failure.is_none() {
                        let site = site.expect("Attributed native site");
                        let cell = cells.get(&site).ok_or_else(|| {
                            error("TUNING_TABLE", "A native target cell is missing.")
                        })?;
                        let baseline = target
                            .map(|target| f32::from_bits(target.baseline_native_bits))
                            .or_else(|| crate::number::parse(cell.original_text()))
                            .ok_or_else(|| {
                                error("TUNING_TABLE", "A native baseline is not finite binary32.")
                            })?;
                        let invalid = if baseline <= 0.0 {
                            Some(None)
                        } else {
                            [
                                (2, OrdinaryRole::ExhaustLambda),
                                (3, OrdinaryRole::MixtureAim),
                                (4, OrdinaryRole::ClosedLoopTrim),
                            ]
                            .into_iter()
                            .find_map(|(i, role)| (decoded[i] <= 0.0).then_some(Some(role)))
                        };
                        if let Some(role) = invalid {
                            failure = Some(("NONPOSITIVE_OR_NONFINITE", role));
                        } else {
                            let wide = f64::from(baseline) * (decoded[2] / decoded[3]) * decoded[4];
                            match scalar_correction(
                                CorrectionMethod::OrdinaryBank1Trim,
                                f64::from(baseline),
                                decoded[2],
                                decoded[3],
                                Some(decoded[4]),
                            ) {
                                Ok(value) => scalar = Some(value),
                                Err(problem) => {
                                    let code = problem.issues[0].code;
                                    failure = Some((
                                        if code == "RESULT_NONFINITE"
                                            && wide.is_finite()
                                            && (wide as f32).is_infinite()
                                        {
                                            "BINARY32_RANGE"
                                        } else {
                                            code
                                        },
                                        None,
                                    ));
                                }
                            }
                        }
                        if let Some(value) = &scalar {
                            let bucket = buckets.entry(site).or_insert_with(|| Bucket {
                                ratios: Vec::new(),
                                metrics: std::array::from_fn(|_| Vec::new()),
                                clamped: 0,
                                first: observation_index,
                                last: observation_index,
                            });
                            bucket.ratios.push(value.after_clamp_ratio);
                            for (metric, input) in bucket
                                .metrics
                                .iter_mut()
                                .zip([decoded[2], decoded[3], decoded[4], decoded[5], decoded[6]])
                            {
                                metric.push(input);
                            }
                            bucket.clamped += usize::from(value.clamped);
                            bucket.last = observation_index;
                            clamped_records += usize::from(value.clamped);
                        }
                    }
                }
                if let Some((reason, role)) = failure {
                    *reasons.entry(reason).or_default() += 1;
                    if let Some(site) =
                        site.filter(|site| target.is_none_or(|target| target.site == *site))
                    {
                        let category = if reason == "LAMBDA_OUT_OF_RANGE"
                            || matches!(
                                role,
                                Some(OrdinaryRole::ExhaustLambda | OrdinaryRole::ClosedLoopTrim)
                            ) {
                            Some("lambda")
                        } else if reason == "MIXTURE_AIM_BELOW_MINIMUM"
                            || role == Some(OrdinaryRole::MixtureAim)
                        {
                            Some("mixture_aim")
                        } else if reason == "COOLANT_OUT_OF_RANGE"
                            || role == Some(OrdinaryRole::CoolantTemperature)
                        {
                            Some("coolant")
                        } else if reason == "ENGINE_RUNTIME_TOO_SHORT"
                            || role == Some(OrdinaryRole::EngineRunTime)
                        {
                            Some("engine_runtime")
                        } else if reason == "ENGINE_OVERRUN_NOT_DISABLED"
                            || role == Some(OrdinaryRole::EngineOverrunState)
                        {
                            Some("overrun")
                        } else {
                            None
                        };
                        if let Some(category) = category {
                            *excluded
                                .entry(category)
                                .or_default()
                                .entry(site)
                                .or_default() += 1;
                        }
                        if reason == "CELL_DURATION_TOO_SHORT" {
                            *duration_excluded.entry(site).or_default() += 1;
                        }
                    }
                }
                decisions.push(PcapDecision {
                    ordinal,
                    anchor_observation: observation_index,
                    inputs,
                    site,
                    accepted: failure.is_none(),
                    reason: failure.map(|v| v.0),
                    failed_role: failure.and_then(|v| v.1),
                    result_native_bits: scalar.as_ref().map(|v| v.after_clamp_ratio.to_bits()),
                    clamped: scalar.is_some_and(|v| v.clamped),
                });
            }
        }
        Ok(())
    })?;
    check(cancelled)?;
    let mut proposals = Vec::new();
    for (site, mut bucket) in buckets {
        check(cancelled)?;
        bucket.ratios.sort_by(f32::total_cmp);
        let count = bucket.ratios.len();
        let middle = count / 2;
        let aggregate = if count.is_multiple_of(2) {
            (f64::from(bucket.ratios[middle - 1]) + f64::from(bucket.ratios[middle])) / 2.0
        } else {
            f64::from(bucket.ratios[middle])
        };
        let metrics = bucket.metrics.each_mut().map(|v| median(v));
        if metrics.iter().any(|v| !v.is_finite()) {
            return Err(error(
                "AGGREGATE_NONFINITE",
                "Legacy metric aggregation produced a nonfinite value; no result is published.",
            ));
        }
        let suggested = percent_text(aggregate);
        let proposed = (suggested.parse::<f64>().expect("Bounded percentage") / 100.0) as f32;
        proposals.push(PcapCellProposal {
            site,
            count,
            clamped_count: bucket.clamped,
            before_native_bits: target
                .map(|target| target.baseline_native_bits)
                .unwrap_or_else(|| {
                    crate::number::parse(cells[&site].original_text())
                        .expect("Finite native baseline")
                        .to_bits()
                }),
            median_ratio: aggregate,
            suggested_percent: suggested,
            proposed_native_bits: proposed.to_bits(),
            exhaust_lambda: metrics[0],
            mixture_aim: metrics[1],
            closed_loop_trim: metrics[2],
            coolant_temperature: metrics[3],
            engine_run_time: metrics[4],
            first_observation: bucket.first,
            last_observation: bucket.last,
        });
    }
    let scope = capture
        .channels
        .iter()
        .find(|c| Some(&c.id) == request.bindings.get(&OrdinaryRole::EngineSpeed))
        .expect("Validated source channel")
        .stream_key
        .clone();
    let binding = OrdinarySourceBinding {
        tune_sha256: session.document().source_hash().into(),
        package_sha256: profile.source_hash().into(),
        definition_sha256: profile.definition_hash().into(),
        profile_identity: profile.identity().into(),
        capture_sha256: capture.source_hash().into(),
        dbc_sha256: None,
        capture_type: "pcap",
        scope,
    };
    let accepted = proposals.iter().map(|p| p.count).sum::<usize>();
    let rejected = reasons.values().sum::<usize>();
    if decisions.len() + outside_selected_cell != expected
        || accepted + rejected + outside_selected_cell != expected
    {
        return Err(error(
            "TUNING_PCAP_SOURCE",
            "Complete lambda anchor counts did not agree; no prefix is published.",
        ));
    }
    Ok((
        PcapProposal {
            result: Arc::new(PcapResult {
                source: binding,
                request: request.clone(),
                cells: proposals,
                accepted,
                rejected,
                reasons,
                clamped_records,
                total_rows: expected,
                excluded_cells: excluded,
                duration_excluded_cells: duration_excluded,
            }),
            capture: Arc::new(capture.clone()),
            decisions: decisions.into(),
        },
        outside_selected_cell,
    ))
}
fn numeric(
    capture: &PcapTuningCapture,
    input: usize,
) -> Result<Result<f64, &'static str>, CaptureError> {
    let row = capture.decoded.observations().get(input).ok_or_else(|| {
        error(
            "TUNING_PCAP_SOURCE",
            "An original input observation is missing.",
        )
    })?;
    if row.source_validity() == XcpValidity::Invalid {
        return Ok(Err("SOURCE_INVALID"));
    }
    Ok(capture
        .value(input)?
        .filter(|v| v.is_finite())
        .ok_or("NONFINITE_INPUT"))
}
fn preflight_capacity(anchors: usize, cells: usize, sessions: usize) -> Result<(), CaptureError> {
    // Conservative charges include complete decisions, independent sample vectors,
    // per-cell aggregation maps and observed-session alignment/residence maps;
    // no source/catalog clone per row. Raw immutable source storage is separate.
    let charged = anchors
        .checked_mul(512)
        .and_then(|n| cells.checked_mul(2048).and_then(|c| n.checked_add(c)))
        .and_then(|n| sessions.checked_mul(1024).and_then(|s| n.checked_add(s)));
    if anchors > MAX_PCAP_CALCULATION_ANCHORS
        || cells > MAX_PCAP_CALCULATION_CELLS
        || charged.is_none_or(|n| n > MAX_PCAP_CALCULATION_WORKING_BYTES)
    {
        return Err(error(
            "PCAP_CALCULATION_CAPACITY",
            "Native PCAP calculation is limited to100000 lambda anchors,4096 active layer cells and64MiB conservatively charged working data; no result prefix is published.",
        ));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_native_capacity_preflight_refuses_overflow_and_overlimit_without_allocating_rows() {
        assert!(preflight_capacity(100000, 4096, 0).is_ok());
        for (anchors, cells) in [(100001, 1), (1, 4097), (usize::MAX, 1), (1, usize::MAX)] {
            assert_eq!(
                preflight_capacity(anchors, cells, 0).unwrap_err().code,
                "PCAP_CALCULATION_CAPACITY"
            );
        }
    }
    #[test]
    fn capacity_preflight_charges_all_observed_sessions_before_selected_cell_filtering() {
        assert!(preflight_capacity(100000, 4096, 4096).is_ok());
        for sessions in [8192, usize::MAX] {
            assert_eq!(
                preflight_capacity(100000, 4096, sessions).unwrap_err().code,
                "PCAP_CALCULATION_CAPACITY"
            );
        }
    }
}
