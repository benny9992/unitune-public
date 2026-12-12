//! Bound native table plus actual CAN alignment; no CSV or Analyse row eligibility.
use super::*;
use crate::corrections::{CorrectionMethod, scalar_correction};
use crate::motec_capture::{nearest, percent_text, prepare_table_axes};
pub(super) fn calculate_can(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    capture: &CanTuningCapture,
    request: &OrdinaryRequest,
    cancelled: impl FnMut() -> bool,
) -> Result<OrdinaryProposal, CaptureError> {
    calculate_can_at(session, profile, capture, request, None, cancelled)
        .map(|(proposal, _)| proposal)
}
pub(in crate::motec_capture) fn calculate_can_at(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    capture: &CanTuningCapture,
    request: &OrdinaryRequest,
    target: Option<crate::motec_capture::cell_preview::Target>,
    mut cancelled: impl FnMut() -> bool,
) -> Result<(OrdinaryProposal, usize), CaptureError> {
    if cancelled() {
        return Err(error(
            "TUNING_RETIRED",
            "The CAN calculation was cancelled.",
        ));
    }
    if request.minimum_residence_tenths > 8 {
        return Err(error(
            "TUNING_CELL_DURATION",
            "Choose0.0 through0.8seconds in0.1steps.",
        ));
    }
    let (item, axes) = prepare_table_axes(session, profile, request.layer_index)?;
    let cells = item
        .cells()
        .iter()
        .filter(|cell| {
            cell.z() == request.layer_index
                && axes[0].iter().any(|(site, _)| *site == cell.x())
                && axes[1].iter().any(|(site, _)| *site == cell.y())
        })
        .map(|cell| (cell.coordinates(), cell))
        .collect::<BTreeMap<_, _>>();
    if let Some(target) = target {
        crate::motec_capture::cell_preview::validate_target(
            target,
            request.layer_index,
            cells.contains_key(&target.site),
        )?;
    }
    struct Bucket {
        count: usize,
        clamped: usize,
        first: usize,
        last: usize,
    }
    let mut buckets = BTreeMap::<[u32; 3], Bucket>::new();
    let mut reasons = BTreeMap::new();
    let mut excluded = BTreeMap::<&'static str, BTreeMap<[u32; 3], usize>>::new();
    let mut duration_excluded = BTreeMap::new();
    let mut decisions = ledger::DecisionBuilder::new()?;
    let mut metrics = aggregation::MetricSpool::new()?;
    let mut clamped_records = 0;
    let mut outside_selected_cell = 0;
    let mut residence_site = None;
    let mut residence_start = None;
    let attributed = |values: &[Option<f64>; 8]| {
        Some([
            nearest(&axes[0], values[0]?)?,
            nearest(&axes[1], values[1]?)?,
            request.layer_index,
        ])
    };
    alignment::events(capture, request, |event| {
        if cancelled() {
            return Err(error(
                "TUNING_RETIRED",
                "The CAN calculation was cancelled.",
            ));
        }
        match event {
            alignment::CanEvent::Checkpoint => {}
            alignment::CanEvent::Position {
                frame_index,
                latest,
            } => {
                if request.minimum_residence_tenths > 0 {
                    let mut position = [None; 8];
                    for index in 0..2 {
                        if let Some(input) = latest[index]
                            && let Ok(value) = alignment::numeric(capture, input)?
                        {
                            position[index] = Some(value);
                        }
                    }
                    let site = attributed(&position);
                    if site != residence_site {
                        residence_start = site.map(|_| frame_index);
                        residence_site = site;
                    }
                    if site.is_none() {
                        residence_start = None;
                    }
                }
            }
            alignment::CanEvent::Anchor {
                ordinal,
                frame_index,
                inputs,
            } => {
                let anchor = capture.frame(frame_index)?;
                let mut values = [None; 8];
                let mut failure = None;
                for (index, role) in OrdinaryRole::ALL.into_iter().enumerate() {
                    let Some(input) = inputs[index] else {
                        failure = Some(("MISSING_PRIOR_INPUT", Some(role)));
                        break;
                    };
                    let origin = capture.frame(input.frame_index())?;
                    if origin.time.compare_coordinate(&anchor.time) == std::cmp::Ordering::Greater {
                        failure = Some(("CAN_PAIRING", Some(role)));
                        break;
                    }
                    match alignment::numeric(capture, input)? {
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
                        let eligible = if residence_site == site {
                            if let Some(start) = residence_start {
                                time::reached(
                                    capture,
                                    start,
                                    frame_index,
                                    request.minimum_residence_tenths,
                                )?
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
                                Err(error) => {
                                    let reason = error.issues[0].code;
                                    failure = Some((
                                        if reason == "RESULT_NONFINITE"
                                            && wide.is_finite()
                                            && (wide as f32).is_infinite()
                                        {
                                            "BINARY32_RANGE"
                                        } else {
                                            reason
                                        },
                                        None,
                                    ));
                                }
                            }
                        }
                        if let Some(value) = &scalar {
                            let bucket = buckets.entry(site).or_insert_with(|| Bucket {
                                count: 0,
                                clamped: 0,
                                first: frame_index,
                                last: frame_index,
                            });
                            metrics.push(
                                site,
                                [
                                    f64::from(value.after_clamp_ratio),
                                    decoded[2],
                                    decoded[3],
                                    decoded[4],
                                    decoded[5],
                                    decoded[6],
                                ],
                                &mut cancelled,
                            )?;
                            bucket.count += 1;
                            bucket.clamped += usize::from(value.clamped);
                            bucket.last = frame_index;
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
                decisions.push(CanDecision {
                    ordinal,
                    anchor_frame: frame_index,
                    inputs,
                    site,
                    accepted: failure.is_none(),
                    reason: failure.map(|v| v.0),
                    failed_role: failure.and_then(|v| v.1),
                    result_native_bits: scalar.as_ref().map(|v| v.after_clamp_ratio.to_bits()),
                    clamped: scalar.is_some_and(|v| v.clamped),
                })?;
            }
        }
        Ok(())
    })?;
    if cancelled() {
        return Err(error(
            "TUNING_RETIRED",
            "The CAN calculation was cancelled before publication.",
        ));
    }
    let mut proposals = Vec::new();
    let medians = metrics.finish(&mut cancelled)?;
    for (site, bucket) in buckets {
        if cancelled() {
            return Err(error(
                "TUNING_RETIRED",
                "The CAN aggregation was cancelled.",
            ));
        }
        let count = bucket.count;
        let [
            aggregate,
            exhaust_lambda,
            mixture_aim,
            closed_loop_trim,
            coolant_temperature,
            engine_run_time,
        ] = *medians.get(&site).ok_or_else(|| {
            error(
                "CAN_AGGREGATION",
                "A complete native-cell metric group is missing; no result published.",
            )
        })?;
        let metrics = [
            exhaust_lambda,
            mixture_aim,
            closed_loop_trim,
            coolant_temperature,
            engine_run_time,
        ];
        if metrics.iter().any(|value| !value.is_finite()) {
            return Err(error(
                "AGGREGATE_NONFINITE",
                "Legacy metric aggregation produced a nonfinite value; no result is published.",
            ));
        }
        let suggested = percent_text(aggregate);
        let proposed = (suggested.parse::<f64>().expect("Bounded percentage") / 100.0) as f32;
        proposals.push(OrdinaryCellProposal {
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
            first_frame: bucket.first,
            last_frame: bucket.last,
        });
    }
    let scope = capture
        .channels
        .iter()
        .find(|c| Some(&c.id) == request.bindings.get(&OrdinaryRole::EngineSpeed))
        .expect("Validated source channel")
        .bus
        .clone();
    let binding = OrdinarySourceBinding {
        tune_sha256: session.document().source_hash().into(),
        package_sha256: profile.source_hash().into(),
        definition_sha256: profile.definition_hash().into(),
        profile_identity: profile.identity().into(),
        capture_sha256: capture.source_hash().into(),
        dbc_sha256: Some(capture.dbc_hash().into()),
        capture_type: "can",
        scope,
    };
    let expected = capture
        .channels
        .iter()
        .find(|c| Some(&c.id) == request.bindings.get(&OrdinaryRole::ExhaustLambda))
        .expect("Validated lambda channel")
        .sample_count;
    let accepted = proposals.iter().map(|p| p.count).sum::<usize>();
    let rejected = reasons.values().sum::<usize>();
    if decisions.len() + outside_selected_cell != expected
        || accepted + rejected + outside_selected_cell != expected
    {
        return Err(error(
            "TUNING_CAN_SOURCE",
            "Complete lambda anchor counts did not agree; no prefix is published.",
        ));
    }
    Ok((
        OrdinaryProposal {
            result: Arc::new(OrdinaryResult {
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
            decisions: decisions.finish()?,
        },
        outside_selected_cell,
    ))
}
