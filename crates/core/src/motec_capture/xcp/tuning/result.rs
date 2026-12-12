//! Lightweight PCAP result and separately owned complete decision evidence.
use super::*;
use crate::motec_capture::ordinary::{OrdinaryRequest, OrdinarySourceBinding};
use crate::{CalibrationSession, package_units::DisplayProfile};
#[derive(Debug, Clone)]
pub struct PcapCellProposal {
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
    pub first_observation: usize,
    pub last_observation: usize,
}
#[derive(Debug, Clone)]
pub struct PcapResult {
    pub(super) source: OrdinarySourceBinding,
    pub(super) request: OrdinaryRequest,
    pub(super) cells: Vec<PcapCellProposal>,
    pub(super) accepted: usize,
    pub(super) rejected: usize,
    pub(super) reasons: BTreeMap<&'static str, usize>,
    pub(super) clamped_records: usize,
    pub(super) total_rows: usize,
    pub(super) excluded_cells: BTreeMap<&'static str, BTreeMap<[u32; 3], usize>>,
    pub(super) duration_excluded_cells: BTreeMap<[u32; 3], usize>,
}
impl PcapResult {
    pub fn is_current(
        &self,
        session: &CalibrationSession,
        profile: &DisplayProfile,
        capture: &PcapTuningCapture,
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
            && self.source.dbc_sha256.is_none()
            && profile.source_hash() == capture.package_hash()
            && profile.definition_hash() == capture.definition_hash()
            && self.source.capture_type == "pcap"
            && capture.channels.iter().any(|channel| {
                Some(&channel.id) == request.bindings.get(&OrdinaryRole::EngineSpeed)
                    && channel.stream_key == self.source.scope
            })
    }
    pub fn source_binding(&self) -> &OrdinarySourceBinding {
        &self.source
    }
    pub fn request(&self) -> &OrdinaryRequest {
        &self.request
    }
    pub fn cells(&self) -> &[PcapCellProposal] {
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
#[derive(Debug, Clone)]
pub struct PcapDecision {
    pub(super) ordinal: usize,
    pub(super) anchor_observation: usize,
    pub(super) inputs: [Option<usize>; 8],
    pub(super) site: Option<[u32; 3]>,
    pub(super) accepted: bool,
    pub(super) reason: Option<&'static str>,
    pub(super) failed_role: Option<OrdinaryRole>,
    pub(super) result_native_bits: Option<u32>,
    pub(super) clamped: bool,
}
impl PcapDecision {
    pub fn ordinal(&self) -> usize {
        self.ordinal
    }
    pub fn anchor_observation(&self) -> usize {
        self.anchor_observation
    }
    pub fn inputs(&self) -> &[Option<usize>; 8] {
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
#[derive(Clone)]
pub struct PcapProposal {
    pub(super) result: Arc<PcapResult>,
    pub(super) capture: Arc<PcapTuningCapture>,
    pub(super) decisions: Arc<[PcapDecision]>,
}
impl PcapProposal {
    pub fn result(&self) -> &PcapResult {
        &self.result
    }
    pub fn result_handle(&self) -> Arc<PcapResult> {
        Arc::clone(&self.result)
    }
    pub fn capture(&self) -> &PcapTuningCapture {
        &self.capture
    }
    pub fn decisions(&self) -> &[PcapDecision] {
        &self.decisions
    }
    pub fn evidence_page(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<&[PcapDecision], CaptureError> {
        if !(1..=200).contains(&limit) {
            return Err(error(
                "EVIDENCE_LIMIT",
                "Inspect between1 and200 original PCAP decisions per page.",
            ));
        }
        let start = offset.min(self.decisions.len());
        Ok(&self.decisions[start..start.saturating_add(limit).min(self.decisions.len())])
    }
}
