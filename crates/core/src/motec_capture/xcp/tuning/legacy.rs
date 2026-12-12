//! Exact old project result view. It never grants authority to an unbound log.
use super::*;
use crate::motec_capture::{
    MIN_CONTRIBUTING_RECORDS, legacy_canonical_json, legacy_projected_text,
};
use serde_json::{Value, json};
pub fn resolve_legacy_pcap_bindings(
    capture: &PcapTuningCapture,
    bindings: &BTreeMap<OrdinaryRole, String>,
) -> Result<BTreeMap<OrdinaryRole, String>, CaptureError> {
    if bindings.len() != OrdinaryRole::ALL.len()
        || OrdinaryRole::ALL
            .iter()
            .any(|role| !bindings.contains_key(role))
    {
        return Err(error(
            "TUNING_MAPPING",
            "All eight distinct ordinary PCAP roles are required.",
        ));
    }
    let mut result = BTreeMap::new();
    let mut selected = std::collections::BTreeSet::new();
    for (role, key) in bindings {
        let mut matches = capture
            .channels
            .iter()
            .filter(|channel| channel.id == *key || channel.legacy_id == *key);
        let channel = matches.next().ok_or_else(|| {
            error(
                "TUNING_MAPPING",
                "A saved PCAP channel is unavailable in this exact source/package pair.",
            )
        })?;
        if matches.next().is_some() || !selected.insert(channel.id.clone()) {
            return Err(error(
                "TUNING_MAPPING",
                "Saved PCAP roles must resolve to eight distinct, unambiguous source channels.",
            ));
        }
        result.insert(*role, channel.id.clone());
    }
    Ok(result)
}
impl PcapResult {
    pub fn legacy_result_view(&self, capture: &PcapTuningCapture) -> Result<Value, CaptureError> {
        if self.source.capture_type != "pcap"
            || self.source.capture_sha256 != capture.source_hash()
            || self.source.dbc_sha256.is_some()
            || self.source.package_sha256 != capture.package_hash()
            || self.source.definition_sha256 != capture.definition_hash()
            || resolve_legacy_pcap_bindings(capture, &self.request.bindings)?
                != self.request.bindings
        {
            return Err(error(
                "TUNING_SOURCE_CHANGED",
                "The legacy PCAP result requires its exact bound capture and package.",
            ));
        }
        let mapping = self
            .request
            .bindings
            .iter()
            .map(|(role, id)| {
                let channel = capture
                    .channels
                    .iter()
                    .find(|c| &c.id == id)
                    .expect("Bound channel");
                (role.as_str(), channel.legacy_id.as_str())
            })
            .collect::<BTreeMap<_, _>>();
        let cells = self.cells.iter().map(|cell| {
            let first = capture.decoded.observations().get(cell.first_observation).ok_or_else(||error("TUNING_PCAP_SOURCE", "The first contributing observation is missing."))?.time();
            let last = capture.decoded.observations().get(cell.last_observation).ok_or_else(||error("TUNING_PCAP_SOURCE", "The last contributing observation is missing."))?.time();
            let first_exact = first.canonical_fraction();
            let last_exact = last.canonical_fraction();
            let span = first.span_seconds(last).ok_or_else(||error("PCAP_LEGACY_SPAN", "The exact span cannot be represented by the legacy finite float field."))?;
            Ok(json!({"site":cell.site,"count":cell.count,"clamped_count":cell.clamped_count,
                "before_percent":legacy_projected_text(cell.before_native_bits,100,1,1)?,
                "suggested_percent":cell.suggested_percent,"median_ratio":cell.median_ratio,
                "exhaust_lambda":cell.exhaust_lambda,"mixture_aim":cell.mixture_aim,"closed_loop_trim":cell.closed_loop_trim,
                "coolant_temperature":cell.coolant_temperature,"engine_run_time":cell.engine_run_time,"engine_overrun_state":0,
                "first_seconds_exact":first_exact,"last_seconds_exact":last_exact,"span_seconds":span,
                "dwell_seconds":null,"observation_age_seconds":null}))
        }).collect::<Result<Vec<_>, CaptureError>>()?;
        // As with CSV, the old result omits the top-level minimum duration;
        // calculation_result_digest consequently binds null. Recipe duration
        // remains separately source-bound in the request, including nonzero.
        Ok(
            json!({"method":PCAP_METHOD,"mapping":mapping,"layer_index":self.request.layer_index,
            "accepted":self.accepted,"rejected":self.rejected,"minimum_records":MIN_CONTRIBUTING_RECORDS,
            "minimum_cell_duration_seconds":null,"cells":cells,"insufficient_cells":[],"reasons":self.reasons,"rejection_reasons":null}),
        )
    }
    pub fn legacy_result_digest(
        &self,
        capture: &PcapTuningCapture,
    ) -> Result<String, CaptureError> {
        Ok(crate::offline_file::hash(&legacy_canonical_json(
            &self.legacy_result_view(capture)?,
        )?))
    }
}
