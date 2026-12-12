//! Source-bound legacy M1 CSV proposal policy. Native Analyse remains independent.
use crate::{
    CalibrationCell, CalibrationItemKind, CalibrationSession,
    corrections::{CorrectionMethod, scalar_correction},
    log::{LogChannel, LogDocument, LogFormat, SourceValidity},
    package_units::DisplayProfile,
};
use std::{collections::BTreeMap, fmt};
pub mod cell_preview;
mod clock;
mod legacy;
pub mod ordinary;
mod surface;
mod surface_decimal;
pub mod xcp;
pub use legacy::{
    legacy_canonical_json, legacy_projected_text, legacy_scientific_text,
    resolve_legacy_csv_bindings,
};
pub use surface::{LegacySurfaceMode, legacy_surface_changes};

#[cfg(test)]
mod duration_tests {
    use super::*;
    #[test]
    fn duration_is_exact_bounded_tenths_never_rounded() {
        for (text, expected) in [
            ("0", 0),
            ("-0.000", 0),
            ("0e1000", 0),
            ("+0.10", 1),
            ("2e-1", 2),
            ("0.8000", 8),
        ] {
            assert_eq!(minimum_residence_tenths(text).unwrap(), expected, "{text}");
        }
        for text in [
            "-0.1",
            "0.9",
            "0.11",
            "0.10000000000000000001",
            "1e-1000",
            "NaN",
            "Infinity",
            " 0.1",
            "0.1 ",
            "1e-00001",
        ] {
            assert_eq!(
                minimum_residence_tenths(text).unwrap_err().code,
                "TUNING_CELL_DURATION",
                "{text}"
            );
        }
    }
}

pub const CSV_METHOD: &str = "piggie.csv-nearest-site-quick-lambda.development.v1";
pub const MIN_CONTRIBUTING_RECORDS: usize = 1;
/// Accepted source bound; presentation must use bounded evidence pages.
pub const MAX_EVIDENCE_ROWS: usize = 1_000_000;

/// Parse the legacy duration setting without rounding or floating underflow.
pub fn minimum_residence_tenths(text: &str) -> Result<u8, CaptureError> {
    clock::duration_tenths(text).ok_or_else(|| {
        error(
            "TUNING_CELL_DURATION",
            "Choose an exact duration from 0.0 through 0.8 seconds in steps of 0.1.",
        )
    })
}
/// Unambiguous recorded-name suggestions only; callers still validate every binding.
pub fn suggested_bindings(log: &LogDocument) -> BTreeMap<CsvRole, String> {
    if log.format() != LogFormat::MotecCsv {
        return BTreeMap::new();
    }
    CsvRole::ALL
        .into_iter()
        .filter_map(|role| {
            let names: &[&str] = match role {
                CsvRole::EngineSpeed => &[
                    "Engine Speed",
                    "Engine.Speed",
                    "Engine.Speed.Reference.Engine Speed",
                ],
                CsvRole::ManifoldPressure => &[
                    "Inlet Manifold Pressure",
                    "Inlet.Manifold.Pressure",
                    "Inlet.Manifold.Pressure.Value",
                ],
                CsvRole::NormalisedLambda => {
                    &["Exhaust Lambda Normalised", "Exhaust.Lambda.Normalised"]
                }
                CsvRole::MixtureAim => &[
                    "Fuel Mixture Aim",
                    "Fuel.Mixture Aim",
                    "Fuel.Mixture Aim.Value",
                ],
                CsvRole::CoolantTemperature => &[
                    "Coolant_Temperature",
                    "Coolant Temperature",
                    "Coolant.Temperature",
                    "Coolant.Temperature.Value",
                    "Engine Coolant Temperature",
                ],
                CsvRole::EngineRunTime => &[
                    "Engine_Run_Time",
                    "Engine Run Time",
                    "Engine.Run Time",
                    "Engine.Run Time.Value",
                ],
                CsvRole::EngineOverrunState => &[
                    "Engine_Overrun_State",
                    "Engine Overrun State",
                    "Engine.Overrun.State",
                ],
            };
            let mut matches = log.channels().iter().filter(|channel| {
                names.contains(&channel.name()) && valid_csv_unit(role, channel.unit())
            });
            let first = matches.next()?;
            matches
                .next()
                .is_none()
                .then(|| (role, first.id().to_owned()))
        })
        .collect()
}
fn valid_csv_unit(role: CsvRole, unit: &str) -> bool {
    match role {
        CsvRole::EngineSpeed => unit == "rpm",
        CsvRole::ManifoldPressure => unit == "kPa",
        CsvRole::NormalisedLambda | CsvRole::MixtureAim => unit == "LA",
        CsvRole::CoolantTemperature => ["C", "\u{00b0}C", "degC"].contains(&unit),
        CsvRole::EngineRunTime => unit == "s",
        CsvRole::EngineOverrunState => unit.is_empty(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CsvRole {
    EngineSpeed,
    ManifoldPressure,
    NormalisedLambda,
    MixtureAim,
    CoolantTemperature,
    EngineRunTime,
    EngineOverrunState,
}
impl CsvRole {
    pub const ALL: [Self; 7] = [
        Self::EngineSpeed,
        Self::ManifoldPressure,
        Self::NormalisedLambda,
        Self::MixtureAim,
        Self::CoolantTemperature,
        Self::EngineRunTime,
        Self::EngineOverrunState,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EngineSpeed => "engine_speed",
            Self::ManifoldPressure => "manifold_pressure",
            Self::NormalisedLambda => "normalised_lambda",
            Self::MixtureAim => "mixture_aim",
            Self::CoolantTemperature => "coolant_temperature",
            Self::EngineRunTime => "engine_run_time",
            Self::EngineOverrunState => "engine_overrun_state",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvRequest {
    pub bindings: BTreeMap<CsvRole, String>,
    pub layer_index: u32,
    pub minimum_residence_tenths: u8,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureError {
    pub code: &'static str,
    pub message: String,
}
impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for CaptureError {}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvSourceBinding {
    pub tune_sha256: String,
    pub package_sha256: String,
    pub definition_sha256: String,
    pub profile_identity: String,
    pub csv_sha256: String,
}
#[derive(Debug, Clone)]
pub struct CsvCellProposal {
    pub site: [u32; 3],
    pub count: usize,
    pub clamped_count: usize,
    pub before_native_bits: u32,
    pub median_ratio: f64,
    pub suggested_percent: String,
    pub proposed_native_bits: u32,
    pub normalised_lambda: f64,
    pub mixture_aim: f64,
    pub coolant_temperature: f64,
    pub engine_run_time: f64,
    pub first_row: usize,
    pub last_row: usize,
    pub first_time_literal: String,
    pub last_time_literal: String,
}
#[derive(Debug, Clone)]
pub struct CsvEvidence {
    pub row: usize,
    pub source_record: usize,
    pub time_literal: String,
    pub site: Option<[u32; 3]>,
    pub accepted: bool,
    pub reason: Option<&'static str>,
    pub failed_role: Option<CsvRole>,
    pub result_native_bits: Option<u32>,
    pub clamped: bool,
}
/// Immutable computed proposal; presentation access never grants mutation authority.
///
/// ```compile_fail
/// use ecuworkbench_core::motec_capture::CsvProposal;
/// fn replace_suggestions(proposal: &mut CsvProposal) {
///     proposal.cells.clear();
/// }
/// ```
#[derive(Debug, Clone)]
pub struct CsvProposal {
    total_rows: usize,
    accepted: usize,
    rejected: usize,
    clamped_records: usize,
    reasons: BTreeMap<&'static str, usize>,
    cells: Vec<CsvCellProposal>,
    excluded_cells: BTreeMap<CsvRole, BTreeMap<[u32; 3], usize>>,
    duration_excluded_cells: BTreeMap<[u32; 3], usize>,
    evidence: Vec<CsvEvidence>,
    evidence_truncated: bool,
    source: CsvSourceBinding,
    request: CsvRequest,
}
impl CsvProposal {
    pub fn total_rows(&self) -> usize {
        self.total_rows
    }
    pub fn accepted(&self) -> usize {
        self.accepted
    }
    pub fn rejected(&self) -> usize {
        self.rejected
    }
    pub fn clamped_records(&self) -> usize {
        self.clamped_records
    }
    pub fn reasons(&self) -> &BTreeMap<&'static str, usize> {
        &self.reasons
    }
    pub fn cells(&self) -> &[CsvCellProposal] {
        &self.cells
    }
    pub fn excluded_cells(&self) -> &BTreeMap<CsvRole, BTreeMap<[u32; 3], usize>> {
        &self.excluded_cells
    }
    pub fn duration_excluded_cells(&self) -> &BTreeMap<[u32; 3], usize> {
        &self.duration_excluded_cells
    }
    pub fn evidence(&self) -> &[CsvEvidence] {
        &self.evidence
    }
    pub fn evidence_truncated(&self) -> bool {
        self.evidence_truncated
    }
    pub fn source_binding(&self) -> &CsvSourceBinding {
        &self.source
    }
    pub fn request(&self) -> &CsvRequest {
        &self.request
    }
    pub fn evidence_page(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<&[CsvEvidence], CaptureError> {
        if !(1..=200).contains(&limit) {
            return Err(error(
                "EVIDENCE_LIMIT",
                "Inspect between 1 and 200 original row decisions per page.",
            ));
        }
        let start = offset.min(self.evidence.len());
        let stop = start.saturating_add(limit).min(self.evidence.len());
        Ok(&self.evidence[start..stop])
    }
}

fn error(code: &'static str, message: impl Into<String>) -> CaptureError {
    CaptureError {
        code,
        message: message.into(),
    }
}
impl CsvProposal {
    pub fn is_current(
        &self,
        session: &CalibrationSession,
        profile: &DisplayProfile,
        log: &LogDocument,
        request: &CsvRequest,
    ) -> bool {
        self.request == *request
            && self.source == source_binding(session, profile, log)
            && session.changes().is_empty()
            && log.format() == LogFormat::MotecCsv
    }
}
fn source_binding(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    log: &LogDocument,
) -> CsvSourceBinding {
    CsvSourceBinding {
        tune_sha256: session.document().source_hash().into(),
        package_sha256: profile.source_hash().into(),
        definition_sha256: profile.definition_hash().into(),
        profile_identity: profile.identity().into(),
        csv_sha256: log.source_hash().into(),
    }
}
struct Prepared<'a> {
    channels: [&'a LogChannel; 7],
    x: Vec<(u32, f64)>,
    y: Vec<(u32, f64)>,
    cells: BTreeMap<[u32; 3], &'a CalibrationCell>,
}
type NativeAxes = [Vec<(u32, f64)>; 3];
fn prepare_table_axes<'a>(
    session: &'a CalibrationSession,
    profile: &DisplayProfile,
    layer_index: u32,
) -> Result<(&'a crate::CalibrationItem, NativeAxes), CaptureError> {
    if !session.changes().is_empty() {
        return Err(error(
            "BASELINE_CHANGED",
            "This automatic proposal requires the immutable original calibration baseline.",
        ));
    }
    let doc = session.document();
    if profile.calibration_hash() != doc.source_hash() {
        return Err(error(
            "TUNING_SOURCE_CHANGED",
            "The package profile belongs to another calibration source.",
        ));
    }
    let matching = doc
        .items()
        .iter()
        .filter(|item| {
            item.name() == "Engine.Efficiency.Value" && item.kind() == CalibrationItemKind::Table
        })
        .collect::<Vec<_>>();
    if matching.len() != 1 || !profile.supports_efficiency_tracking(matching[0]) {
        return Err(error(
            "TUNING_TABLE",
            "The exact package-bound Engine Efficiency semantics are required.",
        ));
    }
    let item = matching[0];
    let shape = profile.active_shape(doc, item.id()).ok_or_else(|| {
        error(
            "TUNING_AXIS_UNSUPPORTED",
            "Native active capacity is incomplete or ambiguous.",
        )
    })?;
    let mut axes = [Vec::new(), Vec::new(), Vec::new()];
    for (index, name) in ["X", "Y", "Z"].iter().enumerate() {
        let active = shape.axes[index].as_ref().ok_or_else(|| {
            error(
                "TUNING_AXIS_UNSUPPORTED",
                "Exact X,Y,Z active axes are required.",
            )
        })?;
        let axis = item
            .axes()
            .iter()
            .find(|axis| axis.name() == *name)
            .ok_or_else(|| error("TUNING_AXIS_UNSUPPORTED", "A native axis is missing."))?;
        for site in &active.sites {
            let cell = axis
                .cells()
                .iter()
                .find(|cell| cell.coordinates()[index] == *site)
                .ok_or_else(|| {
                    error("TUNING_AXIS_UNSUPPORTED", "An active axis site is missing.")
                })?;
            let value = if index == 2 {
                f64::from(*site)
            } else {
                profile.precise_axis_value(cell).ok_or_else(|| {
                    error(
                        "TUNING_AXIS_UNSUPPORTED",
                        "A native axis conversion is unavailable.",
                    )
                })?
            };
            axes[index].push((*site, value));
        }
        if axes[index].is_empty()
            || axes[index]
                .iter()
                .any(|(_, value)| !value.is_finite() || *value < 0.)
            || axes[index].windows(2).any(|pair| pair[0].1 >= pair[1].1)
        {
            return Err(error(
                "TUNING_AXIS_UNSUPPORTED",
                "Active axes must be finite, nonnegative and strictly increasing; no sentinel repair.",
            ));
        }
    }
    if !axes[2].iter().any(|(site, _)| *site == layer_index) {
        return Err(error(
            "TUNING_LAYER",
            "Select an existing active native layer.",
        ));
    }
    Ok((item, axes))
}
fn prepare<'a>(
    session: &'a CalibrationSession,
    profile: &DisplayProfile,
    log: &'a LogDocument,
    request: &CsvRequest,
) -> Result<Prepared<'a>, CaptureError> {
    if log.format() != LogFormat::MotecCsv {
        return Err(error(
            "TUNING_CAPTURE",
            "This legacy method accepts the MoTeC CSV reader only; native LD analysis remains a separate native workflow.",
        ));
    }
    if log
        .times()
        .iter()
        .any(|time| clock::decimal(time.literal()).is_none())
    {
        return Err(error(
            "CSV_TIME",
            "The recorded timestamp spelling is outside the exact legacy CSV profile.",
        ));
    }
    if log.row_count() > MAX_EVIDENCE_ROWS {
        return Err(error(
            "CSV_LIMIT",
            "This native CSV policy currently supports at most one million recorded rows.",
        ));
    }
    if request.minimum_residence_tenths > 8 {
        return Err(error(
            "TUNING_CELL_DURATION",
            "Minimum residence must be 0.0 to 0.8 seconds in 0.1-second steps.",
        ));
    }
    let (item, axes) = prepare_table_axes(session, profile, request.layer_index)?;
    if request.bindings.len() != CsvRole::ALL.len()
        || CsvRole::ALL
            .iter()
            .any(|role| !request.bindings.contains_key(role))
    {
        return Err(error(
            "TUNING_MAPPING",
            "Select exactly the seven legacy CSV role IDs.",
        ));
    }
    if request
        .bindings
        .values()
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        != CsvRole::ALL.len()
    {
        return Err(error(
            "TUNING_MAPPING",
            "Each role requires a distinct recorded CSV column.",
        ));
    }
    let mut channels = Vec::new();
    for role in CsvRole::ALL {
        let id = &request.bindings[&role];
        let channel = log
            .channels()
            .iter()
            .find(|channel| channel.id() == id)
            .ok_or_else(|| {
                error(
                    "TUNING_UNIT",
                    "The selected channel ID is absent from this source.",
                )
            })?;
        if !valid_csv_unit(role, channel.unit()) {
            return Err(error(
                "TUNING_UNIT",
                format!(
                    "{} requires its literal recorded unit; no guessed conversion.",
                    role.as_str()
                ),
            ));
        }
        channels.push(channel);
    }
    for (role, channel) in CsvRole::ALL.into_iter().zip(&channels) {
        if role == CsvRole::NormalisedLambda
            && !["Exhaust Lambda Normalised", "Exhaust.Lambda.Normalised"].contains(&channel.name())
        {
            return Err(error(
                "NORMALISED_LAMBDA_REQUIRED",
                "Raw/filtered/unknown lambda labels cannot impersonate recorded Normalised Lambda.",
            ));
        }
        if role == CsvRole::EngineRunTime
            && ![
                "Engine_Run_Time",
                "Engine Run Time",
                "Engine.Run Time",
                "Engine.Run Time.Value",
            ]
            .contains(&channel.name())
        {
            return Err(error(
                "ENGINE_RUN_TIME_REQUIRED",
                "Recorded Engine Run Time is required; clock/uptime cannot substitute.",
            ));
        }
        if role == CsvRole::EngineOverrunState
            && ![
                "Engine_Overrun_State",
                "Engine Overrun State",
                "Engine.Overrun.State",
            ]
            .contains(&channel.name())
        {
            return Err(error(
                "ENGINE_OVERRUN_STATE_REQUIRED",
                "Recorded Engine Overrun State is required.",
            ));
        }
    }
    if channels
        .iter()
        .any(|channel| channel.sample_count() != log.row_count())
    {
        return Err(error(
            "TUNING_ROWS",
            "Selected columns must have equal source row counts.",
        ));
    }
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
    Ok(Prepared {
        channels: channels
            .try_into()
            .map_err(|_| error("TUNING_MAPPING", "Seven columns are required."))?,
        x: axes[0].clone(),
        y: axes[1].clone(),
        cells,
    })
}
fn nearest(axis: &[(u32, f64)], value: f64) -> Option<u32> {
    if !value.is_finite() || value < axis.first()?.1 || value > axis.last()?.1 {
        return None;
    }
    let index = axis.partition_point(|(_, site)| *site < value);
    Some(
        if index > 0 && (index == axis.len() || value - axis[index - 1].1 <= axis[index].1 - value)
        {
            axis[index - 1].0
        } else {
            axis[index].0
        },
    )
}
fn attributed(prepared: &Prepared<'_>, values: &[Option<f64>; 7], layer: u32) -> Option<[u32; 3]> {
    Some([
        nearest(&prepared.x, values[0]?)?,
        nearest(&prepared.y, values[1]?)?,
        layer,
    ])
}
fn recorded_value(channel: &LogChannel, row: usize, role: CsvRole) -> Result<f64, &'static str> {
    let observation = channel.values().get(row).ok_or("MISSING_OR_UNSUPPORTED")?;
    if observation.source_validity() == SourceValidity::NativeInvalid {
        return Err("SOURCE_INVALID");
    }
    let literal = observation.literal();
    let lower = literal.to_ascii_lowercase();
    if ["snan", "+snan", "-snan"].contains(&lower.as_str()) {
        return Err("BINARY32_RANGE");
    }
    if [
        "nan",
        "+nan",
        "-nan",
        "inf",
        "+inf",
        "-inf",
        "infinity",
        "+infinity",
        "-infinity",
    ]
    .contains(&lower.as_str())
    {
        return Err("NONFINITE_INPUT");
    }
    if clock::decimal(literal).is_none() {
        if role == CsvRole::EngineOverrunState && !literal.is_empty() {
            return if literal == "Disabled" {
                Ok(0.)
            } else {
                Err("ENGINE_OVERRUN_NOT_DISABLED")
            };
        }
        return Err("MISSING_OR_UNSUPPORTED");
    }
    let value = literal.parse::<f64>().map_err(|_| "BINARY32_RANGE")?;
    if !value.is_finite() {
        return Err("NONFINITE_INPUT");
    }
    Ok(value)
}
struct Bucket {
    ratios: Vec<f32>,
    metrics: [Vec<f64>; 4],
    clamped: usize,
    first: usize,
    last: usize,
}
fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.
    } else {
        values[middle]
    }
}
fn percent_text(ratio: f64) -> String {
    let tenths = (ratio * 1000. + 0.5).floor() as u32;
    format!("{}.{:01}", tenths / 10, tenths % 10)
}
pub fn calculate_csv(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    log: &LogDocument,
    request: &CsvRequest,
    cancelled: impl FnMut() -> bool,
) -> Result<CsvProposal, CaptureError> {
    calculate_csv_at(session, profile, log, request, None, cancelled)
}
fn calculate_csv_at(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    log: &LogDocument,
    request: &CsvRequest,
    target: Option<cell_preview::Target>,
    mut cancelled: impl FnMut() -> bool,
) -> Result<CsvProposal, CaptureError> {
    if cancelled() {
        return Err(error("TUNING_RETIRED", "This calculation was retired."));
    }
    let prepared = prepare(session, profile, log, request)?;
    if let Some(target) = target {
        cell_preview::validate_target(
            target,
            request.layer_index,
            prepared.cells.contains_key(&target.site),
        )?;
    }
    let mut buckets: BTreeMap<[u32; 3], Bucket> = BTreeMap::new();
    let mut reasons = BTreeMap::new();
    let mut excluded_cells: BTreeMap<CsvRole, BTreeMap<[u32; 3], usize>> = BTreeMap::new();
    let mut duration_excluded_cells = BTreeMap::new();
    let mut evidence = Vec::new();
    let mut clamped_records = 0;
    let mut position: Option<([u32; 3], usize)> = None;
    for row in 0..log.row_count() {
        if row.is_multiple_of(256) && cancelled() {
            return Err(error("TUNING_RETIRED", "This calculation was retired."));
        }
        let mut positional = [None; 7];
        positional[0] = recorded_value(prepared.channels[0], row, CsvRole::EngineSpeed).ok();
        positional[1] = recorded_value(prepared.channels[1], row, CsvRole::ManifoldPressure).ok();
        let observed = attributed(&prepared, &positional, request.layer_index);
        position = observed.map(|site| {
            (
                site,
                position
                    .filter(|(prior, _)| *prior == site)
                    .map_or(row, |(_, started)| started),
            )
        });
        let mut values = [None; 7];
        let mut failure = None;
        for (index, role) in CsvRole::ALL.iter().copied().enumerate() {
            match recorded_value(prepared.channels[index], row, role) {
                Ok(value) => values[index] = Some(value),
                Err(code) => {
                    failure = Some((code, Some(role)));
                    break;
                }
            }
        }
        let site = attributed(&prepared, &values, request.layer_index);
        if failure.is_none()
            && site.is_some()
            && target.is_some_and(|target| Some(target.site) != site)
        {
            continue;
        }
        if failure.is_none() {
            failure = if site.is_none() {
                Some(("OUTSIDE_NATIVE_AXES", None))
            } else if !(60.0..=100.0).contains(&values[4].unwrap()) {
                Some(("COOLANT_OUT_OF_RANGE", Some(CsvRole::CoolantTemperature)))
            } else if values[5].unwrap() <= 6.0 {
                Some(("ENGINE_RUNTIME_TOO_SHORT", Some(CsvRole::EngineRunTime)))
            } else if values[6].unwrap() != 0.0 {
                Some((
                    "ENGINE_OVERRUN_NOT_DISABLED",
                    Some(CsvRole::EngineOverrunState),
                ))
            } else {
                None
            };
        }
        if failure.is_none() && request.minimum_residence_tenths > 0 {
            let start = position
                .ok_or_else(|| {
                    error(
                        "CSV_ROW_COORDINATE",
                        "The recorded position does not match this row.",
                    )
                })?
                .1;
            failure = match clock::reached(
                log.times()[start].literal(),
                log.times()[row].literal(),
                request.minimum_residence_tenths,
            ) {
                Some(true) => None,
                Some(false) => Some(("CELL_DURATION_TOO_SHORT", None)),
                None => {
                    return Err(error(
                        "RESIDENCE_CLOCK_UNSUPPORTED",
                        "The exact recorded CSV clock cannot be evaluated by this profile.",
                    ));
                }
            };
        }
        let mut scalar = None;
        if failure.is_none() {
            let cell = prepared.cells.get(&site.unwrap()).ok_or_else(|| {
                error(
                    "TUNING_SITE",
                    "Nearest site is absent from this native layer.",
                )
            })?;
            let before = target
                .map(|target| f32::from_bits(target.baseline_native_bits))
                .or_else(|| crate::number::parse(cell.original_text()))
                .ok_or_else(|| {
                    error(
                        "TUNING_VALUE",
                        "The original native baseline is not finite binary32.",
                    )
                })?;
            for (value, role) in [
                (f64::from(before), None),
                (values[2].unwrap(), Some(CsvRole::NormalisedLambda)),
                (values[3].unwrap(), Some(CsvRole::MixtureAim)),
            ] {
                let native = value as f32;
                if !native.is_finite() || native <= 0. {
                    failure = Some(("NONPOSITIVE_OR_NONFINITE", role));
                    break;
                }
            }
            if failure.is_none() {
                match scalar_correction(
                    CorrectionMethod::RecordedNormalised,
                    f64::from(before),
                    values[2].unwrap(),
                    values[3].unwrap(),
                    None,
                ) {
                    Ok(result) => scalar = Some(result),
                    Err(error) => {
                        let mut code = error
                            .issues
                            .first()
                            .map_or("BINARY32_RANGE", |issue| issue.code);
                        if code == "RESULT_NONFINITE"
                            && ((before * (values[2].unwrap() as f32)).is_infinite()
                                || ((before * (values[2].unwrap() as f32))
                                    / (values[3].unwrap() as f32))
                                    .is_infinite())
                        {
                            // Python's explicit binary32 pack raises on overflow.
                            code = "BINARY32_RANGE";
                        }
                        failure = Some((
                            code,
                            match code {
                                "LAMBDA_OUT_OF_RANGE" => Some(CsvRole::NormalisedLambda),
                                "MIXTURE_AIM_BELOW_MINIMUM" => Some(CsvRole::MixtureAim),
                                _ => None,
                            },
                        ));
                    }
                }
            }
        }
        if let Some((code, role)) = failure {
            *reasons.entry(code).or_insert(0) += 1;
            if let Some(site) = site.filter(|site| target.is_none_or(|target| target.site == *site))
            {
                if code == "CELL_DURATION_TOO_SHORT" {
                    *duration_excluded_cells.entry(site).or_insert(0) += 1;
                }
                if let Some(role) = role.filter(|role| {
                    matches!(
                        role,
                        CsvRole::NormalisedLambda
                            | CsvRole::MixtureAim
                            | CsvRole::CoolantTemperature
                            | CsvRole::EngineRunTime
                            | CsvRole::EngineOverrunState
                    )
                }) {
                    *excluded_cells
                        .entry(role)
                        .or_default()
                        .entry(site)
                        .or_insert(0) += 1;
                }
            }
        } else {
            let scalar = scalar.as_ref().expect("Successful scalar");
            let bucket = buckets.entry(site.unwrap()).or_insert_with(|| Bucket {
                ratios: Vec::new(),
                metrics: std::array::from_fn(|_| Vec::new()),
                clamped: 0,
                first: row,
                last: row,
            });
            bucket.ratios.push(scalar.after_clamp_ratio);
            for (index, value) in [values[2], values[3], values[4], values[5]]
                .iter()
                .enumerate()
            {
                bucket.metrics[index].push(value.unwrap());
            }
            bucket.last = row;
            bucket.clamped += usize::from(scalar.clamped);
            clamped_records += usize::from(scalar.clamped);
        }
        if evidence.len() < MAX_EVIDENCE_ROWS {
            evidence.push(CsvEvidence {
                row,
                source_record: log.row_source_record(row).expect("CSV record"),
                time_literal: log.times()[row].literal().into(),
                site,
                accepted: failure.is_none(),
                reason: failure.map(|(code, _)| code),
                failed_role: failure.and_then(|(_, role)| role),
                result_native_bits: scalar
                    .as_ref()
                    .map(|value| value.after_clamp_ratio.to_bits()),
                clamped: scalar.is_some_and(|value| value.clamped),
            });
        }
    }
    if cancelled() {
        return Err(error("TUNING_RETIRED", "This calculation was retired."));
    }
    let mut cells = Vec::new();
    for (index, (site, mut bucket)) in buckets.into_iter().enumerate() {
        if index.is_multiple_of(256) && cancelled() {
            return Err(error("TUNING_RETIRED", "This calculation was retired."));
        }
        bucket.ratios.sort_by(f32::total_cmp);
        let count = bucket.ratios.len();
        let middle = count / 2;
        let median_ratio = if count.is_multiple_of(2) {
            (f64::from(bucket.ratios[middle - 1]) + f64::from(bucket.ratios[middle])) / 2.
        } else {
            f64::from(bucket.ratios[middle])
        };
        let suggested_percent = percent_text(median_ratio);
        let proposed = (suggested_percent
            .parse::<f64>()
            .expect("Bounded percentage")
            / 100.) as f32;
        let metrics = bucket.metrics.each_mut().map(|values| median(values));
        if metrics.iter().any(|value| !value.is_finite()) {
            return Err(error(
                "AGGREGATE_NONFINITE",
                "The legacy median operation produced a nonfinite display aggregate; no proposal was published.",
            ));
        }
        cells.push(CsvCellProposal {
            site,
            count,
            clamped_count: bucket.clamped,
            before_native_bits: target
                .map(|target| target.baseline_native_bits)
                .unwrap_or_else(|| {
                    crate::number::parse(prepared.cells[&site].original_text())
                        .expect("Native baseline")
                        .to_bits()
                }),
            median_ratio,
            suggested_percent,
            proposed_native_bits: proposed.to_bits(),
            normalised_lambda: metrics[0],
            mixture_aim: metrics[1],
            coolant_temperature: metrics[2],
            engine_run_time: metrics[3],
            first_row: bucket.first,
            last_row: bucket.last,
            first_time_literal: log.times()[bucket.first].literal().into(),
            last_time_literal: log.times()[bucket.last].literal().into(),
        });
    }
    let accepted = cells.iter().map(|cell| cell.count).sum();
    let rejected = reasons.values().sum();
    Ok(CsvProposal {
        total_rows: log.row_count(),
        accepted,
        rejected,
        clamped_records,
        reasons,
        cells,
        excluded_cells,
        duration_excluded_cells,
        evidence,
        evidence_truncated: log.row_count() > MAX_EVIDENCE_ROWS,
        source: source_binding(session, profile, log),
        request: request.clone(),
    })
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../tests/support/synthetic_package.rs"]
mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CalibrationDocument, package_units::PackageUnits};
    pub(super) fn source() -> (CalibrationSession, DisplayProfile) {
        let mut xml = String::from(
            "<Configuration Synthetic=\"true\"><Group Name=\"\"><Table Name=\"Engine.Efficiency.Value\"><X><Cells Type=\"f32\" Unit=\"deg/s\"><Cell Site=\"0,0,0\">0</Cell><Cell Site=\"1,0,0\">3000</Cell></Cells></X><Y><Cells Type=\"f32\" Unit=\"Pa\"><Cell Site=\"0,0,0\">0</Cell><Cell Site=\"0,1,0\">100000</Cell><Cell Site=\"0,2,0\">0</Cell></Cells></Y><Z><Cells Type=\"f32\" Unit=\"Pa\"><Cell Site=\"0,0,0\">5000</Cell><Cell Site=\"0,0,1\">10000</Cell></Cells></Z><Body><Cells Type=\"f32\" Unit=\"ratio\">",
        );
        for z in 0..2 {
            for y in 0..3 {
                for x in 0..2 {
                    xml.push_str(&format!("<Cell Site=\"{x},{y},{z}\">0.5</Cell>"));
                }
            }
        }
        xml.push_str("</Cells></Body></Table></Group></Configuration>");
        let doc = CalibrationDocument::load(xml.as_bytes(), "SYNTHETIC-original.m1cfg").unwrap();
        let package = PackageUnits::from_bytes(fixture::PACKAGE, "SYNTHETIC-package").unwrap();
        let profile = package.bind(&doc).unwrap();
        (CalibrationSession::new(doc), profile)
    }
    fn log(rows: &str) -> LogDocument {
        LogDocument::from_motec_csv(format!("Format,MoTeC CSV File\nTime,Engine Speed,Inlet Manifold Pressure,Exhaust Lambda Normalised,Fuel Mixture Aim,Coolant Temperature,Engine Run Time,Engine Overrun State\ns,rpm,kPa,LA,LA,C,s,\n{rows}").as_bytes(),"SYNTHETIC-logged.csv").unwrap()
    }
    fn request(log: &LogDocument) -> CsvRequest {
        CsvRequest {
            bindings: CsvRole::ALL
                .into_iter()
                .zip(log.channels())
                .map(|(role, channel)| (role, channel.id().into()))
                .collect(),
            layer_index: 1,
            minimum_residence_tenths: 0,
        }
    }
    #[test]
    fn mapping_suggestions_require_exact_names_units_and_unique_recorded_columns() {
        let ordinary = log("0,0,0,1,1,80,7,0\n");
        assert_eq!(suggested_bindings(&ordinary), request(&ordinary).bindings);
        let ambiguous=LogDocument::from_motec_csv(b"Format,MoTeC CSV File\nTime,Engine Speed,Engine.Speed,Exhaust Lambda Normalised,Engine Run Time,Engine Overrun State,Coolant Temperature\ns,rpm,rpm,lambda,s,,F\n0,0,0,1,7,0,80\n","SYNTHETIC-ambiguous.csv").unwrap();
        let suggestions = suggested_bindings(&ambiguous);
        assert!(!suggestions.contains_key(&CsvRole::EngineSpeed));
        assert!(!suggestions.contains_key(&CsvRole::NormalisedLambda));
        assert!(!suggestions.contains_key(&CsvRole::CoolantTemperature));
        assert_eq!(suggestions.len(), 2);
        assert_eq!(
            suggestions[&CsvRole::EngineRunTime],
            ambiguous.channels()[3].id()
        );
    }
    #[test]
    fn one_record_uses_actual_legacy_policy_not_five_sample_or_relative_ten_percent_cap() {
        let (s, p) = source();
        let l = log("0,0,0,1.5,1,80,7,Disabled\n");
        let result = calculate_csv(&s, &p, &l, &request(&l), || false).unwrap();
        assert_eq!(result.accepted, 1);
        assert_eq!(result.cells.len(), 1);
        assert_eq!(result.cells[0].site, [0, 0, 1]);
        assert_eq!(result.cells[0].suggested_percent, "75.0");
        assert_eq!(result.cells[0].proposed_native_bits, 0.75f32.to_bits());
        assert_eq!(s.changes().len(), 0);
        assert_eq!(result.source_binding().csv_sha256, l.source_hash());
    }
    #[test]
    fn legacy_result_view_binds_exact_csv_columns_and_canonical_fraction_times() {
        let (s, p) = source();
        let l = log("0.00,0,0,1.5,1,80,7,Disabled\n0.10,0,0,1.5,1,80,7,Disabled\n");
        let r = request(&l);
        let result = calculate_csv(&s, &p, &l, &r, || false).unwrap();
        let view = result.legacy_result_view(&l).unwrap();
        assert_eq!(view.as_object().unwrap().len(), 11);
        assert_eq!(view["cells"][0]["before_percent"], "50.0");
        assert_eq!(view["cells"][0]["first_seconds_exact"], "0");
        assert_eq!(view["cells"][0]["last_seconds_exact"], "1/10");
        assert_eq!(view["cells"][0]["span_seconds"], 0.1);
        assert_eq!(view["mapping"]["normalised_lambda"], "csv:column:3");
        assert!(view["rejection_reasons"].is_null());
        assert_eq!(result.legacy_result_digest(&l).unwrap().len(), 64);
        let mapping = CsvRole::ALL
            .into_iter()
            .enumerate()
            .map(|(i, role)| (role, format!("csv:column:{}", i + 1)))
            .collect();
        assert_eq!(
            resolve_legacy_csv_bindings(&l, &mapping).unwrap(),
            r.bindings
        );
        let mut bad = r.bindings.clone();
        bad.insert(CsvRole::EngineSpeed, "csv:foreign:column:1".into());
        assert!(resolve_legacy_csv_bindings(&l, &bad).is_err());
        let different = log("0,0,0,1,1,80,7,0\n");
        assert!(result.legacy_result_view(&different).is_err());
    }
    #[test]
    fn per_record_absolute_clamp_precedes_even_median() {
        let (s, p) = source();
        let l = log("0,0,0,2,0.2,80,7,0\n0.1,0,0,0.2,5,80,7,0\n");
        let result = calculate_csv(&s, &p, &l, &request(&l), || false).unwrap();
        assert_eq!(result.accepted, 2);
        assert_eq!(result.clamped_records, 2);
        assert_eq!(result.cells[0].suggested_percent, "105.0");
        assert_eq!(result.cells[0].count, 2);
    }
    #[test]
    fn legacy_time_profile_rejects_extra_exponent_digits_even_without_residence() {
        let (s, p) = source();
        let l = log("0e00000,0,0,1,1,80,7,0\n");
        assert_eq!(
            calculate_csv(&s, &p, &l, &request(&l), || false)
                .unwrap_err()
                .code,
            "CSV_TIME"
        );
    }
    #[test]
    fn legacy_f32_overflow_is_binary32_range_not_zero_or_clamped_success() {
        let (s, _) = source();
        let xml = String::from_utf8(s.build_export().unwrap())
            .unwrap()
            .replace(">0.5</Cell>", ">3.402823466e38</Cell>");
        let doc =
            CalibrationDocument::load(xml.as_bytes(), "SYNTHETIC-extreme-baseline.m1cfg").unwrap();
        let package = PackageUnits::from_bytes(fixture::PACKAGE, "SYNTHETIC-package").unwrap();
        let p = package.bind(&doc).unwrap();
        let s = CalibrationSession::new(doc);
        let l = log("0,0,0,2,0.2,80,7,0\n");
        let result = calculate_csv(&s, &p, &l, &request(&l), || false).unwrap();
        assert_eq!(result.accepted, 0);
        assert_eq!(result.reasons.get("BINARY32_RANGE"), Some(&1));
    }
    #[test]
    fn nonfinite_legacy_metric_aggregate_fails_closed_without_changed_averaging_order() {
        let (s, p) = source();
        let l = log("0,0,0,1,1,80,1e308,0\n0.1,0,0,1,1,80,1e308,0\n");
        assert_eq!(
            calculate_csv(&s, &p, &l, &request(&l), || false)
                .unwrap_err()
                .code,
            "AGGREGATE_NONFINITE"
        );
    }
    #[test]
    fn complete_source_row_evidence_is_retained_and_pages_are_bounded() {
        let (s, p) = source();
        let rows = (0..1030)
            .map(|i| format!("{i},0,0,1,1,80,7,0\n"))
            .collect::<String>();
        let l = log(&rows);
        let result = calculate_csv(&s, &p, &l, &request(&l), || false).unwrap();
        assert_eq!(result.evidence.len(), 1030);
        assert!(!result.evidence_truncated);
        let page = result.evidence_page(1025, 200).unwrap();
        assert_eq!(page.len(), 5);
        assert_eq!(page[0].row, 1025);
        assert_eq!(page[0].source_record, 1029);
        assert_eq!(page[0].time_literal, "1025");
        assert!(result.evidence_page(0, 201).is_err());
        assert!(result.evidence_page(0, 0).is_err());
        assert!(result.evidence_page(usize::MAX, 200).unwrap().is_empty());
    }
    #[test]
    fn mapping_duplicate_and_unknown_ids_use_legacy_validation_priority() {
        let (s, p) = source();
        let l = log("0,0,0,1,1,80,7,0\n");
        let mut r = request(&l);
        r.bindings.insert(
            CsvRole::NormalisedLambda,
            r.bindings[&CsvRole::MixtureAim].clone(),
        );
        assert_eq!(
            calculate_csv(&s, &p, &l, &r, || false).unwrap_err().code,
            "TUNING_MAPPING"
        );
        r = request(&l);
        r.bindings
            .insert(CsvRole::EngineRunTime, "stale-source-channel".into());
        assert_eq!(
            calculate_csv(&s, &p, &l, &r, || false).unwrap_err().code,
            "TUNING_UNIT"
        );
    }
    #[test]
    fn source_request_binding_and_staged_baseline_are_never_interchangeable() {
        let (mut s, p) = source();
        let l = log("0,0,0,1,1,80,7,0\n");
        let r = request(&l);
        let result = calculate_csv(&s, &p, &l, &r, || false).unwrap();
        assert!(result.is_current(&s, &p, &l, &r));
        let mut changed = r.clone();
        changed.minimum_residence_tenths = 1;
        assert!(!result.is_current(&s, &p, &l, &changed));
        let different = log("0,0,0,1.1,1,80,7,0\n");
        assert!(!result.is_current(&s, &p, &different, &r));
        let id = s
            .document()
            .items()
            .iter()
            .find(|item| item.name() == "Engine.Efficiency.Value")
            .unwrap()
            .cells()[0]
            .id()
            .to_owned();
        s.stage(&id, "0.6").unwrap();
        let before = s.build_export().unwrap();
        assert!(!result.is_current(&s, &p, &l, &r));
        assert_eq!(
            calculate_csv(&s, &p, &l, &r, || false).unwrap_err().code,
            "BASELINE_CHANGED"
        );
        assert_eq!(s.build_export().unwrap(), before);
    }
    #[test]
    fn quality_failure_keeps_residence_but_missing_position_resets_it() {
        let (s, p) = source();
        let l = log("0,0,0,1,1,80,7,0\n0.05,0,0,NaN,1,80,7,0\n0.1,0,0,1,1,80,7,0\n");
        let mut r = request(&l);
        r.minimum_residence_tenths = 1;
        let result = calculate_csv(&s, &p, &l, &r, || false).unwrap();
        assert_eq!(result.accepted, 1);
        assert_eq!(result.duration_excluded_cells.get(&[0, 0, 1]), Some(&1));
        assert_eq!(result.reasons.get("NONFINITE_INPUT"), Some(&1));
        let l =
            log("0,0,0,1,1,80,7,0\n0.05,,0,1,1,80,7,0\n0.1,0,0,1,1,80,7,0\n0.2,0,0,1,1,80,7,0\n");
        r = request(&l);
        r.minimum_residence_tenths = 1;
        let result = calculate_csv(&s, &p, &l, &r, || false).unwrap();
        assert_eq!(result.accepted, 1);
        assert_eq!(result.duration_excluded_cells.get(&[0, 0, 1]), Some(&2));
    }
    #[test]
    fn nearest_ties_lower_and_outside_values_are_never_endpoint_clamped() {
        let (s, p) = source();
        let l = log(
            "0,250,50,1,1,80,7,0\n0.1,-1,0,1,1,80,7,0\n0.2,501,0,1,1,80,7,0\n0.3,499,99,1,1,80,7,0\n",
        );
        let result = calculate_csv(&s, &p, &l, &request(&l), || false).unwrap();
        assert_eq!(result.accepted, 2);
        assert_eq!(result.reasons.get("OUTSIDE_NATIVE_AXES"), Some(&2));
        assert_eq!(
            result
                .cells
                .iter()
                .map(|cell| cell.site)
                .collect::<Vec<_>>(),
            vec![[0, 0, 1], [1, 1, 1]]
        );
    }
    #[test]
    fn scalar_interpretation_keeps_original_missingness_and_literal_enum() {
        let (s, p) = source();
        let l = log("0,0,0,1e-1000,1,80,7,Disabled\n0.1,0,0,1,1,80,7,Disabled\n");
        assert_eq!(
            l.channels()[2].values()[0].numeric(),
            crate::log::NumericValue::OutOfRange
        );
        assert_eq!(l.channels()[6].values()[1].literal(), "Disabled");
        let result = calculate_csv(&s, &p, &l, &request(&l), || false).unwrap();
        assert_eq!(result.accepted, 1);
        assert_eq!(result.reasons.get("NONPOSITIVE_OR_NONFINITE"), Some(&1));
        assert_eq!(
            l.channels()[2].values()[0].numeric(),
            crate::log::NumericValue::OutOfRange
        );
        assert_eq!(
            l.channels()[6].values()[1].source_validity(),
            SourceValidity::Unknown
        );
        assert_eq!(l.channels()[6].values()[1].literal(), "Disabled");
    }
    #[test]
    fn cancellation_returns_no_partial_proposal_or_source_mutation() {
        use std::cell::Cell;
        let (s, p) = source();
        let rows = (0..600)
            .map(|i| format!("{i},0,0,1,1,80,7,0\n"))
            .collect::<String>();
        let l = log(&rows);
        let hash = l.source_hash().to_owned();
        let r = request(&l);
        assert_eq!(
            calculate_csv(&s, &p, &l, &r, || true).unwrap_err().code,
            "TUNING_RETIRED"
        );
        let calls = Cell::new(0);
        assert_eq!(
            calculate_csv(&s, &p, &l, &r, || {
                let n = calls.get() + 1;
                calls.set(n);
                n >= 3
            })
            .unwrap_err()
            .code,
            "TUNING_RETIRED"
        );
        assert_eq!(hash, l.source_hash());
        assert!(s.changes().is_empty());
    }
    #[test]
    fn half_up_percentage_boundary_and_native_neighbors_remain_exact() {
        assert_eq!(percent_text(0.1875), "18.8");
        assert_eq!(
            percent_text(f64::from(f32::from_bits(0.1875f32.to_bits() - 1))),
            "18.7"
        );
        assert_eq!(
            percent_text(f64::from(f32::from_bits(0.1875f32.to_bits() + 1))),
            "18.8"
        );
        assert_eq!(percent_text(0.3125), "31.3");
    }
}
