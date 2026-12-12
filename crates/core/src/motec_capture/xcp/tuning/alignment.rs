use super::*;
#[derive(Debug, Clone, Copy)]
pub enum PcapAlignmentEvent {
    Position {
        observation_index: usize,
        session_index: usize,
        inputs: [Option<usize>; 8],
    },
    Anchor {
        ordinal: usize,
        observation_index: usize,
        inputs: [Option<usize>; 8],
    },
}
pub(super) fn events(
    capture: &PcapTuningCapture,
    bindings: &BTreeMap<OrdinaryRole, String>,
    cancelled: &dyn Fn() -> bool,
    mut visit: impl FnMut(PcapAlignmentEvent) -> Result<(), CaptureError>,
) -> Result<usize, CaptureError> {
    check(cancelled)?;
    let selected = compile(capture, bindings)?;
    let mut latest = BTreeMap::<usize, [Option<usize>; 8]>::new();
    let mut group_sessions = BTreeMap::<usize, usize>::new();
    let mut pending = Vec::new();
    let mut group_time: Option<&PacketTime> = None;
    let mut counts = [0usize; 8];
    let mut ordinal = 0;
    let flush = |latest: &BTreeMap<usize, [Option<usize>; 8]>,
                 sessions: &BTreeMap<usize, usize>,
                 pending: &[usize],
                 ordinal: &mut usize,
                 visit: &mut dyn FnMut(PcapAlignmentEvent) -> Result<(), CaptureError>|
     -> Result<(), CaptureError> {
        for (session_index, observation_index) in sessions {
            check(cancelled)?;
            visit(PcapAlignmentEvent::Position {
                observation_index: *observation_index,
                session_index: *session_index,
                inputs: latest[session_index],
            })?;
        }
        for observation_index in pending {
            if ordinal.is_multiple_of(1024) {
                check(cancelled)?;
            }
            let row = &capture.decoded.observations()[*observation_index];
            let mut inputs = latest[&row.session_index()];
            inputs[2] = Some(*observation_index);
            visit(PcapAlignmentEvent::Anchor {
                ordinal: *ordinal,
                observation_index: *observation_index,
                inputs,
            })?;
            *ordinal += 1;
        }
        Ok(())
    };
    for (index, row) in capture.decoded.observations().iter().enumerate() {
        if index.is_multiple_of(1024) {
            check(cancelled)?;
        }
        let Some(role) = selected.get(&row.channel_index()).copied() else {
            continue;
        };
        if let Some(previous) = group_time {
            match row.time().compare_coordinate(previous) {
                std::cmp::Ordering::Less => {
                    return Err(error(
                        "PCAP_TIME_BACKWARDS",
                        "Selected recorded PCAP time moved backwards.",
                    ));
                }
                std::cmp::Ordering::Greater => {
                    flush(&latest, &group_sessions, &pending, &mut ordinal, &mut visit)?;
                    pending.clear();
                    group_sessions.clear();
                }
                std::cmp::Ordering::Equal => {}
            }
        }
        group_time = Some(row.time());
        counts[role] += 1;
        let current = latest.entry(row.session_index()).or_insert([None; 8]);
        group_sessions.insert(row.session_index(), index);
        if role == 2 {
            pending.push(index);
        } else {
            current[role] = Some(index);
        }
    }
    flush(&latest, &group_sessions, &pending, &mut ordinal, &mut visit)?;
    for (channel, role) in selected {
        if counts[role] != capture.channels[channel].sample_count {
            return Err(error(
                "TUNING_PCAP_SOURCE",
                "Complete selected observation counts differ; no prefix is published.",
            ));
        }
    }
    check(cancelled)?;
    Ok(ordinal)
}
fn compile(
    capture: &PcapTuningCapture,
    bindings: &BTreeMap<OrdinaryRole, String>,
) -> Result<BTreeMap<usize, usize>, CaptureError> {
    if bindings.len() != 8
        || OrdinaryRole::ALL.iter().any(|r| !bindings.contains_key(r))
        || bindings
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
    let mut result = BTreeMap::new();
    let mut streams = std::collections::BTreeSet::new();
    for (position, role) in OrdinaryRole::ALL.into_iter().enumerate() {
        let (index, channel) = capture
            .channels
            .iter()
            .enumerate()
            .find(|(_, c)| c.id == bindings[&role])
            .ok_or_else(|| {
                error(
                    "TUNING_UNIT",
                    "An input is unavailable in this exact capture/package.",
                )
            })?;
        if !crate::motec_capture::ordinary::role_units(role).contains(&channel.unit.as_str()) {
            return Err(error(
                "TUNING_UNIT",
                format!("{} requires its literal supported unit.", role.as_str()),
            ));
        }
        let names = crate::motec_capture::ordinary::role_names(role);
        if matches!(
            role,
            OrdinaryRole::ExhaustLambda | OrdinaryRole::ClosedLoopTrim
        ) && !names.contains(&channel.name.as_str())
        {
            return Err(error(
                "TUNING_CAN_SIGNAL",
                "Select ordinary Exhaust Lambda and fitted Bank1 trim.",
            ));
        }
        if role == OrdinaryRole::EngineRunTime && !names.contains(&channel.name.as_str()) {
            return Err(error(
                "ENGINE_RUN_TIME_REQUIRED",
                "Recorded Engine Run Time is required.",
            ));
        }
        if role == OrdinaryRole::EngineOverrunState && !names.contains(&channel.name.as_str()) {
            return Err(error(
                "ENGINE_OVERRUN_STATE_REQUIRED",
                "Recorded Engine Overrun State is required.",
            ));
        }
        streams.insert(channel.stream_key.as_str());
        result.insert(index, position);
    }
    if streams.len() != 1 {
        return Err(error(
            "TUNING_PCAP_STREAM",
            "Select all inputs from one recorded ECU and interface.",
        ));
    }
    Ok(result)
}
pub(super) fn validate(
    capture: &PcapTuningCapture,
    bindings: &BTreeMap<OrdinaryRole, String>,
) -> Result<(), CaptureError> {
    compile(capture, bindings).map(|_| ())
}
