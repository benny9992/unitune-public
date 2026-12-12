//! Five-role input evidence only. No sample eligibility or correction authority.
use super::inputs::{ChannelDeclaration, SourceStatusInputs};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickLambdaRole {
    EngineEfficiencyTable,
    EngineSpeed,
    ManifoldPressure,
    MixtureAim,
    NormalisedLambda,
}
impl QuickLambdaRole {
    pub const ALL: [Self; 5] = [
        Self::EngineEfficiencyTable,
        Self::EngineSpeed,
        Self::ManifoldPressure,
        Self::MixtureAim,
        Self::NormalisedLambda,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Self::EngineEfficiencyTable => "engine_efficiency_table",
            Self::EngineSpeed => "engine_speed",
            Self::ManifoldPressure => "manifold_pressure",
            Self::MixtureAim => "mixture_aim",
            Self::NormalisedLambda => "normalised_lambda",
        }
    }
    pub fn supported_paths(self) -> &'static [&'static str] {
        match self {
            Self::EngineEfficiencyTable => &["Engine.Efficiency.Value"],
            Self::EngineSpeed => &["Engine.Speed.Reference.Engine Speed", "Engine.Speed"],
            Self::ManifoldPressure => &["Inlet.Manifold.Pressure.Value", "Inlet.Manifold.Pressure"],
            Self::MixtureAim => &[
                "Fuel.Mixture Aim.Value",
                "Fuel.Mixture Aim",
                "Fuel.Mixture.Aim",
            ],
            Self::NormalisedLambda => &["Exhaust.Lambda.Normalised", "Exhaust Lambda Normalised"],
        }
    }
    pub fn input_unit(self) -> &'static str {
        match self {
            Self::EngineEfficiencyTable => "ratio",
            Self::EngineSpeed => "rpm",
            Self::ManifoldPressure => "kPa",
            Self::MixtureAim | Self::NormalisedLambda => "LA",
        }
    }
    pub fn package_unit(self) -> &'static str {
        match self {
            Self::EngineSpeed => "deg/s",
            Self::ManifoldPressure => "Pa",
            other => other.input_unit(),
        }
    }
    pub fn capture_role(self) -> bool {
        self != Self::EngineEfficiencyTable
    }
}
#[derive(Debug, Clone)]
pub struct QuickLambdaSelection {
    pub role: QuickLambdaRole,
    pub source_id: Option<String>,
    pub evidence: String,
}
#[derive(Debug, Clone)]
pub struct QuickLambdaRequest {
    pub bindings: Vec<QuickLambdaSelection>,
    pub package_paths: BTreeMap<QuickLambdaRole, String>,
    pub exact_path_handoff: bool,
}
impl Default for QuickLambdaRequest {
    fn default() -> Self {
        Self {
            bindings: vec![],
            package_paths: BTreeMap::new(),
            exact_path_handoff: true,
        }
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct QuickLambdaIssue {
    pub code: String,
    pub role: QuickLambdaRole,
    pub message: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct InputCandidate {
    pub source_id: String,
    pub source_path: String,
    pub unit: Option<String>,
    pub clock_id: String,
    pub sample_count: usize,
    pub source_metadata_json_exact: String,
    pub package_declaration: Option<ChannelDeclaration>,
    pub package_a2l_source: Option<super::a2l::A2lSource>,
}
#[derive(Debug, Clone, Serialize)]
pub struct InputBinding {
    pub role: QuickLambdaRole,
    pub source_kind: String,
    pub source_id: Option<String>,
    pub status: String,
    pub required_input_unit: String,
    pub required_package_unit: String,
    pub unit: Option<String>,
    pub package_path: String,
    pub package_unit: Option<String>,
    pub package_declaration: Option<ChannelDeclaration>,
    pub package_a2l_measurement: Option<super::a2l::Measurement>,
    pub supported_source_paths: Vec<String>,
    pub source_path_json_exact: Option<String>,
    pub clock_id: Option<String>,
    pub sample_count: Option<usize>,
    pub source_metadata_json_exact: Option<String>,
    pub mode: String,
    pub evidence: Option<String>,
    pub candidates: Vec<InputCandidate>,
    pub issues: Vec<QuickLambdaIssue>,
}
#[derive(Debug, Clone, Serialize)]
pub struct QuickLambdaReview {
    pub contract: String,
    pub source_session_sha256: String,
    pub readiness_sha256: String,
    pub mapping_state: String,
    pub bindings: Vec<InputBinding>,
    pub unbound_capture_ids: Vec<String>,
    pub bound: usize,
    pub unresolved: usize,
    pub issues: Vec<QuickLambdaIssue>,
    pub scope: String,
    pub operator_confirmed: bool,
    pub calculation_enabled: bool,
    pub export_enabled: bool,
}
impl SourceStatusInputs {
    pub fn quick_lambda_inputs_with(
        &self,
        request: &QuickLambdaRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<QuickLambdaReview, String> {
        check(cancelled)?;
        let mut explicit = BTreeMap::new();
        let mut used = BTreeMap::new();
        for binding in &request.bindings {
            if binding.evidence.is_empty()
                || binding.evidence.len() > 65536
                || binding.evidence.contains('\0')
            {
                return Err(
                    "QUICK_LAMBDA_EVIDENCE: Explicit selections require bounded nonempty evidence."
                        .into(),
                );
            }
            if explicit.insert(binding.role, binding.clone()).is_some() {
                return Err(
                    "ANALYSIS_DUPLICATE: An input role was explicitly selected more than once."
                        .into(),
                );
            }
            if let Some(id) = &binding.source_id {
                if id.is_empty() || id.len() > 65536 || id.contains('\0') {
                    return Err(
                        "ANALYSIS_REFERENCE: Choose a bounded exact source identity.".into(),
                    );
                }
                if used
                    .insert((binding.role.capture_role(), id.clone()), binding.role)
                    .is_some()
                {
                    return Err(
                        "ANALYSIS_DUPLICATE: One source identity cannot fill multiple roles."
                            .into(),
                    );
                }
            }
        }
        for (role, path) in &request.package_paths {
            if !role.supported_paths().contains(&path.as_str()) {
                return Err("QUICK_LAMBDA_PACKAGE_PATH: This literal package path is not supported by this profile version.".into());
            }
        }
        let base = QuickLambdaRole::EngineEfficiencyTable;
        if !explicit.contains_key(&base)
            && self
                .summary()
                .tables
                .iter()
                .any(|t| t.name == base.supported_paths()[0] && t.status == "bound")
        {
            explicit.insert(
                base,
                QuickLambdaSelection {
                    role: base,
                    source_id: Some(base.supported_paths()[0].into()),
                    evidence: "Explicit native table identity for status inspection only.".into(),
                },
            );
        }
        let mut rows = vec![];
        let mut selected = BTreeSet::new();
        for role in QuickLambdaRole::ALL {
            check(cancelled)?;
            let mut path = request
                .package_paths
                .get(&role)
                .cloned()
                .unwrap_or_else(|| role.supported_paths()[0].into());
            let mut row = InputBinding {
                role,
                source_kind: if role.capture_role() {
                    "capture_channel"
                } else {
                    "tune_table"
                }
                .into(),
                source_id: None,
                status: "missing".into(),
                required_input_unit: role.input_unit().into(),
                required_package_unit: role.package_unit().into(),
                unit: None,
                package_path: path.clone(),
                package_unit: None,
                package_declaration: None,
                package_a2l_measurement: None,
                supported_source_paths: role
                    .supported_paths()
                    .iter()
                    .map(|s| (*s).into())
                    .collect(),
                source_path_json_exact: None,
                clock_id: None,
                sample_count: None,
                source_metadata_json_exact: None,
                mode: "unresolved".into(),
                evidence: None,
                candidates: vec![],
                issues: vec![],
            };
            if role.capture_role() {
                let mut candidate_bytes = 0_usize;
                for channel in self.capture().channels() {
                    check(cancelled)?;
                    let Some(source_path) = channel
                        .source_metadata
                        .get("source_path")
                        .and_then(|v| v.as_str())
                        .filter(|p| role.supported_paths().contains(p))
                    else {
                        continue;
                    };
                    let candidate = InputCandidate {
                        source_id: channel.id.clone(),
                        source_path: source_path.into(),
                        unit: channel.unit.clone(),
                        clock_id: channel.clock_id.clone(),
                        sample_count: channel.sample_count,
                        source_metadata_json_exact: channel.source_metadata.compact_json(),
                        package_declaration: self
                            .summary()
                            .package_channels
                            .iter()
                            .find(|d| d.id == source_path)
                            .cloned(),
                        package_a2l_source: self
                            .a2l_catalog()
                            .and_then(|c| c.measurement(source_path))
                            .map(|m| m.source.clone()),
                    };
                    candidate_bytes = candidate_bytes.saturating_add(
                        serde_json::to_vec(&candidate)
                            .map_err(|e| e.to_string())?
                            .len(),
                    );
                    if candidate_bytes > 4 * 1024 * 1024 {
                        return Err("QUICK_LAMBDA_RESPONSE_BOUND: Candidate declaration evidence exceeds 4 MiB; no partial review was published.".into());
                    }
                    row.candidates.push(candidate);
                }
                row.candidates.sort_by(|a, b| a.source_id.cmp(&b.source_id));
            }
            if let Some(binding) = explicit.get(&role) {
                row.mode = "existing-explicit".into();
                row.source_id = binding.source_id.clone();
                row.evidence = Some(binding.evidence.clone());
            } else if role.capture_role() && request.exact_path_handoff {
                match row.candidates.len() {
                    0 => add(
                        &mut row,
                        "QUICK_LAMBDA_CAPTURE_IDENTITY_MISSING",
                        "No recorded channel has a supported literal source_path for this role.",
                    ),
                    1 => {
                        let candidate = row.candidates[0].clone();
                        path = candidate.source_path.clone();
                        if request
                            .package_paths
                            .get(&role)
                            .is_some_and(|selected| selected != &path)
                        {
                            add(
                                &mut row,
                                "QUICK_LAMBDA_PACKAGE_PATH_SELECTION_CONFLICT",
                                "Explicit package identity differs from the recorded candidate; it was not replaced.",
                            );
                            path = request.package_paths[&role].clone();
                        } else if candidate.package_declaration.is_none()
                            && candidate.package_a2l_source.is_none()
                        {
                            add(
                                &mut row,
                                "QUICK_LAMBDA_PACKAGE_DECLARATION_MISSING",
                                "The source_path has no identically named published channel in the current package.",
                            );
                        } else if used
                            .get(&(true, candidate.source_id.clone()))
                            .is_some_and(|owner| *owner != role)
                        {
                            add(
                                &mut row,
                                "QUICK_LAMBDA_SOURCE_ALREADY_BOUND",
                                "The exact recorded ID is already explicitly bound to a different role.",
                            );
                        } else {
                            row.mode = "exact-source-path".into();
                            row.source_id = Some(candidate.source_id.clone());
                            row.evidence = Some(format!(
                                "Exact recorded ID {} source_path {} equals its current-package channel declaration. No unit conversion.",
                                candidate.source_id, candidate.source_path
                            ));
                            used.insert((true, candidate.source_id), role);
                        }
                    }
                    _ => add(
                        &mut row,
                        "QUICK_LAMBDA_CAPTURE_IDENTITY_AMBIGUOUS",
                        "Multiple recorded channels have supported source paths; no name or unit winner was selected.",
                    ),
                }
            } else {
                row.mode = if role.capture_role() {
                    "no-explicit-selection"
                } else {
                    "no-existing-table-binding"
                }
                .into();
            }
            row.package_path = path;
            let package_found = if role.capture_role() {
                row.package_declaration = self
                    .summary()
                    .package_channels
                    .iter()
                    .find(|d| d.id == row.package_path)
                    .cloned();
                row.package_unit = row
                    .package_declaration
                    .as_ref()
                    .and_then(|d| d.unit.clone());
                row.package_a2l_measurement = self
                    .a2l_catalog()
                    .and_then(|c| c.measurement(&row.package_path))
                    .cloned();
                if let Some(measurement) = &row.package_a2l_measurement {
                    row.package_unit = measurement.unit.clone();
                }
                row.package_declaration.is_some() || row.package_a2l_measurement.is_some()
            } else {
                let item = self
                    .summary()
                    .tables
                    .iter()
                    .find(|t| t.name == row.package_path);
                row.package_unit = item.and_then(|t| t.package_unit.clone());
                item.is_some_and(|t| t.package_value_type.is_some())
            };
            if !package_found {
                add(
                    &mut row,
                    "MISSING_PACKAGE_INPUT",
                    "Required typed package identity is not published by this native catalog.",
                );
            } else if row.package_unit.is_none() {
                add(
                    &mut row,
                    "UNKNOWN_PACKAGE_UNIT",
                    "Package unit is unknown, not dimensionless.",
                );
            } else if row.package_unit.as_deref() != Some(role.package_unit()) {
                add(
                    &mut row,
                    "PACKAGE_UNIT_MISMATCH",
                    "Package unit does not literally match this requirement.",
                );
            }
            if let Some(id) = row.source_id.clone() {
                if role.capture_role() {
                    let channel=self.capture().channels().iter().find(|c|c.id==id).ok_or("ANALYSIS_REFERENCE: Selected identity is absent; choose explicit missing input instead")?;
                    row.unit = channel.unit.clone();
                    row.clock_id = Some(channel.clock_id.clone());
                    row.sample_count = Some(channel.sample_count);
                    row.source_metadata_json_exact = Some(channel.source_metadata.compact_json());
                    row.source_path_json_exact = channel
                        .source_metadata
                        .get("source_path")
                        .map(|v| v.compact_json());
                    match channel.source_metadata.get("source_path") {
                        None => add(
                            &mut row,
                            "QUICK_LAMBDA_SOURCE_PATH_MISSING",
                            "Selected channel has no source_path; its display name is not evidence.",
                        ),
                        Some(path)
                            if !path
                                .as_str()
                                .is_some_and(|p| role.supported_paths().contains(&p)) =>
                        {
                            add(
                                &mut row,
                                "QUICK_LAMBDA_SOURCE_PATH_MISMATCH",
                                "Selected source_path does not literally match this role's supported identities.",
                            )
                        }
                        _ => {}
                    }
                    selected.insert(id);
                } else {
                    let table=self.summary().tables.iter().find(|t|t.name==id&&t.status=="bound").ok_or("ANALYSIS_REFERENCE: Selected native table identity is not published as bound")?;
                    row.unit = table.unit.clone();
                    if table.name != row.package_path {
                        add(
                            &mut row,
                            "PACKAGE_REFERENCE_MISMATCH",
                            "Selected tune table is linked to a different static package item.",
                        );
                    }
                }
                if row.unit.is_none() {
                    add(
                        &mut row,
                        "UNKNOWN_INPUT_UNIT",
                        "Selected input unit is unknown, not dimensionless.",
                    );
                } else if row.unit.as_deref() != Some(role.input_unit()) {
                    add(
                        &mut row,
                        "INPUT_UNIT_MISMATCH",
                        "Selected input unit does not literally match this requirement.",
                    );
                }
            } else {
                add(
                    &mut row,
                    "MISSING_INPUT",
                    "No exact source identity has been selected.",
                );
            }
            row.status = if row.source_id.is_some() {
                if row.issues.is_empty() {
                    "bound"
                } else {
                    "unresolved"
                }
            } else if row.issues.iter().any(|i| {
                i.code.starts_with("QUICK_LAMBDA_")
                    && i.code != "QUICK_LAMBDA_CAPTURE_IDENTITY_MISSING"
            }) {
                "unresolved"
            } else {
                "missing"
            }
            .into();
            bounded(&row)?;
            rows.push(row);
        }
        let bound = rows.iter().filter(|r| r.status == "bound").count();
        let issues = rows.iter().flat_map(|r| r.issues.iter().cloned()).collect();
        let mut review=QuickLambdaReview{contract:"ecuworkbench.m1-quick-lambda-input-review/v1".into(),source_session_sha256:self.summary().session_sha256.clone(),readiness_sha256:String::new(),mapping_state:if bound==5{"complete"}else{"incomplete"}.into(),bindings:rows,unbound_capture_ids:self.capture().channels().iter().filter(|c|!selected.contains(&c.id)).map(|c|c.id.clone()).collect(),bound,unresolved:5-bound,issues,scope:"Input bindings only. Sample validity, value ranges, derivation authority, cross-clock association and native table axis/slice selection are not evaluated. No capture/package authentication is inferred.".into(),operator_confirmed:false,calculation_enabled:false,export_enabled:false};
        bounded(&review)?;
        review.readiness_sha256 =
            crate::offline_file::hash(&serde_json::to_vec(&review).map_err(|e| e.to_string())?);
        bounded(&review)?;
        check(cancelled)?;
        Ok(review)
    }
}
fn add(row: &mut InputBinding, code: &str, message: &str) {
    row.issues.push(QuickLambdaIssue {
        code: code.into(),
        role: row.role,
        message: message.into(),
    });
}
fn check(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("QUICK_LAMBDA_CANCELLED: Input review cancelled before publication.".into())
    } else {
        Ok(())
    }
}
fn bounded(value: &impl Serialize) -> Result<(), String> {
    if serde_json::to_vec(value).map_err(|e| e.to_string())?.len() > 4 * 1024 * 1024 {
        Err("QUICK_LAMBDA_RESPONSE_BOUND: Input evidence exceeds4MiB; no partial review was published.".into())
    } else {
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_source_paths_can_handoff_five_inputs_without_unit_conversion_or_tuning_authority() {
        let f = crate::source_status::inputs::fixture::sources();
        let session = SourceStatusInputs::from_bytes_with(
            &f.archive,
            &f.tune,
            &f.capture,
            &f.system,
            &|| false,
        )
        .unwrap();
        let review = session
            .quick_lambda_inputs_with(&QuickLambdaRequest::default(), &|| false)
            .unwrap();
        assert_eq!(review.bound, 5);
        assert_eq!(review.mapping_state, "complete");
        assert!(
            !review.operator_confirmed && !review.calculation_enabled && !review.export_enabled
        );
        let speed = review
            .bindings
            .iter()
            .find(|b| b.role == QuickLambdaRole::EngineSpeed)
            .unwrap();
        assert_eq!(speed.unit.as_deref(), Some("rpm"));
        assert_eq!(speed.package_unit.as_deref(), Some("deg/s"));
        assert_eq!(speed.mode, "exact-source-path");
        assert_eq!(speed.source_id.as_deref(), Some("speed"));
        assert_eq!(
            review.source_session_sha256,
            session.summary().session_sha256
        );
    }
    fn loaded(capture: Vec<u8>) -> SourceStatusInputs {
        let f = crate::source_status::inputs::fixture::sources();
        SourceStatusInputs::from_bytes_with(&f.archive, &f.tune, &capture, &f.system, &|| false)
            .unwrap()
    }
    #[test]
    fn explicit_missing_selection_wins_over_unique_handoff_and_names_never_select() {
        let session = loaded(crate::source_status::inputs::fixture::capture());
        let mut request = QuickLambdaRequest::default();
        request.bindings.push(QuickLambdaSelection {
            role: QuickLambdaRole::EngineSpeed,
            source_id: None,
            evidence: "Explicitly left missing".into(),
        });
        let review = session
            .quick_lambda_inputs_with(&request, &|| false)
            .unwrap();
        let speed = review
            .bindings
            .iter()
            .find(|r| r.role == QuickLambdaRole::EngineSpeed)
            .unwrap();
        assert_eq!(speed.source_id, None);
        assert_eq!(speed.mode, "existing-explicit");
        assert_eq!(speed.status, "missing");
        assert_eq!(speed.candidates.len(), 1);
        let capture = crate::source_status::inputs::fixture::capture_changed(|m| {
            m["channels"][0]
                .as_object_mut()
                .unwrap()
                .remove("source_path");
            m["channels"][0]["name"] = serde_json::json!("Engine.Speed.Reference.Engine Speed");
        });
        let session = loaded(capture);
        let review = session
            .quick_lambda_inputs_with(&QuickLambdaRequest::default(), &|| false)
            .unwrap();
        assert!(
            review
                .bindings
                .iter()
                .find(|r| r.role == QuickLambdaRole::EngineSpeed)
                .unwrap()
                .source_id
                .is_none()
        );
        let request = QuickLambdaRequest {
            exact_path_handoff: false,
            ..Default::default()
        };
        let review = session
            .quick_lambda_inputs_with(&request, &|| false)
            .unwrap();
        assert_eq!(review.bound, 1);
    }
    #[test]
    fn ambiguity_and_units_are_issues_and_do_not_choose_a_best_candidate() {
        let capture = crate::source_status::inputs::fixture::capture_changed(|m| {
            let mut duplicate = m["channels"][0].clone();
            duplicate["id"] = serde_json::json!("speed2");
            duplicate["unit"] = serde_json::Value::Null;
            m["channels"].as_array_mut().unwrap().push(duplicate);
        });
        let review = loaded(capture)
            .quick_lambda_inputs_with(&QuickLambdaRequest::default(), &|| false)
            .unwrap();
        let speed = review
            .bindings
            .iter()
            .find(|r| r.role == QuickLambdaRole::EngineSpeed)
            .unwrap();
        assert_eq!(speed.source_id, None);
        assert_eq!(speed.status, "unresolved");
        assert!(
            speed
                .issues
                .iter()
                .any(|i| i.code == "QUICK_LAMBDA_CAPTURE_IDENTITY_AMBIGUOUS")
        );
        for (unit, expected) in [
            (serde_json::Value::Null, "UNKNOWN_INPUT_UNIT"),
            (serde_json::json!(""), "INPUT_UNIT_MISMATCH"),
            (serde_json::json!("deg/s"), "INPUT_UNIT_MISMATCH"),
        ] {
            let capture = crate::source_status::inputs::fixture::capture_changed(|m| {
                m["channels"][0]["unit"] = unit;
            });
            let review = loaded(capture)
                .quick_lambda_inputs_with(&QuickLambdaRequest::default(), &|| false)
                .unwrap();
            let speed = review
                .bindings
                .iter()
                .find(|r| r.role == QuickLambdaRole::EngineSpeed)
                .unwrap();
            assert_eq!(speed.source_id.as_deref(), Some("speed"));
            assert_eq!(speed.status, "unresolved");
            assert!(speed.issues.iter().any(|i| i.code == expected));
        }
    }
    #[test]
    fn duplicate_unknown_and_unsupported_explicit_identities_fail_instead_of_guessing() {
        let session = loaded(crate::source_status::inputs::fixture::capture());
        let selection = QuickLambdaSelection {
            role: QuickLambdaRole::EngineSpeed,
            source_id: Some("speed".into()),
            evidence: "Explicit selection".into(),
        };
        let mut request = QuickLambdaRequest {
            bindings: vec![selection.clone(), selection.clone()],
            ..Default::default()
        };
        assert!(
            session
                .quick_lambda_inputs_with(&request, &|| false)
                .is_err()
        );
        let mut other = selection.clone();
        other.role = QuickLambdaRole::ManifoldPressure;
        request.bindings = vec![selection, other];
        assert!(
            session
                .quick_lambda_inputs_with(&request, &|| false)
                .is_err()
        );
        request.bindings = vec![QuickLambdaSelection {
            role: QuickLambdaRole::EngineSpeed,
            source_id: Some("absent".into()),
            evidence: "Absent original ID".into(),
        }];
        assert!(
            session
                .quick_lambda_inputs_with(&request, &|| false)
                .is_err()
        );
        request.bindings.clear();
        request
            .package_paths
            .insert(QuickLambdaRole::EngineSpeed, "Inferred.Engine.Speed".into());
        assert!(
            session
                .quick_lambda_inputs_with(&request, &|| false)
                .is_err()
        );
    }
    #[test]
    fn oversized_metadata_and_cancellation_do_not_replace_the_immutable_source_status() {
        let capture = crate::source_status::inputs::fixture::capture_changed(|m| {
            m["channels"][0]["source_evidence"] = serde_json::json!("x".repeat(3 * 1024 * 1024));
        });
        let session = loaded(capture);
        let identity = session.summary().session_sha256.clone();
        assert!(
            session
                .quick_lambda_inputs_with(&QuickLambdaRequest::default(), &|| true)
                .is_err()
        );
        let error = session
            .quick_lambda_inputs_with(&QuickLambdaRequest::default(), &|| false)
            .unwrap_err();
        assert!(error.starts_with("QUICK_LAMBDA_RESPONSE_BOUND"), "{error}");
        assert_eq!(session.summary().session_sha256, identity);
    }
}
