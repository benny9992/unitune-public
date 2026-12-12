//! Explicit recorded-observation diagnostics. No automatic sample pairing or age policy.
use super::{
    inputs::SourceStatusInputs,
    quick_lambda::{QuickLambdaIssue, QuickLambdaRequest, QuickLambdaReview, QuickLambdaRole},
    samples::{ObservationEvidence, evidence_from_ref},
    timing::{TimingProof, TimingTracker, prove},
};
use crate::log::piglog::{PiglogDocument, PiglogGridKind, PiglogObservationRef};
use serde::Serialize;
use std::collections::BTreeMap;
const RESPONSE_LIMIT: usize = 4 * 1024 * 1024;
const TIMING_LIMIT: usize = 1_000_000;
#[derive(Debug, Clone, Serialize)]
pub struct FreshnessSelection {
    pub anchor_role: QuickLambdaRole,
    pub anchor_index: String,
    pub candidate_role: QuickLambdaRole,
    pub candidate_index: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct FreshnessLimits {
    pub max_requests: usize,
    pub max_unique_observations: usize,
    pub max_timing_observations: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct FreshnessRole {
    pub role: QuickLambdaRole,
    pub source_id: Option<String>,
    pub binding_status: String,
    pub issues: Vec<QuickLambdaIssue>,
    pub unit: Option<String>,
    pub source_path_json_exact: Option<String>,
    pub sample_count: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct FreshnessCatalog {
    pub contract: String,
    pub source_session_sha256: String,
    pub handoff_readiness_sha256: String,
    pub capture_sha256: String,
    pub input_review: QuickLambdaReview,
    pub roles: Vec<FreshnessRole>,
    pub limits: FreshnessLimits,
    pub policy: String,
    pub calculation_enabled: bool,
    pub export_enabled: bool,
    pub operator_confirmed: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct ExactFraction {
    pub numerator: String,
    pub denominator: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct FreshnessEvaluation {
    pub selection: String,
    pub time_basis: String,
    pub association: String,
    pub continuity: String,
    pub timestamp_meaning: String,
    pub age_label: String,
    pub signed_delta: Option<ExactFraction>,
    pub age: Option<ExactFraction>,
    pub max_age: Option<ExactFraction>,
    pub age_limit_comparison: String,
    pub freshness: String,
    pub source_validity: String,
    pub canonical_numeric_state: String,
    pub raw_numeric_state: String,
    pub usable_input: String,
    pub recorded_segment_relationship: String,
    pub time_basis_evidence: Option<SharedOrigin>,
    pub reasons: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SharedOrigin {
    pub capture_sha256: String,
    pub common_origin_ns: String,
    pub tick_hz: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct FreshnessObservation {
    pub roles: Vec<QuickLambdaRole>,
    pub evidence: ObservationEvidence,
}
#[derive(Debug, Clone, Serialize)]
pub struct FreshnessTimingProof {
    pub channel_id: String,
    pub clock_id: String,
    pub channel_sample_count: usize,
    pub clock_sample_count: usize,
    pub proof_sha256: String,
    pub result: TimingProof,
}
#[derive(Debug, Clone, Serialize)]
pub struct ObservationWork {
    pub reference_reads: usize,
    pub timing_reads: usize,
    pub total_reads: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct FreshnessReview {
    pub contract: String,
    pub report_sha256: String,
    pub catalog: FreshnessCatalog,
    pub selection: FreshnessSelection,
    pub evaluation: FreshnessEvaluation,
    pub observations: Vec<FreshnessObservation>,
    pub timing_review_status: String,
    pub timing_planned_observations: usize,
    pub timing_proofs: Vec<FreshnessTimingProof>,
    pub observation_work: ObservationWork,
    pub scope: String,
    pub calculation_enabled: bool,
    pub export_enabled: bool,
    pub operator_confirmed: bool,
}
impl SourceStatusInputs {
    pub fn freshness_inputs_with(
        &self,
        request: &QuickLambdaRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<FreshnessCatalog, String> {
        check(cancelled)?;
        let input = self.quick_lambda_inputs_with(request, cancelled)?;
        let roles = input
            .bindings
            .iter()
            .filter(|b| b.role.capture_role())
            .map(|b| FreshnessRole {
                role: b.role,
                source_id: b.source_id.clone(),
                binding_status: b.status.clone(),
                issues: b.issues.clone(),
                unit: b.unit.clone(),
                source_path_json_exact: b.source_path_json_exact.clone(),
                sample_count: b.sample_count.map(|c| c.to_string()),
            })
            .collect();
        let result=FreshnessCatalog{contract:"ecuworkbench.m1-freshness-inputs/v1".into(),source_session_sha256:self.summary().session_sha256.clone(),handoff_readiness_sha256:input.readiness_sha256.clone(),capture_sha256:self.capture().source_hash().into(),input_review:input,roles,limits:FreshnessLimits{max_requests:1,max_unique_observations:2,max_timing_observations:TIMING_LIMIT},policy:"All role age limits are unset; explicit diagnostic references only. This metadata catalog reads no observations.".into(),calculation_enabled:false,export_enabled:false,operator_confirmed:false};
        bounded(&result)?;
        check(cancelled)?;
        Ok(result)
    }
    pub fn freshness_review_with(
        &self,
        request: &QuickLambdaRequest,
        selection: &FreshnessSelection,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<FreshnessReview, String> {
        check(cancelled)?;
        let catalog = self.freshness_inputs_with(request, cancelled)?;
        if !selection.anchor_role.capture_role() || !selection.candidate_role.capture_role() {
            return Err("FRESHNESS_STATUS_ROLE: Choose declared capture input roles.".into());
        }
        let capture = self.capture();
        let anchor = reference(
            capture,
            &catalog,
            selection.anchor_role,
            &selection.anchor_index,
        )?;
        let candidate = selection
            .candidate_index
            .as_deref()
            .map(|index| reference(capture, &catalog, selection.candidate_role, index))
            .transpose()?;
        // Plan complete timing work before reading even the explicit references.
        let different = candidate.is_some_and(|r| {
            capture.channels()[anchor.0].clock_id != capture.channels()[r.0].clock_id
        });
        let mut involved = vec![];
        if different {
            involved.push(anchor.0);
            involved.push(candidate.unwrap().0);
            involved.sort_unstable();
            involved.dedup();
        }
        let planned = timing_plan(capture, &involved, TIMING_LIMIT, cancelled)?;
        let mut references: BTreeMap<(usize, usize), Vec<QuickLambdaRole>> = BTreeMap::new();
        references
            .entry(anchor)
            .or_default()
            .push(selection.anchor_role);
        if let Some(reference) = candidate {
            let roles = references.entry(reference).or_default();
            if !roles.contains(&selection.candidate_role) {
                roles.push(selection.candidate_role);
            }
        }
        let mut observations = vec![];
        let mut observed = BTreeMap::new();
        let mut bytes = serde_json::to_vec(&catalog)
            .map_err(|e| e.to_string())?
            .len();
        for ((channel, index), roles) in &references {
            check(cancelled)?;
            let value = capture
                .observation_ref(*channel, *index)
                .ok_or("FRESHNESS_REFERENCE: Original selected observation missing")?;
            observed.insert((*channel, *index), value);
            let evidence = evidence_from_ref(capture, value)?;
            let row = FreshnessObservation {
                roles: roles.clone(),
                evidence,
            };
            bytes =
                bytes.saturating_add(serde_json::to_vec(&row).map_err(|e| e.to_string())?.len());
            if bytes > RESPONSE_LIMIT {
                return Err("FRESHNESS_RESPONSE_BOUND: Explicit observation evidence exceeds 4 MiB; no partial review was published.".into());
            }
            observations.push(row);
        }
        let mut proofs = vec![];
        let mut inspected = 0_usize;
        for channel in involved {
            check(cancelled)?;
            let meta = &capture.channels()[channel];
            let clock = capture
                .clocks()
                .iter()
                .find(|c| c.id == meta.clock_id)
                .unwrap();
            let result = prove(capture, channel, cancelled)?;
            inspected += result.checked_observations;
            let mut row = FreshnessTimingProof {
                channel_id: meta.id.clone(),
                clock_id: clock.id.clone(),
                channel_sample_count: meta.sample_count,
                clock_sample_count: clock.sample_count,
                proof_sha256: String::new(),
                result,
            };
            row.proof_sha256 = hash(&row)?;
            bytes =
                bytes.saturating_add(serde_json::to_vec(&row).map_err(|e| e.to_string())?.len());
            if bytes > RESPONSE_LIMIT {
                return Err("FRESHNESS_RESPONSE_BOUND: Retained timing evidence exceeds 4 MiB; no partial review was published.".into());
            }
            proofs.push(row);
        }
        let observed_anchor = *observed
            .get(&anchor)
            .ok_or("FRESHNESS_REFERENCE: Original anchor missing")?;
        let observed_candidate = candidate.and_then(|r| observed.get(&r).copied());
        let role_issues = catalog
            .roles
            .iter()
            .filter(|r| r.role == selection.candidate_role)
            .any(|r| !r.issues.is_empty() || r.binding_status != "bound");
        let evaluation = evaluate(
            capture,
            observed_anchor,
            observed_candidate,
            role_issues,
            &proofs,
        );
        let reads = references.len();
        let mut result=FreshnessReview{contract:"ecuworkbench.m1-explicit-freshness-review/v1".into(),report_sha256:String::new(),catalog,selection:selection.clone(),evaluation,observations,timing_review_status:if different{"complete"}else{"not-required"}.into(),timing_planned_observations:planned,timing_proofs:proofs,observation_work:ObservationWork{reference_reads:reads,timing_reads:inspected,total_reads:reads+inspected},scope:"Explicit recorded references only. A complete supported retained capture-origin proof permits exact capture-age diagnostics across clocks; it grants no pairing, holding, continuity, physical simultaneity, age threshold or tuning authority. Original transport capture is not reopened. Source validity and numeric state are independent.".into(),calculation_enabled:false,export_enabled:false,operator_confirmed:false};
        bounded(&result)?;
        result.report_sha256 = hash(&result)?;
        bounded(&result)?;
        check(cancelled)?;
        Ok(result)
    }
}
fn timing_plan(
    capture: &PiglogDocument,
    involved: &[usize],
    limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<usize, String> {
    let mut planned = 0_usize;
    for channel in involved {
        check(cancelled)?;
        let tracker = TimingTracker::new(capture, *channel, cancelled)?;
        if tracker.can_verify_origin() {
            planned = planned
                .checked_add(capture.channels()[*channel].sample_count)
                .ok_or("FRESHNESS_LIMIT: Timing work overflow")?;
        }
    }
    if planned > limit {
        Err(format!(
            "FRESHNESS_LIMIT: Complete retained timing scan exceeds {limit} observations; no observations inspected."
        ))
    } else {
        Ok(planned)
    }
}
fn check(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("FRESHNESS_CANCELLED: Explicit observation review cancelled before publication.".into())
    } else {
        Ok(())
    }
}
fn hash(value: &impl Serialize) -> Result<String, String> {
    Ok(crate::offline_file::hash(
        &serde_json::to_vec(value).map_err(|e| e.to_string())?,
    ))
}
fn bounded(value: &impl Serialize) -> Result<(), String> {
    if serde_json::to_vec(value).map_err(|e| e.to_string())?.len() > RESPONSE_LIMIT {
        Err("FRESHNESS_RESPONSE_BOUND: Complete diagnostic report exceeds 4 MiB; no partial review was published.".into())
    } else {
        Ok(())
    }
}
fn reference(
    capture: &PiglogDocument,
    catalog: &FreshnessCatalog,
    role: QuickLambdaRole,
    index: &str,
) -> Result<(usize, usize), String> {
    if index.is_empty() || index.len() > 20 || !index.bytes().all(|b| b.is_ascii_digit()) {
        return Err("FRESHNESS_STATUS_INDEX: Use an explicit nonnegative integer index as ASCII decimal text of 1 to 20 digits.".into());
    }
    let source=catalog.roles.iter().find(|r|r.role==role).and_then(|r|r.source_id.as_ref()).ok_or("FRESHNESS_STATUS_OBSERVATION: This role has no selected channel; review its input binding issues")?;
    let channel = capture
        .channels()
        .iter()
        .position(|c| &c.id == source)
        .ok_or("FRESHNESS_REFERENCE: Selected immutable channel missing")?;
    let value = index
        .parse::<u64>()
        .ok()
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v < capture.channels()[channel].sample_count)
        .ok_or("FRESHNESS_STATUS_INDEX: Index is outside this channel's recorded observations")?;
    Ok((channel, value))
}
fn fraction(delta: i128, hz: u128) -> ExactFraction {
    let mut a = delta.unsigned_abs();
    let mut b = hz;
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    let divisor = a.max(1);
    let magnitude = delta.unsigned_abs() / divisor;
    ExactFraction {
        numerator: if delta < 0 {
            format!("-{magnitude}")
        } else {
            magnitude.to_string()
        },
        denominator: (hz / divisor).to_string(),
    }
}
fn evaluate(
    capture: &PiglogDocument,
    anchor: PiglogObservationRef<'_>,
    candidate: Option<PiglogObservationRef<'_>>,
    issues: bool,
    proofs: &[FreshnessTimingProof],
) -> FreshnessEvaluation {
    let mut row = FreshnessEvaluation {
        selection: if candidate.is_none() {
            "no-observation"
        } else {
            "unresolved-association"
        }
        .into(),
        time_basis: "unresolved".into(),
        association: "unresolved".into(),
        continuity: "unresolved".into(),
        timestamp_meaning: "unestablished".into(),
        age_label: "Recorded-time age".into(),
        signed_delta: None,
        age: None,
        max_age: None,
        age_limit_comparison: if candidate.is_none() {
            "not-applicable"
        } else {
            "age-unresolved"
        }
        .into(),
        freshness: if candidate.is_none() {
            "not-applicable"
        } else {
            "age-unresolved"
        }
        .into(),
        source_validity: candidate
            .map_or("unavailable", |v| {
                if v.valid() {
                    "source-valid"
                } else {
                    "source-invalid"
                }
            })
            .into(),
        canonical_numeric_state: candidate
            .map_or("unavailable", |v| {
                if v.finite() { "finite" } else { "non-finite" }
            })
            .into(),
        raw_numeric_state: candidate
            .map_or("unavailable", |v| {
                if v.raw_value.finite() {
                    "finite"
                } else {
                    "non-finite"
                }
            })
            .into(),
        usable_input: "not-assessed".into(),
        recorded_segment_relationship: "not-established".into(),
        time_basis_evidence: None,
        reasons: vec![],
    };
    if issues {
        row.reasons.push("unresolved-role-binding".into());
    }
    let Some(candidate) = candidate else {
        row.reasons.push("no-candidate-supplied".into());
        return row;
    };
    let different = anchor.clock_id != candidate.clock_id;
    if different {
        row.reasons
            .push("different-recorded-clocks-without-trusted-proof".into());
        let left = proofs
            .iter()
            .find(|p| p.channel_id == anchor.channel_id)
            .map(|p| &p.result);
        let right = proofs
            .iter()
            .find(|p| p.channel_id == candidate.channel_id)
            .map(|p| &p.result);
        let (Some(left), Some(right)) = (left, right) else {
            row.reasons
                .push("m1-retained-origin-proof-not-established".into());
            return row;
        };
        if left.status != "verified" || right.status != "verified" {
            row.reasons
                .push("m1-retained-origin-proof-not-established".into());
            return row;
        }
        if left.capture_sha256 != right.capture_sha256
            || left.common_origin_ns != right.common_origin_ns
            || left.tick_hz != right.tick_hz
        {
            row.reasons
                .push("different-retained-capture-origins".into());
            return row;
        }
        let (Some(sha), Some(origin), Some(hz)) =
            (&left.capture_sha256, &left.common_origin_ns, &left.tick_hz)
        else {
            return row;
        };
        // Verified origin contracts require a common 1 GHz integer grid.
        if anchor.tick_hz != candidate.tick_hz {
            return row;
        }
        row.reasons
            .retain(|r| r != "different-recorded-clocks-without-trusted-proof");
        row.reasons.extend([
            "common-retained-capture-origin-not-sample-pairing".into(),
            "cross-clock-continuity-not-established".into(),
        ]);
        row.time_basis = "shared-capture-timebase".into();
        row.timestamp_meaning = "capture-arrival".into();
        row.age_label = "Capture age".into();
        row.recorded_segment_relationship = "not-established-across-clocks".into();
        row.time_basis_evidence = Some(SharedOrigin {
            capture_sha256: sha.clone(),
            common_origin_ns: origin.clone(),
            tick_hz: hz.clone(),
        });
        if anchor.session_id.is_some()
            && candidate.session_id.is_some()
            && anchor.session_id != candidate.session_id
        {
            row.reasons
                .push("different-recorded-session-declarations".into());
        }
    } else {
        row.time_basis = "same-recorded-clock".into();
        row.recorded_segment_relationship = if anchor.segment_index == candidate.segment_index {
            "same-recorded-segment"
        } else {
            "different-recorded-segments"
        }
        .into();
        if anchor.segment_index != candidate.segment_index {
            row.continuity = "boundary".into();
            row.reasons.push("different-recorded-segments".into());
        }
    }
    let delta = i128::from(anchor.tick) - i128::from(candidate.tick);
    row.signed_delta = Some(fraction(delta, anchor.tick_hz));
    if delta < 0 {
        row.selection = "future-candidate".into();
        row.age_limit_comparison = "not-applicable".into();
        row.freshness = "not-applicable".into();
        row.reasons
            .push("candidate-after-anchor-no-backfill".into());
        return row;
    }
    row.age = Some(fraction(delta, anchor.tick_hz));
    row.age_limit_comparison = "policy-unset".into();
    row.selection = if delta == 0 {
        "exact-coordinate"
    } else {
        "held-candidate"
    }
    .into();
    if different {
        row.freshness = "use-unresolved".into();
        return row;
    }
    if delta == 0 {
        row.association = "same-recorded-coordinate".into();
        row.continuity = "established".into();
        row.freshness = if issues {
            "use-unresolved"
        } else {
            "policy-unset"
        }
        .into();
        row.reasons
            .push("identical-recorded-clock-and-index-no-held-interval".into());
    } else {
        row.freshness = "use-unresolved".into();
        row.reasons
            .push("held-association-and-continuity-not-authorized".into());
        let count = capture
            .channels()
            .iter()
            .find(|c| c.id == candidate.channel_id)
            .unwrap()
            .sample_count;
        if candidate.index + 1 < count {
            row.reasons
                .push("newer-recorded-observation-not-selected".into());
        }
        if anchor.index >= count {
            row.reasons
                .push("anchor-beyond-channel-recorded-prefix".into());
        }
        if capture
            .clocks()
            .iter()
            .find(|c| c.id == anchor.clock_id)
            .unwrap()
            .kind
            != PiglogGridKind::Dense
        {
            row.reasons
                .push("sparse-tick-spacing-does-not-prove-gap-or-continuity".into());
        }
    }
    row
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_status::inputs::fixture;
    use serde_json::json;
    fn status(capture: &[u8]) -> SourceStatusInputs {
        let f = fixture::sources();
        SourceStatusInputs::from_bytes_with(&f.archive, &f.tune, capture, &f.system, &|| false)
            .unwrap()
    }
    fn selection(anchor: &str, candidate: Option<&str>) -> FreshnessSelection {
        FreshnessSelection {
            anchor_role: QuickLambdaRole::EngineSpeed,
            anchor_index: anchor.into(),
            candidate_role: QuickLambdaRole::ManifoldPressure,
            candidate_index: candidate.map(str::to_owned),
        }
    }
    #[test]
    fn missing_future_invalid_and_duplicate_references_are_explicit_and_indices_never_guess() {
        let status = status(&fixture::capture());
        let none = status
            .freshness_review_with(&Default::default(), &selection("0", None), &|| false)
            .unwrap();
        assert_eq!(none.evaluation.selection, "no-observation");
        assert!(none.evaluation.age.is_none());
        assert_eq!(none.observation_work.reference_reads, 1);
        let future = status
            .freshness_review_with(&Default::default(), &selection("0", Some("1")), &|| false)
            .unwrap();
        assert_eq!(future.evaluation.selection, "future-candidate");
        assert!(future.evaluation.age.is_none());
        assert_eq!(future.evaluation.signed_delta.unwrap().numerator, "-1");
        assert!(
            future
                .evaluation
                .reasons
                .iter()
                .any(|s| s == "candidate-after-anchor-no-backfill")
        );
        let mut same = selection("0001", Some("1"));
        same.candidate_role = QuickLambdaRole::EngineSpeed;
        let report = status
            .freshness_review_with(&Default::default(), &same, &|| false)
            .unwrap();
        assert_eq!(report.observations.len(), 1);
        assert_eq!(report.observation_work.reference_reads, 1);
        for bad in [
            "",
            "-1",
            "+0",
            " 0",
            "0.0",
            "２",
            "18446744073709551616",
            "000000000000000000000",
            "2",
        ] {
            assert!(
                status
                    .freshness_review_with(&Default::default(), &selection(bad, None), &|| false)
                    .unwrap_err()
                    .starts_with("FRESHNESS_STATUS_INDEX"),
                "{bad}"
            );
        }
        let mut invalid = selection("0", None);
        invalid.candidate_role = QuickLambdaRole::EngineEfficiencyTable;
        assert!(
            status
                .freshness_review_with(&Default::default(), &invalid, &|| false)
                .unwrap_err()
                .starts_with("FRESHNESS_STATUS_ROLE")
        );
        assert!(
            status
                .freshness_inputs_with(&Default::default(), &|| true)
                .unwrap_err()
                .contains("CANCELLED")
        );
        assert_eq!(
            fraction(-i128::from(u64::MAX), 1_u128 << 64).numerator,
            "-18446744073709551615"
        );
        assert_eq!(
            fraction(-i128::from(u64::MAX), 1_u128 << 64).denominator,
            "18446744073709551616"
        );
        assert_eq!(fraction(0, 1_u128 << 64).denominator, "1");
    }
    fn second_clock(
        original: &[u8],
        change: impl FnOnce(&mut serde_json::Value, &mut Vec<(String, Vec<u8>)>),
    ) -> Vec<u8> {
        fixture::capture_bytes_changed_blocks(original, |manifest, blocks| {
            let mut clock = manifest["clocks"][0].clone();
            clock["id"] = json!("other");
            manifest["clocks"].as_array_mut().unwrap().push(clock);
            manifest["channels"][1]["clock_id"] = json!("other");
            change(manifest, blocks);
        })
    }
    #[test]
    fn cross_clock_age_requires_complete_current_origin_proofs_and_does_not_establish_continuity() {
        let unknown = second_clock(&fixture::capture(), |_, _| {});
        let report = status(&unknown)
            .freshness_review_with(&Default::default(), &selection("1", Some("0")), &|| false)
            .unwrap();
        assert_eq!(report.evaluation.selection, "unresolved-association");
        assert!(report.evaluation.age.is_none());
        assert_eq!(report.observation_work.timing_reads, 0);
        let retained = second_clock(&fixture::xcp_capture(), |_, _| {});
        let status = status(&retained);
        let report = status
            .freshness_review_with(&Default::default(), &selection("1", Some("0")), &|| false)
            .unwrap();
        assert_eq!(report.evaluation.time_basis, "shared-capture-timebase");
        assert_eq!(report.evaluation.age_label, "Capture age");
        assert_eq!(report.evaluation.age.as_ref().unwrap().numerator, "1");
        assert_eq!(
            report.evaluation.age.as_ref().unwrap().denominator,
            "50000000"
        );
        assert_eq!(report.evaluation.continuity, "unresolved");
        assert_eq!(report.evaluation.association, "unresolved");
        assert_eq!(report.evaluation.freshness, "use-unresolved");
        assert_eq!(report.observation_work.reference_reads, 2);
        assert_eq!(report.observation_work.timing_reads, 4);
        assert_eq!(report.timing_proofs.len(), 2);
        assert_eq!(
            report
                .evaluation
                .time_basis_evidence
                .unwrap()
                .common_origin_ns,
            "9007199254740993"
        );
        assert!(
            timing_plan(status.capture(), &[0, 1], 3, &|| false)
                .unwrap_err()
                .starts_with("FRESHNESS_LIMIT")
        );
        assert_eq!(
            timing_plan(status.capture(), &[0, 1], 4, &|| false).unwrap(),
            4
        );
        let contradictory = second_clock(&fixture::xcp_capture(), |manifest, blocks| {
            manifest["clocks"][1]["source_timing"]["capture_timestamp"]["block"] =
                json!("contradiction");
            blocks.push((
                "contradiction".into(),
                [9007199254740993_u64, 9007199254741014]
                    .into_iter()
                    .flat_map(u64::to_le_bytes)
                    .collect(),
            ));
        });
        let f = fixture::sources();
        let error = SourceStatusInputs::from_bytes_with(
            &f.archive,
            &f.tune,
            &contradictory,
            &f.system,
            &|| false,
        )
        .err()
        .unwrap();
        assert!(error.contains("Capture timestamp contradicts retained relative tick"));
        let foreign = second_clock(&fixture::xcp_capture(), |manifest, blocks| {
            manifest["clocks"][1]["source_timing"]["common_origin_capture_timestamp_nanoseconds"] =
                json!("9007199254741003");
            manifest["clocks"][1]["source_timing"]["capture_timestamp"]["block"] =
                json!("foreign-origin");
            blocks.push((
                "foreign-origin".into(),
                [9007199254741003_u64, 9007199254741023]
                    .into_iter()
                    .flat_map(u64::to_le_bytes)
                    .collect(),
            ));
        });
        let report = self::status(&foreign)
            .freshness_review_with(&Default::default(), &selection("1", Some("0")), &|| false)
            .unwrap();
        assert!(report.evaluation.age.is_none());
        assert!(
            report
                .evaluation
                .reasons
                .iter()
                .any(|r| r == "different-retained-capture-origins")
        );
        assert!(
            bounded(&"S".repeat(RESPONSE_LIMIT))
                .unwrap_err()
                .starts_with("FRESHNESS_RESPONSE_BOUND")
        );
    }
    #[test]
    fn explicit_same_clock_age_is_exact_and_never_authorizes_held_or_invalid_input() {
        let status = status(&fixture::capture());
        let catalog = status
            .freshness_inputs_with(&Default::default(), &|| false)
            .unwrap();
        assert_eq!(catalog.roles.len(), 4);
        assert_eq!(catalog.roles[0].sample_count.as_deref(), Some("2"));
        assert!(
            !catalog.calculation_enabled && !catalog.export_enabled && !catalog.operator_confirmed
        );
        let report = status
            .freshness_review_with(&Default::default(), &selection("1", Some("0")), &|| false)
            .unwrap();
        assert_eq!(report.evaluation.selection, "held-candidate");
        assert_eq!(report.evaluation.time_basis, "same-recorded-clock");
        assert_eq!(report.evaluation.age.as_ref().unwrap().numerator, "1");
        assert_eq!(report.evaluation.age.as_ref().unwrap().denominator, "1000");
        assert_eq!(report.evaluation.age_limit_comparison, "policy-unset");
        assert_eq!(report.evaluation.freshness, "use-unresolved");
        assert_eq!(report.evaluation.usable_input, "not-assessed");
        assert_eq!(report.observation_work.reference_reads, 2);
        assert_eq!(report.observation_work.timing_reads, 0);
        let exact = status
            .freshness_review_with(&Default::default(), &selection("1", Some("1")), &|| false)
            .unwrap();
        assert_eq!(exact.evaluation.selection, "exact-coordinate");
        assert_eq!(exact.evaluation.source_validity, "source-invalid");
        assert_eq!(exact.evaluation.freshness, "policy-unset");
        assert_eq!(exact.evaluation.usable_input, "not-assessed");
    }
}
