//! Legacy ordinary-lambda capture policy. Packet readers alone do not grant tuning authority.
use super::*;
use crate::log::can::{CanDocument, CanMessageKey, DbcDocument};
use std::sync::Arc;
mod aggregation;
mod alignment;
pub(super) mod calculation;
mod ledger;
mod legacy;
#[cfg(test)]
mod stream_tests;
mod time;
pub use alignment::CanInputRef;
pub use legacy::resolve_legacy_can_bindings;
pub const CAN_METHOD: &str = "piggie.can-ordinary-lambda-latest-recorded.development.v1";
pub const MAX_TUNING_CAN_CHANNELS: usize = 16_384;
pub const MAX_TUNING_CAN_CATALOG_TEXT: usize = 8 * 1024 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OrdinaryRole {
    EngineSpeed,
    ManifoldPressure,
    ExhaustLambda,
    MixtureAim,
    ClosedLoopTrim,
    CoolantTemperature,
    EngineRunTime,
    EngineOverrunState,
}
impl OrdinaryRole {
    pub const ALL: [Self; 8] = [
        Self::EngineSpeed,
        Self::ManifoldPressure,
        Self::ExhaustLambda,
        Self::MixtureAim,
        Self::ClosedLoopTrim,
        Self::CoolantTemperature,
        Self::EngineRunTime,
        Self::EngineOverrunState,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EngineSpeed => "engine_speed",
            Self::ManifoldPressure => "manifold_pressure",
            Self::ExhaustLambda => "exhaust_lambda",
            Self::MixtureAim => "mixture_aim",
            Self::ClosedLoopTrim => "closed_loop_trim",
            Self::CoolantTemperature => "coolant_temperature",
            Self::EngineRunTime => "engine_run_time",
            Self::EngineOverrunState => "engine_overrun_state",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrdinaryRequest {
    pub bindings: BTreeMap<OrdinaryRole, String>,
    pub layer_index: u32,
    pub minimum_residence_tenths: u8,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrdinarySourceBinding {
    pub tune_sha256: String,
    pub package_sha256: String,
    pub definition_sha256: String,
    pub profile_identity: String,
    pub capture_sha256: String,
    pub dbc_sha256: Option<String>,
    pub capture_type: &'static str,
    pub scope: String,
}
#[derive(Debug, Clone)]
pub struct OrdinaryCellProposal {
    pub site: [u32; 3],
    pub count: usize,
    pub clamped_count: usize,
    pub before_native_bits: u32,
    pub median_ratio: f64,
    pub suggested_percent: String,
    pub proposed_native_bits: u32,
    pub exhaust_lambda: f64,
    pub mixture_aim: f64,
    pub closed_loop_trim: f64,
    pub coolant_temperature: f64,
    pub engine_run_time: f64,
    pub first_frame: usize,
    pub last_frame: usize,
}
#[derive(Debug, Clone)]
pub struct OrdinaryResult {
    source: OrdinarySourceBinding,
    request: OrdinaryRequest,
    cells: Vec<OrdinaryCellProposal>,
    accepted: usize,
    rejected: usize,
    reasons: BTreeMap<&'static str, usize>,
    clamped_records: usize,
    total_rows: usize,
    excluded_cells: BTreeMap<&'static str, BTreeMap<[u32; 3], usize>>,
    duration_excluded_cells: BTreeMap<[u32; 3], usize>,
}
impl OrdinaryResult {
    pub fn is_current(
        &self,
        session: &CalibrationSession,
        profile: &DisplayProfile,
        capture: &CanTuningCapture,
        request: &OrdinaryRequest,
    ) -> bool {
        self.request == *request
            && session.changes().is_empty()
            && profile.calibration_hash() == session.document().source_hash()
            && self.source.tune_sha256 == session.document().source_hash()
            && self.source.package_sha256 == profile.source_hash()
            && self.source.definition_sha256 == profile.definition_hash()
            && self.source.profile_identity == profile.identity()
            && self.source.capture_sha256 == capture.source_hash()
            && self.source.dbc_sha256.as_deref() == Some(capture.dbc_hash())
            && self.source.capture_type == "can"
            && capture.channels.iter().any(|channel| {
                Some(&channel.id) == request.bindings.get(&OrdinaryRole::EngineSpeed)
                    && channel.bus == self.source.scope
            })
    }
    pub fn source_binding(&self) -> &OrdinarySourceBinding {
        &self.source
    }
    pub fn request(&self) -> &OrdinaryRequest {
        &self.request
    }
    pub fn cells(&self) -> &[OrdinaryCellProposal] {
        &self.cells
    }
    pub fn accepted(&self) -> usize {
        self.accepted
    }
    pub fn rejected(&self) -> usize {
        self.rejected
    }
    pub fn reasons(&self) -> &BTreeMap<&'static str, usize> {
        &self.reasons
    }
    pub fn clamped_records(&self) -> usize {
        self.clamped_records
    }
    pub fn total_rows(&self) -> usize {
        self.total_rows
    }
    pub fn excluded_cells(&self) -> &BTreeMap<&'static str, BTreeMap<[u32; 3], usize>> {
        &self.excluded_cells
    }
    pub fn duration_excluded_cells(&self) -> &BTreeMap<[u32; 3], usize> {
        &self.duration_excluded_cells
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanDecision {
    ordinal: usize,
    anchor_frame: usize,
    inputs: [Option<CanInputRef>; 8],
    site: Option<[u32; 3]>,
    accepted: bool,
    reason: Option<&'static str>,
    failed_role: Option<OrdinaryRole>,
    result_native_bits: Option<u32>,
    clamped: bool,
}
impl CanDecision {
    pub fn ordinal(&self) -> usize {
        self.ordinal
    }
    pub fn anchor_frame(&self) -> usize {
        self.anchor_frame
    }
    pub fn inputs(&self) -> &[Option<CanInputRef>; 8] {
        &self.inputs
    }
    pub fn site(&self) -> Option<[u32; 3]> {
        self.site
    }
    pub fn accepted(&self) -> bool {
        self.accepted
    }
    pub fn reason(&self) -> Option<&'static str> {
        self.reason
    }
    pub fn failed_role(&self) -> Option<OrdinaryRole> {
        self.failed_role
    }
    pub fn result_native_bits(&self) -> Option<u32> {
        self.result_native_bits
    }
    pub fn clamped(&self) -> bool {
        self.clamped
    }
}
#[derive(Debug, Clone)]
pub struct OrdinaryProposal {
    result: Arc<OrdinaryResult>,
    capture: Arc<CanTuningCapture>,
    decisions: ledger::DecisionLedger,
}
impl OrdinaryProposal {
    pub fn result(&self) -> &OrdinaryResult {
        &self.result
    }
    pub fn result_handle(&self) -> Arc<OrdinaryResult> {
        Arc::clone(&self.result)
    }
    pub fn capture(&self) -> &CanTuningCapture {
        &self.capture
    }
    pub fn decisions(&self) -> &ledger::DecisionLedger {
        &self.decisions
    }
    pub fn evidence_page(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<CanDecision>, CaptureError> {
        if !(1..=200).contains(&limit) {
            return Err(error(
                "EVIDENCE_LIMIT",
                "Inspect between1 and200 original CAN decisions per page.",
            ));
        }
        self.decisions.page(offset, limit)
    }
}
pub fn calculate_can(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    capture: &CanTuningCapture,
    request: &OrdinaryRequest,
    cancelled: impl FnMut() -> bool,
) -> Result<OrdinaryProposal, CaptureError> {
    calculation::calculate_can(session, profile, capture, request, cancelled)
}
#[derive(Debug, Clone)]
pub struct CanTuningChannel {
    id: String,
    legacy_id: String,
    name: String,
    unit: String,
    bus: String,
    frame_id: u32,
    extended: bool,
    message_name: String,
    sample_count: usize,
}
impl CanTuningChannel {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn legacy_id(&self) -> &str {
        &self.legacy_id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn unit(&self) -> &str {
        &self.unit
    }
    pub fn bus(&self) -> &str {
        &self.bus
    }
    pub fn frame_id(&self) -> u32 {
        self.frame_id
    }
    pub fn extended(&self) -> bool {
        self.extended
    }
    pub fn message_name(&self) -> &str {
        &self.message_name
    }
    pub fn sample_count(&self) -> usize {
        self.sample_count
    }
}
#[derive(Debug, Clone)]
pub struct CanTuningCapture {
    source: Arc<CanDocument>,
    dbc: Arc<DbcDocument>,
    channels: Arc<[CanTuningChannel]>,
}
impl CanTuningCapture {
    pub fn from_bytes_with(
        bytes: &[u8],
        name: impl Into<String>,
        gzip: bool,
        dbc: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        let name = name.into();
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".log") || lower.ends_with(".log.gz"))
            || gzip != lower.ends_with(".log.gz")
        {
            return Err(error(
                "TUNING_CAN_FORMAT",
                "Choose a candump .log or .log.gz with matching compression and its explicit DBC.",
            ));
        }
        if cancelled() {
            return Err(error(
                "TUNING_RETIRED",
                "The CAN tuning capture was cancelled.",
            ));
        }
        let source = Arc::new(
            CanDocument::from_bytes_with(bytes, name, gzip, cancelled)
                .map_err(|e| error(e.code(), e.to_string()))?,
        );
        Self::from_document(source, dbc, cancelled)
    }
    /// Full-file disk-backed capture. No decompressed prefix grants tuning authority.
    pub fn from_reader_with(
        reader: impl std::io::Read,
        name: impl Into<String>,
        gzip: bool,
        dbc: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        let name = name.into();
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".log") || lower.ends_with(".log.gz"))
            || gzip != lower.ends_with(".log.gz")
        {
            return Err(error(
                "TUNING_CAN_FORMAT",
                "Choose a candump .log or .log.gz with matching compression and its explicit DBC.",
            ));
        }
        let source = Arc::new(
            CanDocument::from_reader_with(reader, name, gzip, cancelled)
                .map_err(|e| error(e.code(), e.to_string()))?,
        );
        Self::from_document(source, dbc, cancelled)
    }
    fn from_document(
        source: Arc<CanDocument>,
        dbc: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        let dbc = Arc::new(
            DbcDocument::from_bytes_with(dbc, cancelled)
                .map_err(|e| error(e.code(), e.to_string()))?,
        );
        if source.clocks().iter().any(|clock| clock.segment != 0) {
            return Err(error(
                "CAN_TIME_BACKWARDS",
                "Recorded CAN time moves backwards; inspection segments cannot be joined for tuning.",
            ));
        }
        if source.summary().complete_frames == 0 {
            return Err(error(
                "NO_SUPPORTED_CAN_FRAMES",
                "No complete classic CAN frames were found.",
            ));
        }
        let mut counts = BTreeMap::<(String, CanMessageKey), usize>::new();
        let mut count_key_bytes = 0usize;
        for frame in source
            .frames_with()
            .map_err(|e| error(e.code(), e.to_string()))?
        {
            if cancelled() {
                return Err(error(
                    "TUNING_RETIRED",
                    "The CAN tuning catalog was cancelled.",
                ));
            }
            let frame = frame.map_err(|e| error(e.code(), e.to_string()))?;
            let key = CanMessageKey {
                frame_id: frame.frame_id,
                extended: frame.extended,
            };
            if dbc
                .messages()
                .get(&key)
                .is_none_or(|message| !message.supported() || message.signals.is_empty())
            {
                continue;
            }
            let entry = (frame.bus, key);
            if counts.len() >= MAX_TUNING_CAN_CHANNELS && !counts.contains_key(&entry) {
                return Err(error(
                    "CAN_CATALOG_LIMIT",
                    "The complete tuning catalog exceeds16384 source message identities; no prefix is published.",
                ));
            }
            if !counts.contains_key(&entry) {
                count_key_bytes = count_key_bytes.saturating_add(entry.0.len());
                if count_key_bytes > MAX_TUNING_CAN_CATALOG_TEXT {
                    return Err(error(
                        "CAN_CATALOG_LIMIT",
                        "Complete CAN catalog key text exceeds8MiB; no prefix is published.",
                    ));
                }
            }
            *counts.entry(entry).or_default() += 1;
        }
        let mut channels = Vec::new();
        let mut text_bytes = 0usize;
        for ((bus, key), count) in counts {
            let message = &dbc.messages()[&key];
            for signal in &message.signals {
                if cancelled() {
                    return Err(error(
                        "TUNING_RETIRED",
                        "The CAN tuning catalog was cancelled.",
                    ));
                }
                if channels.len() >= MAX_TUNING_CAN_CHANNELS {
                    return Err(error(
                        "CAN_CATALOG_LIMIT",
                        "The complete tuning catalog exceeds16384 channels; no prefix is published.",
                    ));
                }
                let id = format!(
                    "can:{}:{}:channel:{}",
                    source.source_hash(),
                    dbc.source_hash(),
                    channels.len()
                );
                let legacy_id = format!(
                    "can:{bus}:{:x}:{}:{}",
                    key.frame_id,
                    if key.extended { "extended" } else { "standard" },
                    signal.name
                );
                text_bytes = text_bytes
                    .saturating_add(id.len())
                    .saturating_add(legacy_id.len())
                    .saturating_add(signal.name.len())
                    .saturating_add(signal.unit.len())
                    .saturating_add(bus.len())
                    .saturating_add(message.name.len());
                if text_bytes > MAX_TUNING_CAN_CATALOG_TEXT {
                    return Err(error(
                        "CAN_CATALOG_LIMIT",
                        "Complete tuning catalog text exceeds8MiB; no prefix is published.",
                    ));
                }
                channels.push(CanTuningChannel {
                    id,
                    legacy_id,
                    name: signal.name.clone(),
                    unit: signal.unit.clone(),
                    bus: bus.clone(),
                    frame_id: key.frame_id,
                    extended: key.extended,
                    message_name: message.name.clone(),
                    sample_count: count,
                });
            }
        }
        Ok(Self {
            source,
            dbc,
            channels: channels.into(),
        })
    }
    pub fn channels(&self) -> &[CanTuningChannel] {
        &self.channels
    }
    pub fn frame(&self, index: usize) -> Result<crate::log::can::CanFrame, CaptureError> {
        self.source
            .try_frame(index)
            .map_err(|e| error(e.code(), e.to_string()))?
            .ok_or_else(|| error("TUNING_CAN_SOURCE", "An immutable frame index is missing."))
    }
    pub fn source(&self) -> &CanDocument {
        &self.source
    }
    pub fn dbc(&self) -> &DbcDocument {
        &self.dbc
    }
    pub fn source_hash(&self) -> &str {
        self.source.source_hash()
    }
    pub fn dbc_hash(&self) -> &str {
        self.dbc.source_hash()
    }
}
pub fn suggested_can_bindings(capture: &CanTuningCapture) -> BTreeMap<OrdinaryRole, String> {
    OrdinaryRole::ALL
        .into_iter()
        .filter_map(|role| {
            let mut candidates = capture.channels.iter().filter(|channel| {
                role_names(role).contains(&channel.name.as_str())
                    && role_units(role).contains(&channel.unit.as_str())
            });
            let first = candidates.next()?;
            candidates
                .next()
                .is_none()
                .then(|| (role, first.id.clone()))
        })
        .collect()
}
pub(super) fn role_names(role: OrdinaryRole) -> &'static [&'static str] {
    match role {
        OrdinaryRole::EngineSpeed => &[
            "Engine_Speed",
            "Engine Speed",
            "Engine.Speed",
            "Engine.Speed.Reference.Engine Speed",
        ],
        OrdinaryRole::ManifoldPressure => &[
            "Inlet_Manifold_Pressure",
            "Inlet Manifold Pressure",
            "Inlet.Manifold.Pressure",
            "Inlet.Manifold.Pressure.Value",
        ],
        OrdinaryRole::ExhaustLambda => {
            &["Exhaust_Lambda", "Exhaust Lambda", "Exhaust.Lambda.Value"]
        }
        OrdinaryRole::MixtureAim => &[
            "Fuel_Mixture_Aim",
            "Fuel Mixture Aim",
            "Fuel.Mixture Aim.Value",
        ],
        OrdinaryRole::ClosedLoopTrim => &[
            "Fuel_Closed_Loop_Ctrl_Bk_1_Trim",
            "Fuel Closed Loop Control Bank 1 Trim",
            "Fuel.Closed Loop.Control.Bank 1.Trim.Value",
        ],
        OrdinaryRole::CoolantTemperature => &[
            "Coolant_Temperature",
            "Coolant Temperature",
            "Coolant.Temperature",
            "Coolant.Temperature.Value",
            "Engine Coolant Temperature",
        ],
        OrdinaryRole::EngineRunTime => &[
            "Engine_Run_Time",
            "Engine Run Time",
            "Engine.Run Time",
            "Engine.Run Time.Value",
        ],
        OrdinaryRole::EngineOverrunState => &[
            "Engine_Overrun_State",
            "Engine Overrun State",
            "Engine.Overrun.State",
        ],
    }
}
pub(super) fn role_units(role: OrdinaryRole) -> &'static [&'static str] {
    match role {
        OrdinaryRole::EngineSpeed => &["RPM", "rpm"],
        OrdinaryRole::ManifoldPressure => &["kPa"],
        OrdinaryRole::ExhaustLambda | OrdinaryRole::MixtureAim => &["LA"],
        OrdinaryRole::ClosedLoopTrim => &["ratio"],
        OrdinaryRole::CoolantTemperature => &["C", "\u{00b0}C", "degC"],
        OrdinaryRole::EngineRunTime => &["s"],
        OrdinaryRole::EngineOverrunState => &[""],
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn run(bytes: &[u8], minimum: u8) -> OrdinaryProposal {
        let (session, profile) = super::super::tests::source();
        let capture =
            CanTuningCapture::from_bytes_with(bytes, "SYNTHETIC.log", false, DBC, &|| false)
                .unwrap();
        let request = OrdinaryRequest {
            bindings: suggested_can_bindings(&capture),
            layer_index: 1,
            minimum_residence_tenths: minimum,
        };
        calculate_can(&session, &profile, &capture, &request, || false).unwrap()
    }
    fn engine(time: &str, rpm: u16, map: u16, coolant: u16, runtime: u16) -> String {
        format!("({time}) can0 640#{rpm:04X}{map:04X}{coolant:04X}{runtime:04X}\n")
    }
    const AIM_TRIM: &str = "(1.0) can0 641#0000006400000000\n(1.0) can0 64F#0000D20000000000\n";
    #[test]
    fn bound_ordinary_result_is_not_reusable_after_source_dbc_request_or_baseline_changes() {
        let (mut session, profile) = super::super::tests::source();
        let capture =
            CanTuningCapture::from_bytes_with(LOG, "SYNTHETIC.log", false, DBC, &|| false).unwrap();
        let request = OrdinaryRequest {
            bindings: suggested_can_bindings(&capture),
            layer_index: 1,
            minimum_residence_tenths: 0,
        };
        let proposal = calculate_can(&session, &profile, &capture, &request, || false).unwrap();
        assert!(
            proposal
                .result()
                .is_current(&session, &profile, &capture, &request)
        );
        let changed = CanTuningCapture::from_bytes_with(
            LOG,
            "SYNTHETIC.log",
            false,
            &[DBC, b"CM_ \"SYNTHETIC comment only\";\n"].concat(),
            &|| false,
        )
        .unwrap();
        assert!(
            !proposal
                .result()
                .is_current(&session, &profile, &changed, &request)
        );
        let mut other = request.clone();
        other.minimum_residence_tenths = 1;
        assert!(
            !proposal
                .result()
                .is_current(&session, &profile, &capture, &other)
        );
        let id = session
            .document()
            .items()
            .iter()
            .find(|i| i.name() == "Engine.Efficiency.Value")
            .unwrap()
            .cells()[0]
            .id()
            .to_owned();
        session.stage(&id, "0.6").unwrap();
        assert!(
            !proposal
                .result()
                .is_current(&session, &profile, &capture, &request)
        );
        assert_eq!(
            calculate_can(&session, &profile, &capture, &request, || false)
                .unwrap_err()
                .code,
            "BASELINE_CHANGED"
        );
    }
    #[test]
    fn future_inputs_are_missing_not_unity_and_equal_time_groups_keep_each_lambda_anchor() {
        let base = "(1.0) can0 640#0000000103202710\n(1.0) can0 641#0000006400000000\n";
        let future = format!(
            "{base}(2.0) can0 651#6E00000000000000\n(3.0) can0 64F#0000BE0000000000\n(4.0) can0 651#6E00000000000000\n"
        );
        let result = run(future.as_bytes(), 0);
        assert_eq!(result.result().accepted(), 1);
        assert_eq!(result.result().rejected(), 1);
        assert_eq!(
            result.result().reasons().get("MISSING_PRIOR_INPUT"),
            Some(&1)
        );
        assert_eq!(
            result.decisions().get(0).unwrap().failed_role(),
            Some(OrdinaryRole::ClosedLoopTrim)
        );
        let ties = format!(
            "(1.0) can0 651#6E00000000000000\n{base}(1.0) can0 64F#0000D20000000000\n(1.0) can0 651#5A00000000000000\n"
        );
        let result = run(ties.as_bytes(), 0);
        assert_eq!(result.result().accepted(), 2);
        assert_eq!(result.result().rejected(), 0);
        assert_eq!(result.decisions().len(), 2);
        assert_ne!(
            result.decisions().get(0).unwrap().anchor_frame(),
            result.decisions().get(1).unwrap().anchor_frame()
        );
        assert!(
            result.decisions().get(0).unwrap().inputs()[0]
                .unwrap()
                .frame_index()
                > result.decisions().get(0).unwrap().anchor_frame()
        );
    }
    #[test]
    fn residence_observes_nonlambda_position_changes_and_quality_failures_do_not_reset_it() {
        let data = format!(
            "{}{AIM_TRIM}(1.0) can0 651#6E00000000000000\n{}{}(1.15) can0 651#6E00000000000000\n(1.20) can0 651#6E00000000000000\n",
            engine("1.0", 0, 1, 800, 10000),
            engine("1.05", 500, 1000, 800, 10000),
            engine("1.10", 0, 1, 800, 10000)
        );
        let result = run(data.as_bytes(), 1);
        assert_eq!(result.result().accepted(), 1);
        assert_eq!(
            result.result().reasons().get("CELL_DURATION_TOO_SHORT"),
            Some(&2)
        );
        let quality = format!(
            "{}{AIM_TRIM}(1.0) can0 651#6E00000000000000\n{}(1.06) can0 651#6E00000000000000\n{}(1.20) can0 651#6E00000000000000\n",
            engine("1.0", 0, 1, 800, 10000),
            engine("1.05", 0, 1, 400, 10000),
            engine("1.10", 0, 1, 800, 10000)
        );
        let result = run(quality.as_bytes(), 2);
        assert_eq!(result.result().accepted(), 1);
        assert_eq!(
            result.result().reasons().get("COOLANT_OUT_OF_RANGE"),
            Some(&1)
        );
        assert_eq!(
            result.result().reasons().get("CELL_DURATION_TOO_SHORT"),
            Some(&1)
        );
    }
    #[test]
    fn invalid_position_resets_residence_and_complete_decision_pages_never_discard_the_tail() {
        let data = format!(
            "{}{AIM_TRIM}(1.0) can0 651#6E00000000000000\n(1.05) can0 640#0000\n(1.06) can0 651#6E00000000000000\n{}(1.20) can0 651#6E00000000000000\n(1.30) can0 651#6E00000000000000\n",
            engine("1.0", 0, 1, 800, 10000),
            engine("1.10", 0, 1, 800, 10000)
        );
        let result = run(data.as_bytes(), 2);
        assert_eq!(result.result().accepted(), 1);
        assert_eq!(result.result().reasons().get("SOURCE_INVALID"), Some(&1));
        assert_eq!(
            result.result().reasons().get("CELL_DURATION_TOO_SHORT"),
            Some(&2)
        );
        let mut data = format!("{}{AIM_TRIM}", engine("1.0", 0, 1, 800, 10000));
        for index in 0..1030 {
            data.push_str(&format!("({}.0) can0 651#6E00000000000000\n", index + 2));
        }
        let result = run(data.as_bytes(), 0);
        assert_eq!(result.decisions().len(), 1030);
        assert_eq!(result.evidence_page(1029, 1).unwrap()[0].ordinal(), 1029);
        assert!(result.evidence_page(0, 201).is_err());
        assert!(result.evidence_page(1030, 1).unwrap().is_empty());
    }
    #[test]
    fn mixed_bus_mapping_and_native_invalid_observations_fail_without_fabricated_defaults() {
        let both = [
            LOG,
            String::from_utf8(LOG.to_vec())
                .unwrap()
                .replace("can0", "can1")
                .as_bytes(),
        ]
        .concat();
        let capture =
            CanTuningCapture::from_bytes_with(&both, "SYNTHETIC.log", false, DBC, &|| false)
                .unwrap();
        assert_eq!(capture.channels().len(), 16);
        assert!(suggested_can_bindings(&capture).is_empty());
        let mut bindings = OrdinaryRole::ALL
            .into_iter()
            .map(|role| {
                let c = capture
                    .channels()
                    .iter()
                    .find(|c| {
                        c.bus() == "can0"
                            && role_names(role).contains(&c.name())
                            && role_units(role).contains(&c.unit())
                    })
                    .unwrap();
                (role, c.id().to_owned())
            })
            .collect::<BTreeMap<_, _>>();
        bindings.insert(
            OrdinaryRole::ExhaustLambda,
            capture
                .channels()
                .iter()
                .find(|c| c.bus() == "can1" && c.name() == "Exhaust_Lambda")
                .unwrap()
                .id()
                .to_owned(),
        );
        let (session, profile) = super::super::tests::source();
        let request = OrdinaryRequest {
            bindings,
            layer_index: 1,
            minimum_residence_tenths: 0,
        };
        assert_eq!(
            calculate_can(&session, &profile, &capture, &request, || false)
                .unwrap_err()
                .code,
            "TUNING_CAN_BUS"
        );
        let raw = [LOG, b"(103.0) can0 651#FF00000000000000\n"].concat();
        let result = run(&raw, 0);
        assert_eq!(result.result().accepted(), 2);
        assert_eq!(
            result.result().reasons().get("LAMBDA_OUT_OF_RANGE"),
            Some(&1)
        );
        assert_eq!(
            result.decisions().get(2).unwrap().reason(),
            Some("LAMBDA_OUT_OF_RANGE")
        );
    }
    #[test]
    fn ordinary_can_uses_eight_recorded_roles_no_age_expiry_and_one_final_binary32_round() {
        let (session, profile) = super::super::tests::source();
        let capture =
            CanTuningCapture::from_bytes_with(LOG, "SYNTHETIC.log", false, DBC, &|| false).unwrap();
        let request = OrdinaryRequest {
            bindings: suggested_can_bindings(&capture),
            layer_index: 1,
            minimum_residence_tenths: 0,
        };
        assert_eq!(request.bindings.len(), 8);
        let proposal = calculate_can(&session, &profile, &capture, &request, || false).unwrap();
        let result = proposal.result();
        assert_eq!(result.accepted(), 2);
        assert_eq!(result.rejected(), 0);
        assert_eq!(result.cells()[0].site, [0, 0, 1]);
        assert_eq!(result.cells()[0].suggested_percent, "57.7");
        assert_eq!(result.cells()[0].closed_loop_trim, 1.05);
        assert_eq!(result.source_binding().capture_type, "can");
        assert_eq!(
            result.source_binding().dbc_sha256.as_deref(),
            Some(capture.dbc_hash())
        );
        assert!(session.changes().is_empty());
    }
    pub(super) const DBC:&[u8]=b"VERSION \"SYNTHETIC ordinary tuning\"\nBO_ 1600 Engine: 8 ECU\n SG_ Engine_Speed : 7|16@0+ (1,0) [0|65535] \"RPM\" ECU\n SG_ Inlet_Manifold_Pressure : 23|16@0+ (0.1,0) [0|6553.5] \"kPa\" ECU\n SG_ Coolant_Temperature : 39|16@0+ (0.1,0) [0|6553.5] \"C\" ECU\n SG_ Engine_Run_Time : 55|16@0+ (0.001,0) [0|65.535] \"s\" ECU\nBO_ 1601 Aim: 8 ECU\n SG_ Engine_Overrun_State : 7|8@0+ (1,0) [0|255] \"\" ECU\n SG_ Fuel_Mixture_Aim : 23|16@0+ (0.01,0) [0|655.35] \"LA\" ECU\nBO_ 1615 Trim: 8 ECU\n SG_ Fuel_Closed_Loop_Ctrl_Bk_1_Trim : 23|8@0+ (0.005,0) [0|1.275] \"ratio\" ECU\nBO_ 1617 Lambda: 8 ECU\n SG_ Exhaust_Lambda : 7|8@0+ (0.01,0) [0|2.55] \"LA\" ECU\n";
    pub(super) const LOG:&[u8]=b"(1.000000) can0 640#0000000103202710\n(1.100000) can0 641#0000006400000000\n(1.200000) can0 64F#0000D20000000000\n(101.000000) can0 651#6E00000000000000\n(102.000000) can0 651#6E00000000000000\n";
    #[test]
    fn tuning_can_capture_binds_complete_source_and_dbc_and_rejects_clock_resets_instead_of_joining()
     {
        let capture =
            CanTuningCapture::from_bytes_with(LOG, "SYNTHETIC.log", false, DBC, &|| false).unwrap();
        assert_eq!(capture.channels().len(), 8);
        assert_eq!(capture.source_hash(), crate::offline_file::hash(LOG));
        assert_eq!(capture.dbc_hash(), crate::offline_file::hash(DBC));
        assert_eq!(capture.source().source_bytes(), Some(LOG));
        assert_eq!(capture.dbc().source_bytes(), DBC);
        assert!(
            capture
                .channels()
                .iter()
                .all(|channel| channel.bus() == "can0"
                    && channel.id().contains(capture.source_hash())
                    && channel.id().contains(capture.dbc_hash()))
        );
        let lambda = capture
            .channels()
            .iter()
            .find(|channel| channel.name() == "Exhaust_Lambda")
            .unwrap();
        assert_eq!(lambda.sample_count(), 2);
        assert_eq!(lambda.legacy_id(), "can:can0:651:standard:Exhaust_Lambda");
        let reset = [LOG, b"(0.9) can0 640#0000000103202710\n"].concat();
        assert_eq!(
            CanTuningCapture::from_bytes_with(&reset, "SYNTHETIC.log", false, DBC, &|| false)
                .unwrap_err()
                .code,
            "CAN_TIME_BACKWARDS"
        );
        assert!(
            CanTuningCapture::from_bytes_with(LOG, "SYNTHETIC.log", false, DBC, &|| true).is_err()
        );
    }
}
