//! Bounded complete selected-channel evidence. No alignment or tuning policy.
pub use super::timing::{PacketTimingProof, TimingColumn, TimingProof};
use super::timing::{TimingTracker, rate_equal};
use super::{
    inputs::SourceStatusInputs,
    quick_lambda::{QuickLambdaIssue, QuickLambdaRequest, QuickLambdaReview, QuickLambdaRole},
};
use crate::log::piglog::{
    PiglogDocument, PiglogGridKind, PiglogLocator, PiglogLocatorRef, PiglogNumber,
    PiglogObservationRef,
};
use serde::Serialize;
use std::collections::BTreeMap;
#[derive(Debug, Clone, Serialize)]
pub struct SampleReviewLimits {
    pub max_observations: usize,
    pub max_examples: usize,
}
impl Default for SampleReviewLimits {
    fn default() -> Self {
        Self {
            max_observations: 1_000_000,
            max_examples: 8,
        }
    }
}
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ObservationNumber {
    Unsigned {
        exact: String,
    },
    Signed {
        exact: String,
    },
    F32 {
        bits_hex: String,
        literal: String,
        numeric_kind: String,
        value: Option<f64>,
        negative_zero: bool,
    },
}
#[derive(Debug, Clone, Serialize)]
pub struct LocatorEvidence {
    pub block_id: String,
    pub byte_offset: usize,
    pub byte_length: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct TimingWord {
    pub value_exact: String,
    pub locator: LocatorEvidence,
}
#[derive(Debug, Clone, Serialize)]
pub struct ObservationEvidence {
    pub channel_id: String,
    pub clock_id: String,
    pub index: usize,
    pub tick: String,
    pub tick_hz: String,
    pub segment_index: usize,
    pub session_id: Option<String>,
    pub native_rate_hz_literal: Option<String>,
    pub validity_byte: u8,
    pub valid_flag: bool,
    pub canonical_finite: bool,
    pub raw_finite: bool,
    pub canonical_value: ObservationNumber,
    pub raw_value: ObservationNumber,
    pub raw_locator: LocatorEvidence,
    pub canonical_locator: LocatorEvidence,
    pub validity_locator: LocatorEvidence,
    pub tick_locator: Option<LocatorEvidence>,
    pub timing: BTreeMap<String, TimingWord>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Examples<T> {
    pub total: usize,
    pub omitted: usize,
    pub items: Vec<T>,
}
#[derive(Debug, Clone, Default, Serialize)]
pub struct SampleCounts {
    pub observations: usize,
    pub valid_flag: usize,
    pub other_validity_flag: usize,
    pub canonical_finite: usize,
    pub canonical_non_finite: usize,
    pub raw_finite: usize,
    pub raw_non_finite: usize,
    pub valid_and_canonical_finite: usize,
    pub valid_and_both_finite: usize,
    pub unknown_session_observations: usize,
    pub unknown_native_rate_observations: usize,
    pub validity_bytes: BTreeMap<u8, usize>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SampleIssue {
    pub code: String,
    pub role: Option<QuickLambdaRole>,
    pub message: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct SampleScan {
    pub status: String,
    pub reason: Option<String>,
    pub required_observations: usize,
    pub inspected_observations: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct IndexRange {
    pub start: usize,
    pub stop: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct ClockEvidence {
    pub id: String,
    pub grid_kind: String,
    pub tick_hz: String,
    pub grid_count: String,
    pub origin: Option<String>,
    pub clock_sample_count: usize,
    pub channel_sample_count: usize,
    pub absent_trailing_clock_observations: usize,
    pub absent_trailing_index_range: Option<IndexRange>,
}
#[derive(Debug, Clone, Serialize)]
pub struct IntervalStats {
    pub count: usize,
    pub minimum_ticks: Option<String>,
    pub maximum_ticks: Option<String>,
    pub varies: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct IntervalReference {
    pub clock_id: String,
    pub from_index: usize,
    pub to_index: usize,
    pub from_tick: String,
    pub to_tick: String,
    pub delta_ticks: String,
    pub tick_hz: String,
    pub from_segment_index: usize,
    pub to_segment_index: usize,
    pub crosses_segment_boundary: bool,
    pub from_session_id: Option<String>,
    pub to_session_id: Option<String>,
    pub from_native_rate_hz_literal: Option<String>,
    pub to_native_rate_hz_literal: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SegmentReference {
    pub segment_index: usize,
    pub clock_start: usize,
    pub clock_stop: usize,
    pub channel_start: usize,
    pub channel_stop: usize,
    pub native_rate_hz_literal: Option<String>,
    pub session_id: Option<String>,
    pub evidence_json_exact: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct ProblemReference {
    pub observation: ObservationEvidence,
    pub reasons: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SampleIntervals {
    pub all: IntervalStats,
    pub within_segments: IntervalStats,
    pub across_segment_boundaries: IntervalStats,
    pub examples: Examples<IntervalReference>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SampleEvidence {
    pub counts: SampleCounts,
    pub capture_timing: TimingProof,
    pub first_tick: Option<String>,
    pub last_tick: Option<String>,
    pub intervals: SampleIntervals,
    pub segments: Examples<SegmentReference>,
    pub segment_boundaries: Examples<IntervalReference>,
    pub native_rate_declaration_changes: usize,
    pub session_identity_declaration_changes: usize,
    pub observation_examples: Examples<ObservationEvidence>,
    pub problem_examples: Examples<ProblemReference>,
    pub missing_measurements_between_observations: Option<usize>,
    pub gap_detection: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct ChannelSampleReview {
    pub role: QuickLambdaRole,
    pub source_id: Option<String>,
    pub binding_status: String,
    pub binding_issues: Vec<QuickLambdaIssue>,
    pub assessment: String,
    pub clock: Option<ClockEvidence>,
    pub sample_evidence: Option<SampleEvidence>,
}
#[derive(Debug, Clone, Serialize)]
pub struct CoordinateMember {
    pub role: QuickLambdaRole,
    pub source_id: String,
    pub sample_count: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct CoordinateGroup {
    pub clock_id: String,
    pub tick_hz: String,
    pub members: Vec<CoordinateMember>,
    pub common_recorded_prefix: IndexRange,
}
#[derive(Debug, Clone, Serialize)]
pub struct CaptureTimebase {
    pub status: String,
    pub reason: Option<String>,
    pub capture_sha256: Option<String>,
    pub common_origin_ns: Option<String>,
    pub tick_hz: Option<String>,
    pub verified_roles: Vec<QuickLambdaRole>,
    pub scope: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct PacketMember {
    pub role: QuickLambdaRole,
    pub source_id: String,
    pub clock_id: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct PacketTimingGroup {
    pub capture_sha256: String,
    pub common_origin_ns: String,
    pub tick_hz: String,
    pub sample_count: usize,
    pub sequence_sha256: String,
    pub sequence_contract: String,
    pub members: Vec<PacketMember>,
    pub scope: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct CoordinateAssociation {
    pub status: String,
    pub groups: Vec<CoordinateGroup>,
    pub capture_timebase: CaptureTimebase,
    pub packet_timing_groups: Vec<PacketTimingGroup>,
    pub packet_timing_complete: bool,
    pub cross_clock_association: String,
    pub simultaneous_physical_measurement: String,
    pub joint_sample_acceptance: String,
    pub rule: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct SampleReview {
    pub contract: String,
    pub report_sha256: String,
    pub source_session_sha256: String,
    pub handoff_readiness_sha256: String,
    pub capture_sha256: String,
    pub limits: SampleReviewLimits,
    pub scan: SampleScan,
    pub input_review: QuickLambdaReview,
    pub channels: Vec<ChannelSampleReview>,
    pub coordinate_association: CoordinateAssociation,
    pub issues: Vec<SampleIssue>,
    pub operator_confirmed: bool,
    pub calculation_enabled: bool,
    pub export_enabled: bool,
    pub tuning_readiness: String,
    pub scope: String,
}
impl SourceStatusInputs {
    pub fn quick_lambda_samples_with(
        &self,
        request: &QuickLambdaRequest,
        limits: &SampleReviewLimits,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<SampleReview, String> {
        if !(1..=80_000_000).contains(&limits.max_observations) || limits.max_examples > 64 {
            return Err(
                "QUICK_LAMBDA_SAMPLE_LIMITS: Choose1to80000000 observations and0to64 examples."
                    .into(),
            );
        }
        check(cancelled)?;
        let input_review = self.quick_lambda_inputs_with(request, cancelled)?;
        let mut required = 0_usize;
        for binding in input_review
            .bindings
            .iter()
            .filter(|b| b.role.capture_role())
        {
            if let Some(id) = &binding.source_id {
                let channel = self
                    .capture()
                    .channels()
                    .iter()
                    .find(|c| &c.id == id)
                    .ok_or("SAMPLE_REFERENCE: Missing selected immutable channel")?;
                required = required
                    .checked_add(channel.sample_count)
                    .ok_or("SAMPLE_LIMIT: Observation work count overflow")?;
            }
        }
        let assessed = required > 0 && required <= limits.max_observations;
        let reason = if required == 0 {
            Some("no-selected-capture-inputs".into())
        } else if required > limits.max_observations {
            Some("observation-limit-exceeded".into())
        } else {
            None
        };
        let mut issues = input_review
            .issues
            .iter()
            .map(|i| SampleIssue {
                code: i.code.clone(),
                role: Some(i.role),
                message: i.message.clone(),
            })
            .collect::<Vec<_>>();
        if !assessed {
            issues.push(SampleIssue{code:if required==0{"QUICK_LAMBDA_SAMPLES_NOT_SELECTED"}else{"QUICK_LAMBDA_SAMPLE_SCAN_LIMIT"}.into(),role:None,message:"No observations were inspected; the complete selected scan was not within this explicit work request.".into()});
        }
        let mut budget = Budget(
            serde_json::to_vec(&input_review)
                .map_err(|e| e.to_string())?
                .len(),
        );
        let mut rows = vec![];
        for binding in input_review
            .bindings
            .iter()
            .filter(|b| b.role.capture_role())
        {
            check(cancelled)?;
            let mut row = ChannelSampleReview {
                role: binding.role,
                source_id: binding.source_id.clone(),
                binding_status: binding.status.clone(),
                binding_issues: binding.issues.clone(),
                assessment: "not-selected".into(),
                clock: None,
                sample_evidence: None,
            };
            if let Some(id) = &binding.source_id {
                let channel_index = self
                    .capture()
                    .channels()
                    .iter()
                    .position(|c| &c.id == id)
                    .ok_or("SAMPLE_REFERENCE: Missing immutable channel")?;
                let channel = &self.capture().channels()[channel_index];
                let clock = self
                    .capture()
                    .clocks()
                    .iter()
                    .find(|c| c.id == channel.clock_id)
                    .ok_or("SAMPLE_CLOCK: Missing immutable clock")?;
                let absent = clock.sample_count - channel.sample_count;
                row.clock = Some(ClockEvidence {
                    id: clock.id.clone(),
                    grid_kind: if clock.kind == PiglogGridKind::Dense {
                        "dense"
                    } else {
                        "sparse"
                    }
                    .into(),
                    tick_hz: clock.tick_hz.to_string(),
                    grid_count: clock.grid_count.to_string(),
                    origin: clock.origin.clone(),
                    clock_sample_count: clock.sample_count,
                    channel_sample_count: channel.sample_count,
                    absent_trailing_clock_observations: absent,
                    absent_trailing_index_range: (absent > 0).then_some(IndexRange {
                        start: channel.sample_count,
                        stop: clock.sample_count,
                    }),
                });
                row.assessment = if assessed { "complete" } else { "not-assessed" }.into();
                if assessed {
                    row.sample_evidence = Some(scan(
                        self.capture(),
                        channel_index,
                        limits,
                        &mut budget,
                        cancelled,
                    )?);
                }
            }
            rows.push(row);
        }
        let coordinates = coordinates(self.capture(), &input_review, &rows, assessed);
        if coordinates.status == "unresolved-cross-clock" {
            issues.push(SampleIssue{code:"QUICK_LAMBDA_CROSS_CLOCK_UNRESOLVED".into(),role:None,message:"Different recorded clocks lack complete supported shared-capture-origin evidence; channel names and sample counts are insufficient.".into()});
        }
        let mut result=SampleReview{contract:"ecuworkbench.m1-quick-lambda-sample-review/v1".into(),report_sha256:String::new(),source_session_sha256:self.summary().session_sha256.clone(),handoff_readiness_sha256:input_review.readiness_sha256.clone(),capture_sha256:self.capture().source_hash().into(),limits:limits.clone(),scan:SampleScan{status:if assessed{"complete"}else{"not-assessed"}.into(),reason,required_observations:required,inspected_observations:if assessed{required}else{0}},input_review,channels:rows,coordinate_association:coordinates,issues,operator_confirmed:false,calculation_enabled:false,export_enabled:false,tuning_readiness:"not-assessed".into(),scope:"Recorded validity, values and coordinates only. Original Piglog source hash is separate from retained transport provenance. No physical-value gates, sample joins, age policy, interpolation, resampling or correction math.".into()};
        bounded(&result)?;
        result.report_sha256 =
            crate::offline_file::hash(&serde_json::to_vec(&result).map_err(|e| e.to_string())?);
        bounded(&result)?;
        check(cancelled)?;
        Ok(result)
    }
}
fn check(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("SAMPLE_CANCELLED: Sample evidence review cancelled before publication.".into())
    } else {
        Ok(())
    }
}
fn bounded(value: &impl Serialize) -> Result<(), String> {
    if serde_json::to_vec(value).map_err(|e| e.to_string())?.len() > 4 * 1024 * 1024 {
        Err("SAMPLE_RESPONSE_BOUND: Sample evidence exceeds4MiB; reduce examples or metadata. No partial review was published.".into())
    } else {
        Ok(())
    }
}
struct Budget(usize);
impl Budget {
    fn add(&mut self, value: &impl Serialize) -> Result<(), String> {
        self.0 = self
            .0
            .saturating_add(serde_json::to_vec(value).map_err(|e| e.to_string())?.len());
        if self.0 > 4 * 1024 * 1024 {
            Err("SAMPLE_RESPONSE_BOUND: Sample examples exceed4MiB; no partial review was published.".into())
        } else {
            Ok(())
        }
    }
}
impl<T: Serialize> Examples<T> {
    fn empty() -> Self {
        Self {
            total: 0,
            omitted: 0,
            items: vec![],
        }
    }
    fn record(
        &mut self,
        limit: usize,
        budget: &mut Budget,
        build: impl FnOnce() -> Result<T, String>,
    ) -> Result<(), String> {
        self.total += 1;
        if self.items.len() < limit {
            let value = build()?;
            budget.add(&value)?;
            self.items.push(value);
        }
        self.omitted = self.total - self.items.len();
        Ok(())
    }
}
#[derive(Default)]
struct Intervals {
    count: usize,
    min: Option<u64>,
    max: Option<u64>,
}
impl Intervals {
    fn record(&mut self, value: u64) {
        self.count += 1;
        self.min = Some(self.min.map_or(value, |v| v.min(value)));
        self.max = Some(self.max.map_or(value, |v| v.max(value)));
    }
    fn result(self) -> IntervalStats {
        IntervalStats {
            count: self.count,
            minimum_ticks: self.min.map(|v| v.to_string()),
            maximum_ticks: self.max.map(|v| v.to_string()),
            varies: self.count > 1 && self.min != self.max,
        }
    }
}
pub(crate) fn number(value: PiglogNumber) -> ObservationNumber {
    match value {
        PiglogNumber::Unsigned(value) => ObservationNumber::Unsigned {
            exact: value.to_string(),
        },
        PiglogNumber::Signed(value) => ObservationNumber::Signed {
            exact: value.to_string(),
        },
        PiglogNumber::F32Bits(bits) => {
            let value = f32::from_bits(bits);
            ObservationNumber::F32 {
                bits_hex: format!("{bits:08x}"),
                literal: value.to_string(),
                numeric_kind: if value.is_finite() {
                    "finite"
                } else if value.is_nan() {
                    "nan"
                } else if value.is_sign_negative() {
                    "negative-infinity"
                } else {
                    "positive-infinity"
                }
                .into(),
                value: value.is_finite().then_some(f64::from(value)),
                negative_zero: bits == 0x80000000,
            }
        }
    }
}
fn locator(value: PiglogLocatorRef<'_>) -> LocatorEvidence {
    LocatorEvidence {
        block_id: value.block_id.into(),
        byte_offset: value.byte_offset,
        byte_length: value.byte_length,
    }
}
fn owned_locator(value: PiglogLocator) -> LocatorEvidence {
    LocatorEvidence {
        block_id: value.block_id,
        byte_offset: value.byte_offset,
        byte_length: value.byte_length,
    }
}
pub(crate) fn observation_evidence(
    capture: &PiglogDocument,
    channel: usize,
    index: usize,
) -> Result<ObservationEvidence, String> {
    let value = capture
        .observation_ref(channel, index)
        .ok_or("SAMPLE_REFERENCE: Original observation does not exist")?;
    evidence_from_ref(capture, value)
}
pub(crate) fn evidence_from_ref(
    capture: &PiglogDocument,
    value: PiglogObservationRef<'_>,
) -> Result<ObservationEvidence, String> {
    let index = value.index;
    let clock = capture
        .clocks()
        .iter()
        .position(|c| c.id == value.clock_id)
        .ok_or("SAMPLE_CLOCK: Missing original clock")?;
    let timing = capture
        .timing_at(clock, index)
        .ok_or("SAMPLE_TIMING: Missing original timing row")?
        .into_iter()
        .map(|(name, v)| {
            (
                name,
                TimingWord {
                    value_exact: v.value.to_string(),
                    locator: owned_locator(v.locator),
                },
            )
        })
        .collect();
    Ok(ObservationEvidence {
        channel_id: value.channel_id.into(),
        clock_id: value.clock_id.into(),
        index,
        tick: value.tick.to_string(),
        tick_hz: value.tick_hz.to_string(),
        segment_index: value.segment_index,
        session_id: value.session_id.map(str::to_owned),
        native_rate_hz_literal: value.native_rate.map(|r| r.literal.clone()),
        validity_byte: value.validity_byte,
        valid_flag: value.valid(),
        canonical_finite: value.finite(),
        raw_finite: value.raw_value.finite(),
        canonical_value: number(value.value),
        raw_value: number(value.raw_value),
        raw_locator: locator(value.raw_locator),
        canonical_locator: locator(value.canonical_locator),
        validity_locator: locator(value.validity_locator),
        tick_locator: value.tick_locator.map(locator),
        timing,
    })
}
fn interval(
    previous: PiglogObservationRef<'_>,
    current: PiglogObservationRef<'_>,
) -> IntervalReference {
    IntervalReference {
        clock_id: current.clock_id.into(),
        from_index: previous.index,
        to_index: current.index,
        from_tick: previous.tick.to_string(),
        to_tick: current.tick.to_string(),
        delta_ticks: (current.tick - previous.tick).to_string(),
        tick_hz: current.tick_hz.to_string(),
        from_segment_index: previous.segment_index,
        to_segment_index: current.segment_index,
        crosses_segment_boundary: previous.segment_index != current.segment_index,
        from_session_id: previous.session_id.map(str::to_owned),
        to_session_id: current.session_id.map(str::to_owned),
        from_native_rate_hz_literal: previous.native_rate.map(|r| r.literal.clone()),
        to_native_rate_hz_literal: current.native_rate.map(|r| r.literal.clone()),
    }
}
fn scan(
    capture: &PiglogDocument,
    channel: usize,
    limits: &SampleReviewLimits,
    budget: &mut Budget,
    cancelled: &dyn Fn() -> bool,
) -> Result<SampleEvidence, String> {
    let meta = &capture.channels()[channel];
    let clock = capture
        .clocks()
        .iter()
        .find(|c| c.id == meta.clock_id)
        .ok_or("SAMPLE_CLOCK: Missing immutable clock")?;
    let mut tracker = TimingTracker::new(capture, channel, cancelled)?;
    let mut counts = SampleCounts::default();
    let mut samples = Examples::empty();
    let mut problems = Examples::empty();
    let mut intervals = Examples::empty();
    let mut boundaries = Examples::empty();
    let mut segments = Examples::empty();
    for (index, segment) in clock.segments.iter().enumerate() {
        check(cancelled)?;
        if segment.start >= meta.sample_count {
            break;
        }
        segments.record(limits.max_examples, budget, || {
            Ok(SegmentReference {
                segment_index: index,
                clock_start: segment.start,
                clock_stop: segment.stop,
                channel_start: segment.start,
                channel_stop: segment.stop.min(meta.sample_count),
                native_rate_hz_literal: segment.native_rate.as_ref().map(|r| r.literal.clone()),
                session_id: segment.session_id.clone(),
                evidence_json_exact: segment.evidence.compact_json(),
            })
        })?;
    }
    let mut all = Intervals::default();
    let mut within = Intervals::default();
    let mut across = Intervals::default();
    let mut previous: Option<PiglogObservationRef<'_>> = None;
    let mut first_tick = None;
    let mut rate_changes = 0;
    let mut session_changes = 0;
    for index in 0..meta.sample_count {
        check(cancelled)?;
        let value = capture
            .observation_ref(channel, index)
            .ok_or("SAMPLE_REFERENCE: Missing immutable observation")?;
        tracker.observe(&value)?;
        let valid = value.valid();
        let finite = value.finite();
        let raw_finite = value.raw_value.finite();
        counts.observations += 1;
        counts.valid_flag += usize::from(valid);
        counts.other_validity_flag += usize::from(!valid);
        counts.canonical_finite += usize::from(finite);
        counts.canonical_non_finite += usize::from(!finite);
        counts.raw_finite += usize::from(raw_finite);
        counts.raw_non_finite += usize::from(!raw_finite);
        counts.valid_and_canonical_finite += usize::from(valid && finite);
        counts.valid_and_both_finite += usize::from(valid && finite && raw_finite);
        counts.unknown_session_observations += usize::from(value.session_id.is_none());
        counts.unknown_native_rate_observations += usize::from(value.native_rate.is_none());
        *counts
            .validity_bytes
            .entry(value.validity_byte)
            .or_insert(0) += 1;
        samples.record(limits.max_examples, budget, || {
            observation_evidence(capture, channel, index)
        })?;
        if !valid || !finite || !raw_finite {
            problems.record(limits.max_examples, budget, || {
                let mut reasons = vec![];
                if !valid {
                    reasons.push("validity-byte-is-not-1".into());
                }
                if !finite {
                    reasons.push("canonical-value-is-non-finite".into());
                }
                if !raw_finite {
                    reasons.push("raw-value-is-non-finite".into());
                }
                Ok(ProblemReference {
                    observation: observation_evidence(capture, channel, index)?,
                    reasons,
                })
            })?;
        }
        if let Some(prior) = previous {
            let delta = value
                .tick
                .checked_sub(prior.tick)
                .ok_or("SAMPLE_CLOCK: Validated source clock ran backwards")?;
            all.record(delta);
            intervals.record(limits.max_examples, budget, || Ok(interval(prior, value)))?;
            if prior.segment_index != value.segment_index {
                across.record(delta);
                boundaries.record(limits.max_examples, budget, || Ok(interval(prior, value)))?;
                rate_changes += usize::from(!rate_equal(prior.native_rate, value.native_rate));
                session_changes += usize::from(prior.session_id != value.session_id);
            } else {
                within.record(delta);
            }
        } else {
            first_tick = Some(value.tick.to_string());
        }
        previous = Some(value);
    }
    let timing = tracker.result();
    budget.add(&timing)?;
    Ok(SampleEvidence {
        counts,
        capture_timing: timing,
        first_tick,
        last_tick: previous.map(|v| v.tick.to_string()),
        intervals: SampleIntervals {
            all: all.result(),
            within_segments: within.result(),
            across_segment_boundaries: across.result(),
            examples: intervals,
        },
        segments,
        segment_boundaries: boundaries,
        native_rate_declaration_changes: rate_changes,
        session_identity_declaration_changes: session_changes,
        observation_examples: samples,
        problem_examples: problems,
        missing_measurements_between_observations: None,
        gap_detection: "not-assessed-no-supported-acquisition-rule".into(),
    })
}
fn coordinates(
    capture: &PiglogDocument,
    input: &QuickLambdaReview,
    rows: &[ChannelSampleReview],
    assessed: bool,
) -> CoordinateAssociation {
    use std::collections::BTreeSet;
    let bindings = input
        .bindings
        .iter()
        .filter(|b| b.role.capture_role())
        .collect::<Vec<_>>();
    let bound = bindings
        .iter()
        .filter(|b| b.status == "bound")
        .copied()
        .collect::<Vec<_>>();
    let complete = !bindings.is_empty() && bindings.iter().all(|b| b.status == "bound");
    let mut groups: BTreeMap<String, Vec<CoordinateMember>> = BTreeMap::new();
    for binding in &bound {
        let channel = capture
            .channels()
            .iter()
            .find(|c| Some(c.id.as_str()) == binding.source_id.as_deref())
            .unwrap();
        groups
            .entry(channel.clock_id.clone())
            .or_default()
            .push(CoordinateMember {
                role: binding.role,
                source_id: channel.id.clone(),
                sample_count: channel.sample_count,
            });
    }
    let groups = groups
        .into_iter()
        .map(|(clock_id, members)| {
            let clock = capture.clocks().iter().find(|c| c.id == clock_id).unwrap();
            let stop = members.iter().map(|m| m.sample_count).min().unwrap();
            CoordinateGroup {
                clock_id,
                tick_hz: clock.tick_hz.to_string(),
                members,
                common_recorded_prefix: IndexRange { start: 0, stop },
            }
        })
        .collect::<Vec<_>>();
    let mut proven = vec![];
    for binding in &bound {
        if let Some(row) = rows.iter().find(|r| r.role == binding.role)
            && let Some(evidence) = &row.sample_evidence
            && evidence.capture_timing.status == "verified"
        {
            proven.push((binding, &evidence.capture_timing));
        }
    }
    let origins = proven
        .iter()
        .filter_map(|(_, p)| {
            Some((
                p.capture_sha256.clone()?,
                p.common_origin_ns.clone()?,
                p.tick_hz.clone()?,
            ))
        })
        .collect::<BTreeSet<_>>();
    let shared = assessed && complete && proven.len() == bound.len() && origins.len() == 1;
    let origin = shared.then(|| origins.iter().next().unwrap());
    let reason = if !assessed {
        Some("scan-not-assessed")
    } else if !complete {
        Some("incomplete-bindings")
    } else if proven.len() != bound.len() {
        Some("unsupported-or-contradictory-timing-evidence")
    } else if origins.len() != 1 {
        Some("different-recorded-capture-origins")
    } else {
        None
    };
    type PacketKey = (String, String, String, usize, String, String);
    let mut packets: BTreeMap<PacketKey, Vec<PacketMember>> = BTreeMap::new();
    for (binding, proof) in &proven {
        if proof.packet_timing.status != "verified" {
            continue;
        }
        let channel = capture
            .channels()
            .iter()
            .find(|c| Some(c.id.as_str()) == binding.source_id.as_deref())
            .unwrap();
        if let (Some(hash), Some(origin), Some(hz), Some(sequence)) = (
            &proof.capture_sha256,
            &proof.common_origin_ns,
            &proof.tick_hz,
            &proof.packet_timing.sequence_sha256,
        ) {
            packets
                .entry((
                    hash.clone(),
                    origin.clone(),
                    hz.clone(),
                    channel.sample_count,
                    sequence.clone(),
                    proof.packet_timing.sequence_contract.clone(),
                ))
                .or_default()
                .push(PacketMember {
                    role: binding.role,
                    source_id: channel.id.clone(),
                    clock_id: channel.clock_id.clone(),
                });
        }
    }
    let packet_timing_groups=packets.into_iter().map(|((capture_sha256,common_origin_ns,tick_hz,sample_count,sequence_sha256,sequence_contract),members)|PacketTimingGroup{capture_sha256,common_origin_ns,tick_hz,sample_count,sequence_sha256,sequence_contract,members,scope:"Matching complete retained timing fingerprints only; no sample pairing or clipping.".into()}).collect::<Vec<_>>();
    let packet_complete = shared
        && packet_timing_groups
            .iter()
            .map(|g| g.members.len())
            .sum::<usize>()
            == bound.len();
    CoordinateAssociation{status:if !assessed{"not-assessed"}else if !complete{"unresolved-inputs"}else if groups.len()==1{"shared-clock-coordinates"}else if shared{"shared-capture-timebase"}else{"unresolved-cross-clock"}.into(),groups,capture_timebase:CaptureTimebase{status:if shared{"verified"}else{"not-established"}.into(),reason:reason.map(str::to_owned),capture_sha256:origin.map(|o|o.0.clone()),common_origin_ns:origin.map(|o|o.1.clone()),tick_hz:origin.map(|o|o.2.clone()),verified_roles:proven.iter().map(|(b,_)|b.role).collect(),scope:"Shared recorded capture origin only; not simultaneous physical measurement. Original transport capture was not reopened.".into()},packet_timing_groups,packet_timing_complete:packet_complete,cross_clock_association:"not-implemented".into(),simultaneous_physical_measurement:"not-established".into(),joint_sample_acceptance:"not-assessed".into(),rule:"Same capture-local clock retains coordinate identity. Different clocks require complete retained absolute-minus-origin evidence. Prefixes and packet fingerprints are not joins.".into()}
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
    #[test]
    fn work_limit_is_all_or_nothing_and_zero_examples_still_counts_every_observation() {
        let status = status(&fixture::capture());
        let limited = status
            .quick_lambda_samples_with(
                &Default::default(),
                &SampleReviewLimits {
                    max_observations: 7,
                    max_examples: 8,
                },
                &|| false,
            )
            .unwrap();
        assert_eq!(limited.scan.required_observations, 8);
        assert_eq!(limited.scan.inspected_observations, 0);
        assert!(limited.channels.iter().all(|r| r.sample_evidence.is_none()));
        assert_eq!(limited.coordinate_association.status, "not-assessed");
        let counted = status
            .quick_lambda_samples_with(
                &Default::default(),
                &SampleReviewLimits {
                    max_observations: 8,
                    max_examples: 0,
                },
                &|| false,
            )
            .unwrap();
        assert_eq!(counted.scan.inspected_observations, 8);
        for row in counted.channels {
            let evidence = row.sample_evidence.unwrap();
            assert_eq!(evidence.counts.observations, 2);
            assert_eq!(evidence.observation_examples.total, 2);
            assert_eq!(evidence.observation_examples.omitted, 2);
            assert!(evidence.observation_examples.items.is_empty());
            assert_eq!(evidence.problem_examples.total, 1);
            assert_eq!(evidence.intervals.all.count, 1);
        }
        assert!(
            status
                .quick_lambda_samples_with(
                    &Default::default(),
                    &SampleReviewLimits {
                        max_observations: 0,
                        max_examples: 0
                    },
                    &|| false
                )
                .unwrap_err()
                .starts_with("QUICK_LAMBDA_SAMPLE_LIMITS")
        );
        assert!(
            status
                .quick_lambda_samples_with(&Default::default(), &Default::default(), &|| true)
                .unwrap_err()
                .contains("CANCELLED")
        );
    }
    #[test]
    fn raw_and_canonical_finiteness_validity_and_unrecorded_tail_are_independent() {
        let capture = fixture::capture_changed_blocks(|manifest, blocks| {
            manifest["clocks"][0] = json!({"id":"clock","kind":"sparse_integer_grid_u64","rate_hz":1000,"grid_count":3,"index_block":"tail-ticks","index_endian":"le"});
            blocks.push((
                "tail-ticks".into(),
                [0_u64, 1, 2]
                    .into_iter()
                    .flat_map(u64::to_le_bytes)
                    .collect(),
            ));
            manifest["channels"][0]["canonical_storage"]["block"] = json!("canonical-speed");
            blocks.iter_mut().find(|b| b.0 == "speed").unwrap().1 =
                [f32::from_bits(0x7fc01234), -0.0]
                    .into_iter()
                    .flat_map(f32::to_le_bytes)
                    .collect();
            blocks.push((
                "canonical-speed".into(),
                [1.0_f32, f32::INFINITY]
                    .into_iter()
                    .flat_map(f32::to_le_bytes)
                    .collect(),
            ));
        });
        let review = status(&capture)
            .quick_lambda_samples_with(&Default::default(), &Default::default(), &|| false)
            .unwrap();
        let row = &review.channels[0];
        let clock = row.clock.as_ref().unwrap();
        assert_eq!(clock.absent_trailing_clock_observations, 1);
        assert_eq!(clock.absent_trailing_index_range.as_ref().unwrap().start, 2);
        let evidence = row.sample_evidence.as_ref().unwrap();
        assert_eq!(evidence.counts.valid_flag, 1);
        assert_eq!(evidence.counts.canonical_finite, 1);
        assert_eq!(evidence.counts.raw_finite, 1);
        assert_eq!(evidence.counts.valid_and_canonical_finite, 1);
        assert_eq!(evidence.counts.valid_and_both_finite, 0);
        assert_eq!(evidence.problem_examples.total, 2);
        match &evidence.observation_examples.items[0].raw_value {
            ObservationNumber::F32 {
                bits_hex,
                value,
                numeric_kind,
                ..
            } => {
                assert_eq!(bits_hex, "7fc01234");
                assert!(value.is_none());
                assert_eq!(numeric_kind, "nan");
            }
            _ => panic!("SYNTHETIC raw f32 was not retained"),
        }
        assert!(matches!(
            evidence.observation_examples.items[1].raw_value,
            ObservationNumber::F32 {
                negative_zero: true,
                ..
            }
        ));
        assert!(evidence.missing_measurements_between_observations.is_none());
    }
    #[test]
    fn different_clocks_need_complete_retained_origin_and_packet_evidence_remains_separate() {
        let independent = fixture::capture_changed(|manifest| {
            let mut clock = manifest["clocks"][0].clone();
            clock["id"] = json!("other");
            manifest["clocks"].as_array_mut().unwrap().push(clock);
            manifest["channels"][1]["clock_id"] = json!("other");
        });
        let review = status(&independent)
            .quick_lambda_samples_with(&Default::default(), &Default::default(), &|| false)
            .unwrap();
        assert_eq!(
            review.coordinate_association.status,
            "unresolved-cross-clock"
        );
        assert_eq!(review.coordinate_association.groups.len(), 2);
        let retained =
            fixture::capture_bytes_changed_blocks(&fixture::xcp_capture(), |manifest, _| {
                let mut clock = manifest["clocks"][0].clone();
                clock["id"] = json!("other");
                manifest["clocks"].as_array_mut().unwrap().push(clock);
                manifest["channels"][1]["clock_id"] = json!("other");
            });
        let review = status(&retained)
            .quick_lambda_samples_with(&Default::default(), &Default::default(), &|| false)
            .unwrap();
        assert_eq!(
            review.coordinate_association.status,
            "shared-capture-timebase"
        );
        assert_eq!(
            review
                .coordinate_association
                .capture_timebase
                .common_origin_ns
                .as_deref(),
            Some("9007199254740993")
        );
        assert!(review.coordinate_association.packet_timing_complete);
        assert_eq!(review.coordinate_association.packet_timing_groups.len(), 1);
        assert_eq!(
            review.coordinate_association.packet_timing_groups[0]
                .members
                .len(),
            4
        );
        assert_eq!(
            review.coordinate_association.joint_sample_acceptance,
            "not-assessed"
        );
        let mut budget = Budget(3 * 1024 * 1024);
        assert!(
            budget
                .add(&"S".repeat(2 * 1024 * 1024))
                .unwrap_err()
                .starts_with("SAMPLE_RESPONSE_BOUND")
        );
    }
    #[test]
    fn selected_sample_review_counts_raw_validity_and_exact_intervals_without_inventing_gaps() {
        let f = crate::source_status::inputs::fixture::sources();
        let status = SourceStatusInputs::from_bytes_with(
            &f.archive,
            &f.tune,
            &f.capture,
            &f.system,
            &|| false,
        )
        .unwrap();
        let review = status
            .quick_lambda_samples_with(&Default::default(), &Default::default(), &|| false)
            .unwrap();
        assert_eq!(review.scan.status, "complete");
        assert_eq!(review.scan.inspected_observations, 8);
        assert_eq!(review.channels.len(), 4);
        let first = review.channels[0].sample_evidence.as_ref().unwrap();
        assert_eq!(first.counts.observations, 2);
        assert_eq!(first.counts.valid_flag, 1);
        assert_eq!(first.counts.other_validity_flag, 1);
        assert_eq!(first.counts.valid_and_both_finite, 1);
        assert_eq!(first.counts.validity_bytes[&2], 1);
        assert_eq!(first.intervals.all.minimum_ticks.as_deref(), Some("1"));
        assert!(first.missing_measurements_between_observations.is_none());
        assert_eq!(
            review.coordinate_association.status,
            "shared-clock-coordinates"
        );
        assert!(
            !review.operator_confirmed && !review.calculation_enabled && !review.export_enabled
        );
    }
}
