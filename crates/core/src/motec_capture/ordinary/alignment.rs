//! Actual lambda anchors; latest nonfuture records on one explicit source bus.
use super::*;
use crate::log::can::{CanCandidateValidity, CanTimestamp, DbcObservation};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanInputRef {
    pub(super) frame_index: usize,
    pub(super) channel_index: usize,
}
impl CanInputRef {
    pub fn frame_index(self) -> usize {
        self.frame_index
    }
    pub fn channel_index(self) -> usize {
        self.channel_index
    }
}
pub(super) enum CanEvent {
    Checkpoint,
    Position {
        frame_index: usize,
        latest: [Option<CanInputRef>; 8],
    },
    Anchor {
        ordinal: usize,
        frame_index: usize,
        inputs: [Option<CanInputRef>; 8],
    },
}
struct Compiled {
    bus: String,
    selected: BTreeMap<CanMessageKey, Vec<(usize, usize)>>,
}
fn compile(
    capture: &CanTuningCapture,
    request: &OrdinaryRequest,
) -> Result<Compiled, CaptureError> {
    if request.bindings.len() != 8
        || OrdinaryRole::ALL
            .iter()
            .any(|role| !request.bindings.contains_key(role))
        || request
            .bindings
            .values()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != 8
    {
        return Err(error(
            "TUNING_MAPPING",
            "Select exactly eight distinct recorded ordinary-lambda inputs.",
        ));
    }
    let mut buses = std::collections::BTreeSet::new();
    let mut selected = BTreeMap::<CanMessageKey, Vec<(usize, usize)>>::new();
    for (position, role) in OrdinaryRole::ALL.into_iter().enumerate() {
        let (index, channel) = capture
            .channels
            .iter()
            .enumerate()
            .find(|(_, channel)| channel.id == request.bindings[&role])
            .ok_or_else(|| {
                error(
                    "TUNING_UNIT",
                    format!(
                        "{} does not identify a column in this exact CAN/DBC source.",
                        role.as_str()
                    ),
                )
            })?;
        if !role_units(role).contains(&channel.unit.as_str()) {
            return Err(error(
                "TUNING_UNIT",
                format!(
                    "{} requires a literal supported recorded unit.",
                    role.as_str()
                ),
            ));
        }
        if matches!(
            role,
            OrdinaryRole::ExhaustLambda | OrdinaryRole::ClosedLoopTrim
        ) && !role_names(role).contains(&channel.name.as_str())
        {
            return Err(error(
                "TUNING_CAN_SIGNAL",
                "Select ordinary Exhaust Lambda and fitted Bank1 trim; no Normalised/Filtered/Bank2 substitution.",
            ));
        }
        if role == OrdinaryRole::EngineRunTime && !role_names(role).contains(&channel.name.as_str())
        {
            return Err(error(
                "ENGINE_RUN_TIME_REQUIRED",
                "Recorded Engine Run Time is required; uptime cannot substitute.",
            ));
        }
        if role == OrdinaryRole::EngineOverrunState
            && !role_names(role).contains(&channel.name.as_str())
        {
            return Err(error(
                "ENGINE_OVERRUN_STATE_REQUIRED",
                "Recorded Engine Overrun State is required.",
            ));
        }
        buses.insert(channel.bus.as_str());
        selected
            .entry(CanMessageKey {
                frame_id: channel.frame_id,
                extended: channel.extended,
            })
            .or_default()
            .push((position, index));
    }
    if buses.len() != 1 {
        return Err(error(
            "TUNING_CAN_BUS",
            "All eight tuning roles must select one recorded CAN interface.",
        ));
    }
    Ok(Compiled {
        bus: buses.first().expect("One selected bus").to_string(),
        selected,
    })
}
pub(super) fn events(
    capture: &CanTuningCapture,
    request: &OrdinaryRequest,
    mut visit: impl FnMut(CanEvent) -> Result<(), CaptureError>,
) -> Result<(), CaptureError> {
    let compiled = compile(capture, request)?;
    let mut latest = [None; 8];
    let mut group_time: Option<CanTimestamp> = None;
    let mut group_frame = 0;
    let mut group_last = 0;
    let mut ordinal = 0;
    let flush = |latest: [Option<CanInputRef>; 8],
                 group_frame,
                 group_last,
                 ordinal: &mut usize,
                 visit: &mut dyn FnMut(CanEvent) -> Result<(), CaptureError>|
     -> Result<(), CaptureError> {
        visit(CanEvent::Position {
            frame_index: group_frame,
            latest,
        })?;
        let lambda_channel = compiled
            .selected
            .values()
            .flatten()
            .find(|(role, _)| *role == 2)
            .map(|(_, channel)| *channel)
            .expect("Compiled lambda role");
        // Revisit this immutable source range instead of buffering an unbounded
        // group of equal-time lambda anchors. Non-lambda inputs at the same
        // exact coordinate still take their last recorded value before anchors.
        for frame_index in group_frame..=group_last {
            if frame_index.is_multiple_of(1024) {
                visit(CanEvent::Checkpoint)?;
            }
            let frame = capture.frame(frame_index)?;
            if frame.bus != compiled.bus
                || compiled
                    .selected
                    .get(&CanMessageKey {
                        frame_id: frame.frame_id,
                        extended: frame.extended,
                    })
                    .is_none_or(|selected| !selected.iter().any(|(role, _)| *role == 2))
            {
                continue;
            }
            let mut inputs = latest;
            inputs[2] = Some(CanInputRef {
                frame_index,
                channel_index: lambda_channel,
            });
            visit(CanEvent::Anchor {
                ordinal: *ordinal,
                frame_index,
                inputs,
            })?;
            *ordinal += 1;
        }
        Ok(())
    };
    for frame in capture
        .source
        .frames_with()
        .map_err(|e| error(e.code(), e.to_string()))?
    {
        let frame = frame.map_err(|e| error(e.code(), e.to_string()))?;
        let index = frame.sequence;
        if index.is_multiple_of(1024) {
            visit(CanEvent::Checkpoint)?;
        }
        if frame.bus != compiled.bus {
            continue;
        }
        let key = CanMessageKey {
            frame_id: frame.frame_id,
            extended: frame.extended,
        };
        let Some(selected) = compiled.selected.get(&key) else {
            continue;
        };
        if let Some(previous) = &group_time {
            match frame.time.compare_coordinate(previous) {
                std::cmp::Ordering::Less => {
                    return Err(error(
                        "CAN_TIME_BACKWARDS",
                        "Selected CAN time moved backwards.",
                    ));
                }
                std::cmp::Ordering::Greater => {
                    flush(latest, group_frame, group_last, &mut ordinal, &mut visit)?;
                    group_time = Some(frame.time.clone());
                    group_frame = index;
                }
                std::cmp::Ordering::Equal => {}
            }
        } else {
            group_time = Some(frame.time.clone());
            group_frame = index;
        }
        group_last = index;
        for (role, channel) in selected {
            if *role != 2 {
                latest[*role] = Some(CanInputRef {
                    frame_index: index,
                    channel_index: *channel,
                });
            }
        }
    }
    if group_time.is_some() {
        flush(latest, group_frame, group_last, &mut ordinal, &mut visit)?;
    }
    Ok(())
}
pub(super) fn observation(
    capture: &CanTuningCapture,
    input: CanInputRef,
) -> Result<DbcObservation, CaptureError> {
    let channel = capture
        .channels
        .get(input.channel_index)
        .ok_or_else(|| error("TUNING_CAN_SOURCE", "An input channel is missing."))?;
    let frame = capture.frame(input.frame_index)?;
    if frame.bus != channel.bus
        || frame.frame_id != channel.frame_id
        || frame.extended != channel.extended
    {
        return Err(error(
            "TUNING_CAN_SOURCE",
            "An input frame does not match its original channel.",
        ));
    }
    capture
        .dbc
        .decode_signal(&frame, &channel.name)
        .ok_or_else(|| {
            error(
                "TUNING_CAN_SOURCE",
                "An input's exact supported DBC declaration is unavailable.",
            )
        })
}
pub(super) fn numeric(
    capture: &CanTuningCapture,
    input: CanInputRef,
) -> Result<Result<f64, &'static str>, CaptureError> {
    let value = observation(capture, input)?;
    if value.source_validity == CanCandidateValidity::Invalid {
        return Ok(Err("SOURCE_INVALID"));
    }
    Ok(value
        .value
        .filter(|value| value.is_finite())
        .ok_or("NONFINITE_INPUT"))
}
