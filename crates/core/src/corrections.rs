//! Explicit offline VE proposals. No session mutation, sample interpolation or ECU access.
use crate::{
    CalibrationCell, CalibrationSession,
    log::{LogDocument, NumericValue, SourceValidity},
    package_units::DisplayProfile,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CorrectionMethod {
    RecordedNormalised,
    OrdinaryBank1Trim,
}
impl CorrectionMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::RecordedNormalised => "Recorded Normalised Lambda · VE",
            Self::OrdinaryBank1Trim => "Ordinary Lambda + Bank 1 trim · VE",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CorrectionRole {
    EngineSpeed,
    ManifoldPressure,
    NormalisedLambda,
    ExhaustLambda,
    MixtureAim,
    Bank1Trim,
    Coolant,
    EngineRunTime,
    Overrun,
    Idle,
    Cranking,
    Launch,
    FuelCut,
}
impl CorrectionRole {
    pub fn required(method: CorrectionMethod) -> Vec<Self> {
        let mut roles = vec![Self::EngineSpeed, Self::ManifoldPressure];
        match method {
            CorrectionMethod::RecordedNormalised => roles.push(Self::NormalisedLambda),
            CorrectionMethod::OrdinaryBank1Trim => {
                roles.extend([Self::ExhaustLambda, Self::Bank1Trim])
            }
        }
        roles.extend([
            Self::MixtureAim,
            Self::Coolant,
            Self::EngineRunTime,
            Self::Overrun,
            Self::Idle,
            Self::Cranking,
            Self::Launch,
            Self::FuelCut,
        ]);
        roles
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::EngineSpeed => "Engine speed",
            Self::ManifoldPressure => "Manifold pressure",
            Self::NormalisedLambda => "Recorded Normalised Lambda",
            Self::ExhaustLambda => "Ordinary exhaust lambda",
            Self::MixtureAim => "Recorded mixture aim",
            Self::Bank1Trim => "Bank 1 closed-loop trim",
            Self::Coolant => "Coolant temperature",
            Self::EngineRunTime => "Engine Run Time",
            Self::Overrun => "Engine Overrun State",
            Self::Idle => "Idle state",
            Self::Cranking => "Cranking state",
            Self::Launch => "Launch state",
            Self::FuelCut => "Fuel-cut state",
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct CorrectionBinding {
    pub role: CorrectionRole,
    pub channel_id: String,
    pub inactive_value: Option<f64>,
    pub inactive_confirmed: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct CorrectionRegion {
    pub x_sites: Vec<u32>,
    pub y_sites: Vec<u32>,
    pub z_site: u32,
}
#[derive(Debug, Clone, PartialEq)]
pub struct CorrectionRequest {
    pub method: CorrectionMethod,
    pub bindings: Vec<CorrectionBinding>,
    pub region: CorrectionRegion,
    pub minimum_residence_tenths: u8,
}
#[derive(Debug, Clone, PartialEq)]
pub struct CorrectionIssue {
    pub role: Option<CorrectionRole>,
    pub code: &'static str,
    pub message: String,
}
#[derive(Debug, Clone, PartialEq)]
pub struct CorrectionError {
    pub issues: Vec<CorrectionIssue>,
}
impl std::fmt::Display for CorrectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, issue) in self.issues.iter().enumerate() {
            if index > 0 {
                write!(f, "; ")?;
            }
            write!(f, "{}", issue.message)?;
        }
        Ok(())
    }
}
impl std::error::Error for CorrectionError {}
fn error(code: &'static str, message: &str) -> CorrectionError {
    CorrectionError {
        issues: vec![CorrectionIssue {
            role: None,
            code,
            message: message.into(),
        }],
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ScalarCorrection {
    pub before_clamp_ratio: f32,
    pub after_clamp_ratio: f32,
    pub clamped: bool,
}
pub fn scalar_correction(
    method: CorrectionMethod,
    baseline_ratio: f64,
    lambda: f64,
    aim: f64,
    bank1_trim: Option<f64>,
) -> Result<ScalarCorrection, CorrectionError> {
    let positive = |value: f64| value.is_finite() && value > 0.;
    if ![baseline_ratio, lambda, aim].into_iter().all(positive) {
        return Err(error(
            "NONPOSITIVE_OR_NONFINITE",
            "Positive finite VE, lambda and aim are required.",
        ));
    }
    let result = match method {
        CorrectionMethod::RecordedNormalised => {
            let (baseline, lambda, aim) = (baseline_ratio as f32, lambda as f32, aim as f32);
            if ![baseline, lambda, aim]
                .into_iter()
                .all(|value| value.is_finite() && value > 0.)
            {
                return Err(error(
                    "NONPOSITIVE_OR_NONFINITE",
                    "Normalized operands must retain positive finite binary32 values.",
                ));
            }
            if !(0.2_f32..=2.).contains(&lambda) {
                return Err(error(
                    "LAMBDA_OUT_OF_RANGE",
                    "Correction lambda must be between 0.2 and 2.0 inclusive.",
                ));
            }
            if aim < 0.2_f32 {
                return Err(error(
                    "MIXTURE_AIM_BELOW_MINIMUM",
                    "Mixture aim must be at least 0.2.",
                ));
            }
            (baseline * lambda) / aim
        }
        CorrectionMethod::OrdinaryBank1Trim => {
            let trim = bank1_trim
                .ok_or_else(|| error("MISSING_TRIM", "Recorded Bank 1 trim is required."))?;
            if !positive(trim) {
                return Err(error(
                    "NONPOSITIVE_OR_NONFINITE",
                    "Bank 1 trim must be positive and finite.",
                ));
            }
            if !(0.2..=2.).contains(&(lambda * trim)) {
                return Err(error(
                    "LAMBDA_OUT_OF_RANGE",
                    "Lambda multiplied by Bank 1 trim must be between 0.2 and 2.0 inclusive.",
                ));
            }
            if aim < 0.2 {
                return Err(error(
                    "MIXTURE_AIM_BELOW_MINIMUM",
                    "Mixture aim must be at least 0.2.",
                ));
            }
            (baseline_ratio * (lambda / aim) * trim) as f32
        }
    };
    if !result.is_finite() || result <= 0. {
        return Err(error(
            "RESULT_NONFINITE",
            "The binary32 result is not positive and finite.",
        ));
    }
    let corrected = result.clamp(0.1, 2.);
    Ok(ScalarCorrection {
        before_clamp_ratio: result,
        after_clamp_ratio: corrected,
        clamped: result != corrected,
    })
}
#[derive(Debug, Clone)]
pub struct CorrectionCell {
    pub cell_id: String,
    pub coordinates: [u32; 3],
    pub before_native: String,
    pub median_ratio: f64,
    pub suggested_percent: String,
    pub proposed_native: String,
    pub contributing_records: usize,
    pub clamped_records: usize,
    pub first_row: usize,
    pub last_row: usize,
    pub relative_change_percent: f64,
}
#[derive(Debug, Clone)]
pub struct CorrectionRecord {
    pub row: usize,
    pub sample_indices: Vec<(CorrectionRole, usize)>,
    pub coordinates: Option<[u32; 3]>,
    pub rejection: Option<&'static str>,
    pub result: Option<ScalarCorrection>,
}
#[derive(Debug, Clone)]
pub struct CorrectionPreview {
    pub cells: Vec<CorrectionCell>,
    pub records: Vec<CorrectionRecord>,
    pub total_rows: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub reasons: BTreeMap<&'static str, usize>,
    pub overrun_excluded_cells: BTreeMap<[u32; 3], usize>,
    pub evidence_truncated: bool,
    tune_hash: String,
    log_hash: String,
    profile_identity: String,
    revision: u64,
    request: CorrectionRequest,
}
impl CorrectionPreview {
    pub fn is_current(
        &self,
        session: &CalibrationSession,
        profile: &DisplayProfile,
        log: &LogDocument,
        request: &CorrectionRequest,
    ) -> bool {
        self.tune_hash == session.document().source_hash()
            && self.log_hash == log.source_hash()
            && self.profile_identity == profile.identity()
            && self.revision == session.revision()
            && self.request == *request
    }
}
struct Prepared<'a> {
    mapping: BTreeMap<CorrectionRole, (usize, Option<f64>)>,
    x: Vec<(f64, u32)>,
    y: Vec<(f64, u32)>,
    cells: BTreeMap<[u32; 3], &'a CalibrationCell>,
}
fn state_role(role: CorrectionRole) -> bool {
    matches!(
        role,
        CorrectionRole::Idle
            | CorrectionRole::Cranking
            | CorrectionRole::Launch
            | CorrectionRole::FuelCut
    )
}
fn allowed_unit(role: CorrectionRole, unit: &str) -> bool {
    match role {
        CorrectionRole::EngineSpeed => unit == "rpm",
        CorrectionRole::ManifoldPressure => matches!(unit, "kPa" | "Pa"),
        CorrectionRole::NormalisedLambda
        | CorrectionRole::ExhaustLambda
        | CorrectionRole::MixtureAim => unit == "LA",
        CorrectionRole::Bank1Trim => unit == "ratio",
        CorrectionRole::Coolant => matches!(unit, "C" | "°C" | "degC"),
        CorrectionRole::EngineRunTime => unit == "s",
        _ => unit.is_empty(),
    }
}
fn allowed_identity(role: CorrectionRole, name: &str) -> bool {
    match role {
        CorrectionRole::NormalisedLambda => {
            ["Exhaust Lambda Normalised", "Exhaust.Lambda.Normalised"].contains(&name)
        }
        CorrectionRole::ExhaustLambda => [
            "Exhaust_Lambda",
            "Exhaust Lambda",
            "Exhaust.Lambda.Value",
            "Exhaust.Lambda",
        ]
        .contains(&name),
        CorrectionRole::Bank1Trim => [
            "Fuel_Closed_Loop_Ctrl_Bk_1_Trim",
            "Fuel Closed Loop Control Bank 1 Trim",
            "Fuel.Closed Loop.Control.Bank 1.Trim.Value",
        ]
        .contains(&name),
        CorrectionRole::EngineRunTime => [
            "Engine_Run_Time",
            "Engine Run Time",
            "Engine.Run Time",
            "Engine.Run Time.Value",
        ]
        .contains(&name),
        CorrectionRole::Overrun => [
            "Engine_Overrun_State",
            "Engine Overrun State",
            "Engine.Overrun.State",
        ]
        .contains(&name),
        _ => true,
    }
}
fn prepare<'a>(
    session: &'a CalibrationSession,
    profile: &DisplayProfile,
    log: &LogDocument,
    request: &CorrectionRequest,
) -> Result<Prepared<'a>, CorrectionError> {
    let mut issues = Vec::new();
    let mut issue = |role, code, message: String| {
        issues.push(CorrectionIssue {
            role,
            code,
            message,
        })
    };
    if profile.calibration_hash() != session.document().source_hash() {
        issue(
            None,
            "PROFILE_MISMATCH",
            "Attach the package to this exact tune source before analysis.".into(),
        );
    }
    if request.minimum_residence_tenths > 8 {
        issue(
            None,
            "RESIDENCE_RANGE",
            "Minimum residence must be 0.0 to 0.8 seconds in 0.1-second steps.".into(),
        );
    }
    if log.row_count() > 1_000_000 {
        issue(
            None,
            "WORK_LIMIT",
            "Correction analysis supports at most 1,000,000 navigation rows.".into(),
        );
    }
    if request.minimum_residence_tenths > 0
        && log.native_reference_rate_hz().is_none()
        && log.times().iter().any(|time| {
            exact_residence(
                time.literal(),
                time.literal(),
                request.minimum_residence_tenths,
            )
            .is_none()
        })
    {
        issue(
            None,
            "RESIDENCE_CLOCK_UNSUPPORTED",
            "The exact CSV residence clock exceeds the checked decimal arithmetic range.".into(),
        );
    }
    let required = CorrectionRole::required(request.method);
    let mut mapping = BTreeMap::new();
    let mut selected = BTreeSet::new();
    for &role in &required {
        let found: Vec<_> = request
            .bindings
            .iter()
            .filter(|binding| binding.role == role)
            .collect();
        if found.len() != 1 || found[0].channel_id.is_empty() {
            issue(
                Some(role),
                "MISSING_CHANNEL",
                format!("Select exactly one recorded {} channel.", role.label()),
            );
            continue;
        }
        let binding = found[0];
        let Some(index) = log
            .channels()
            .iter()
            .position(|channel| channel.id() == binding.channel_id)
        else {
            issue(
                Some(role),
                "MISSING_CHANNEL",
                format!(
                    "The selected {} channel is absent from this log.",
                    role.label()
                ),
            );
            continue;
        };
        if !selected.insert(binding.channel_id.as_str()) {
            issue(
                Some(role),
                "DUPLICATE_CHANNEL",
                "Each correction role requires a distinct recorded channel.".into(),
            );
        }
        let channel = &log.channels()[index];
        if !allowed_unit(role, channel.unit()) {
            issue(
                Some(role),
                "UNSUPPORTED_UNIT",
                format!(
                    "The selected {} channel has unsupported recorded units.",
                    role.label()
                ),
            );
        }
        if !allowed_identity(role, channel.name()) {
            issue(
                Some(role),
                "UNSUPPORTED_IDENTITY",
                format!(
                    "Select the supported recorded {} identity; no related signal is substituted.",
                    role.label()
                ),
            );
        }
        if state_role(role)
            && (!binding.inactive_confirmed
                || binding
                    .inactive_value
                    .is_none_or(|value| !value.is_finite()))
        {
            issue(
                Some(role),
                "UNCONFIRMED_STATE",
                format!(
                    "Confirm the finite recorded inactive value for {}.",
                    role.label()
                ),
            );
        }
        mapping.insert(role, (index, binding.inactive_value));
    }
    if request
        .bindings
        .iter()
        .any(|binding| !required.contains(&binding.role))
    {
        issue(
            None,
            "UNEXPECTED_ROLE",
            "Remove mappings belonging to a different correction method.".into(),
        );
    }
    let region = &request.region;
    if region.x_sites.is_empty()
        || region.y_sites.is_empty()
        || region
            .x_sites
            .len()
            .checked_mul(region.y_sites.len())
            .is_none_or(|count| count > 65_536)
        || region
            .x_sites
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .len()
            != region.x_sites.len()
        || region
            .y_sites
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .len()
            != region.y_sites.len()
    {
        issue(
            None,
            "INVALID_REGION",
            "Select a nonempty unique stored-site rectangle of at most 65,536 cells.".into(),
        );
        return Err(CorrectionError { issues });
    }
    let item = session
        .document()
        .items()
        .iter()
        .find(|item| item.name() == "Engine.Efficiency.Value");
    let mut x = Vec::new();
    let mut y = Vec::new();
    let mut cells = BTreeMap::new();
    if let Some(item) = item.filter(|item| profile.supports_efficiency_tracking(item)) {
        let z_axes: Vec<_> = item
            .axes()
            .iter()
            .filter(|axis| axis.name() == "Z")
            .collect();
        let z_headings: Vec<_> = z_axes
            .iter()
            .flat_map(|axis| axis.cells())
            .filter(|cell| cell.z() == region.z_site)
            .collect();
        if z_axes.len() != 1
            || z_headings.len() != 1
            || z_headings[0].x() != 0
            || z_headings[0].y() != 0
            || !crate::unflagged_state(z_headings[0].state())
            || profile
                .precise_axis_value(z_headings[0])
                .is_none_or(|value| !value.is_finite())
        {
            issue(
                None,
                "INVALID_SLICE",
                "Select an existing unambiguous stored ambient-pressure Z site.".into(),
            );
        }
        for (axis_name, sites, dimension, headings) in [
            ("X", &region.x_sites, 0, &mut x),
            ("Y", &region.y_sites, 1, &mut y),
        ] {
            let axes: Vec<_> = item
                .axes()
                .iter()
                .filter(|axis| axis.name() == axis_name)
                .collect();
            if axes.len() != 1 {
                issue(
                    None,
                    "INVALID_REGION",
                    "Stored region axis is missing or ambiguous.".into(),
                );
                continue;
            }
            let mut by_site = BTreeMap::new();
            for cell in axes[0].cells() {
                by_site
                    .entry(cell.coordinates()[dimension])
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(cell));
            }
            for &site in sites {
                let cell = by_site.get(&site).copied().flatten();
                let value = cell
                    .filter(|cell| {
                        cell.coordinates()
                            .iter()
                            .enumerate()
                            .all(|(i, &v)| i == dimension || v == 0)
                            && crate::unflagged_state(cell.state())
                    })
                    .and_then(|cell| profile.precise_axis_value(cell));
                if let Some(value) = value.filter(|value| value.is_finite() && *value >= 0.) {
                    headings.push((value, site));
                } else {
                    issue(None,"INVALID_REGION","Selected headings must be finite, unambiguous, nonnegative package values.".into());
                }
            }
            headings.sort_by(|a, b| a.0.total_cmp(&b.0));
            if headings.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
                issue(None,"AMBIGUOUS_REGION","Selected headings contain duplicate physical values; choose unique stored sites explicitly.".into());
            }
        }
        let mut by_coordinates = BTreeMap::new();
        for cell in item.cells().iter().filter(|cell| cell.z() == region.z_site) {
            by_coordinates
                .entry(cell.coordinates())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(cell));
        }
        for &x in &region.x_sites {
            for &y in &region.y_sites {
                let coordinates = [x, y, region.z_site];
                let Some(cell) = by_coordinates.get(&coordinates).copied().flatten() else {
                    issue(
                        None,
                        "MISSING_CELL",
                        "The selected stored rectangle contains a hole or ambiguous body cell."
                            .into(),
                    );
                    continue;
                };
                if !cell.is_editable()
                    || !crate::unflagged_state(cell.state())
                    || cell.native_type() != "f32"
                    || cell.unit() != "ratio"
                {
                    issue(
                        None,
                        "PROTECTED_TARGET",
                        "A selected stored target is protected or unsupported.".into(),
                    );
                    continue;
                }
                if session
                    .value(cell.id())
                    .ok()
                    .and_then(crate::number::parse)
                    .is_none_or(|value| !value.is_finite() || value <= 0.)
                {
                    issue(
                        None,
                        "INVALID_BASELINE",
                        "Each selected current efficiency value must be positive and finite."
                            .into(),
                    );
                    continue;
                }
                cells.insert(coordinates, cell);
            }
        }
    } else {
        issue(
            None,
            "UNSUPPORTED_TABLE",
            "A source-bound Engine Efficiency package profile is required.".into(),
        );
    }
    if issues.is_empty() {
        Ok(Prepared {
            mapping,
            x,
            y,
            cells,
        })
    } else {
        Err(CorrectionError { issues })
    }
}
pub fn readiness(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    log: &LogDocument,
    request: &CorrectionRequest,
) -> Vec<CorrectionIssue> {
    prepare(session, profile, log, request)
        .err()
        .map_or_else(Vec::new, |error| error.issues)
}
fn nearest(headings: &[(f64, u32)], value: f64) -> Option<u32> {
    if value < headings.first()?.0 || value > headings.last()?.0 {
        return None;
    }
    let index = headings.partition_point(|heading| heading.0 < value);
    if index == 0 {
        return Some(headings[0].1);
    }
    if index == headings.len() || value - headings[index - 1].0 <= headings[index].0 - value {
        Some(headings[index - 1].1)
    } else {
        Some(headings[index].1)
    }
}
#[derive(Clone, Copy)]
struct DecimalTime {
    coefficient: i128,
    exponent: i32,
}
fn decimal_time(text: &str) -> Option<DecimalTime> {
    let (number, exponent) = text
        .split_once(['e', 'E'])
        .map_or((text, 0), |(number, exponent)| {
            (number, exponent.parse::<i32>().unwrap_or(i32::MAX))
        });
    let negative = number.starts_with('-');
    let number = number.trim_start_matches(['-', '+']);
    let fraction = number
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    let mut digits: String = number.chars().filter(|ch| *ch != '.').collect();
    let mut exponent = exponent.checked_sub(i32::try_from(fraction).ok()?)?;
    while digits.ends_with('0') && digits.len() > 1 {
        digits.pop();
        exponent = exponent.checked_add(1)?;
    }
    let coefficient = digits.parse::<i128>().ok()?;
    Some(DecimalTime {
        coefficient: if negative { -coefficient } else { coefficient },
        exponent,
    })
}
fn exact_residence(start: &str, end: &str, tenths: u8) -> Option<bool> {
    let (start, end) = (decimal_time(start)?, decimal_time(end)?);
    let exponent = start.exponent.min(end.exponent).min(-1);
    let scaled = |value: DecimalTime| {
        value.coefficient.checked_mul(
            10_i128.checked_pow(u32::try_from(value.exponent.checked_sub(exponent)?).ok()?)?,
        )
    };
    let elapsed = scaled(end)?.checked_sub(scaled(start)?)?;
    let threshold = i128::from(tenths)
        .checked_mul(10_i128.checked_pow(u32::try_from((-1_i32).checked_sub(exponent)?).ok()?)?)?;
    Some(elapsed >= threshold)
}
fn residence(log: &LogDocument, start: usize, end: usize, tenths: u8) -> Option<bool> {
    if let Some(rate) = log.native_reference_rate_hz() {
        Some(
            (end.checked_sub(start)? as u64).checked_mul(10)?
                >= u64::from(tenths) * u64::from(rate),
        )
    } else {
        exact_residence(
            log.times().get(start)?.literal(),
            log.times().get(end)?.literal(),
            tenths,
        )
    }
}
fn percent_proposal(ratio: f64) -> String {
    let text = (ratio * 100.).to_string();
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut tenths = whole
        .parse::<u32>()
        .expect("bounded positive VE percentage")
        * 10;
    tenths += fraction
        .as_bytes()
        .first()
        .map_or(0, |digit| u32::from(digit - b'0'));
    if fraction
        .as_bytes()
        .get(1)
        .is_some_and(|digit| *digit >= b'5')
    {
        tenths += 1;
    }
    format!("{}.{}", tenths / 10, tenths % 10)
}
struct Bucket {
    ratios: Vec<f32>,
    clamped: usize,
    first: usize,
    last: usize,
}
pub fn calculate(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    log: &LogDocument,
    request: &CorrectionRequest,
    mut cancelled: impl FnMut(usize, usize) -> bool,
) -> Result<CorrectionPreview, CorrectionError> {
    let total = log.row_count();
    if cancelled(0, total) {
        return Err(error(
            "CANCELLED",
            "Correction analysis was cancelled; no preview published.",
        ));
    }
    let prepared = prepare(session, profile, log, request)?;
    let mut buckets: BTreeMap<[u32; 3], Bucket> = BTreeMap::new();
    let mut records = Vec::new();
    let mut reasons = BTreeMap::new();
    let mut overrun_excluded_cells = BTreeMap::new();
    let mut accepted = 0;
    let mut rejected = 0;
    let mut position: Option<([u32; 3], usize)> = None;
    for row in 0..total {
        if row > 0 && row % 256 == 0 && cancelled(row, total) {
            return Err(error(
                "CANCELLED",
                "Correction analysis was cancelled; no preview published.",
            ));
        }
        let mut values = BTreeMap::new();
        let mut sample_indices = Vec::new();
        let mut rejection = None;
        let mut reading_role = None;
        for role in CorrectionRole::required(request.method) {
            reading_role = Some(role);
            let (channel_index, _) = prepared.mapping[&role];
            let channel = &log.channels()[channel_index];
            let Some(index) = log.sample_index_at_row(channel_index, row) else {
                rejection = Some("MISSING_EXACT_SAMPLE");
                break;
            };
            sample_indices.push((role, index));
            if channel.validity_at(index) == Some(SourceValidity::NativeInvalid) {
                rejection = Some("SOURCE_INVALID");
                break;
            }
            let value = match channel.numeric_at(index) {
                Some(NumericValue::Finite(value)) if value.is_finite() => value,
                _ if role == CorrectionRole::Overrun
                    && channel
                        .sample(index)
                        .is_some_and(|sample| sample.literal() == "Disabled") =>
                {
                    0.
                }
                _ => {
                    rejection = Some("MISSING_OR_NONFINITE_INPUT");
                    break;
                }
            };
            values.insert(role, value);
            reading_role = None;
        }
        let coordinates = values
            .get(&CorrectionRole::EngineSpeed)
            .zip(values.get(&CorrectionRole::ManifoldPressure))
            .and_then(|(&rpm, &pressure)| {
                let pressure_index = prepared.mapping[&CorrectionRole::ManifoldPressure].0;
                let original_pressure = pressure;
                let pressure = if log.channels()[pressure_index].unit() == "Pa" {
                    crate::package_units::pressure_pa_to_kpa(pressure)
                } else {
                    pressure
                };
                if !pressure.is_finite() || (pressure == 0. && original_pressure != 0.) {
                    return None;
                }
                Some([
                    nearest(&prepared.x, rpm)?,
                    nearest(&prepared.y, pressure)?,
                    request.region.z_site,
                ])
            });
        position = coordinates.map(|coordinates| {
            let start = position
                .filter(|(prior, _)| *prior == coordinates)
                .map_or(row, |(_, start)| start);
            (coordinates, start)
        });
        if rejection.is_none() && coordinates.is_none() {
            rejection = Some("OUTSIDE_REGION");
        }
        if rejection.is_none() {
            if !(60.0..=100.0).contains(&values[&CorrectionRole::Coolant]) {
                rejection = Some("COOLANT_OUT_OF_RANGE");
            } else if values[&CorrectionRole::EngineRunTime] <= 6. {
                rejection = Some("ENGINE_RUNTIME_TOO_SHORT");
            } else if values[&CorrectionRole::Overrun] != 0. {
                rejection = Some("OVERRUN_ACTIVE");
            } else {
                for (role, code) in [
                    (CorrectionRole::Idle, "IDLE_ACTIVE"),
                    (CorrectionRole::Cranking, "CRANKING_ACTIVE"),
                    (CorrectionRole::Launch, "LAUNCH_ACTIVE"),
                    (CorrectionRole::FuelCut, "FUEL_CUT_ACTIVE"),
                ] {
                    if values[&role] != prepared.mapping[&role].1.expect("confirmed state") {
                        rejection = Some(code);
                        break;
                    }
                }
            }
        }
        if rejection.is_none() && request.minimum_residence_tenths > 0 {
            rejection = match residence(
                log,
                position.expect("mapped position").1,
                row,
                request.minimum_residence_tenths,
            ) {
                Some(true) => None,
                Some(false) => Some("CELL_DURATION_TOO_SHORT"),
                None => Some("RESIDENCE_CLOCK_UNSUPPORTED"),
            };
        }
        let mut result = None;
        if rejection.is_none() {
            let coordinates = coordinates.expect("mapped position");
            let cell = prepared.cells[&coordinates];
            let baseline = f64::from(
                crate::number::parse(
                    session
                        .value(cell.id())
                        .map_err(|error| self::error("BASELINE_CHANGED", &error.to_string()))?,
                )
                .expect("validated baseline"),
            );
            let lambda = values[&match request.method {
                CorrectionMethod::RecordedNormalised => CorrectionRole::NormalisedLambda,
                CorrectionMethod::OrdinaryBank1Trim => CorrectionRole::ExhaustLambda,
            }];
            match scalar_correction(
                request.method,
                baseline,
                lambda,
                values[&CorrectionRole::MixtureAim],
                values.get(&CorrectionRole::Bank1Trim).copied(),
            ) {
                Ok(scalar) => {
                    let bucket = buckets.entry(coordinates).or_insert_with(|| Bucket {
                        ratios: Vec::new(),
                        clamped: 0,
                        first: row,
                        last: row,
                    });
                    bucket.ratios.push(scalar.after_clamp_ratio);
                    bucket.clamped += usize::from(scalar.clamped);
                    bucket.last = row;
                    result = Some(scalar);
                    accepted += 1;
                }
                Err(error) => rejection = Some(error.issues[0].code),
            }
        }
        if let Some(code) = rejection {
            rejected += 1;
            *reasons.entry(code).or_insert(0) += 1;
            if (code == "OVERRUN_ACTIVE" || reading_role == Some(CorrectionRole::Overrun))
                && let Some(coordinates) = coordinates
            {
                *overrun_excluded_cells.entry(coordinates).or_insert(0) += 1;
            }
        }
        if records.len() < 4096 {
            records.push(CorrectionRecord {
                row,
                sample_indices,
                coordinates,
                rejection,
                result,
            });
        }
    }
    if cancelled(total, total) {
        return Err(error(
            "CANCELLED",
            "Correction analysis was cancelled; no preview published.",
        ));
    }
    let mut cells = Vec::with_capacity(buckets.len());
    for (bucket_index, (coordinates, mut bucket)) in buckets.into_iter().enumerate() {
        if bucket_index.is_multiple_of(256) && cancelled(total, total) {
            return Err(error(
                "CANCELLED",
                "Correction analysis was cancelled during aggregation; no preview published.",
            ));
        }
        bucket.ratios.sort_by(f32::total_cmp);
        let count = bucket.ratios.len();
        let middle = count / 2;
        let median_ratio = if count % 2 == 0 {
            (f64::from(bucket.ratios[middle - 1]) + f64::from(bucket.ratios[middle])) / 2.
        } else {
            f64::from(bucket.ratios[middle])
        };
        let cell = prepared.cells[&coordinates];
        let before_native = session
            .value(cell.id())
            .map_err(|error| self::error("BASELINE_CHANGED", &error.to_string()))?
            .to_owned();
        let suggested_percent = percent_proposal(median_ratio);
        let proposed_native = profile
            .native_input(cell, &suggested_percent)
            .map_err(|error| self::error("PROPOSAL_REJECTED", &error.to_string()))?;
        let baseline = f64::from(crate::number::parse(&before_native).expect("validated baseline"));
        let proposed =
            f64::from(crate::number::parse(&proposed_native).expect("validated proposal"));
        cells.push(CorrectionCell {
            cell_id: cell.id().into(),
            coordinates,
            before_native,
            median_ratio,
            suggested_percent,
            proposed_native,
            contributing_records: count,
            clamped_records: bucket.clamped,
            first_row: bucket.first,
            last_row: bucket.last,
            relative_change_percent: (proposed / baseline - 1.) * 100.,
        });
    }
    let proposed: Vec<_> = cells
        .iter()
        .map(|cell| (cell.cell_id.as_str(), cell.proposed_native.as_str()))
        .collect();
    session
        .preview_many(&proposed)
        .map_err(|error| self::error("PROPOSAL_REJECTED", &error.to_string()))?;
    if cancelled(total, total) {
        return Err(error(
            "CANCELLED",
            "Correction analysis was cancelled before publication; no preview published.",
        ));
    }
    Ok(CorrectionPreview {
        cells,
        records,
        total_rows: total,
        accepted,
        rejected,
        reasons,
        overrun_excluded_cells,
        evidence_truncated: total > 4096,
        tune_hash: session.document().source_hash().into(),
        log_hash: log.source_hash().into(),
        profile_identity: profile.identity().into(),
        revision: session.revision(),
        request: request.clone(),
    })
}
pub fn display_capped_change(change_percent: f64, cap_percent: f64) -> Option<f64> {
    (change_percent.is_finite() && cap_percent.is_finite() && cap_percent >= 0.)
        .then(|| change_percent.clamp(-cap_percent, cap_percent))
}
