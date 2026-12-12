//! Exact old project result view. It never grants authority to an unbound log.
use super::*;
use crate::motec_capture::legacy::{legacy_canonical_json_with, legacy_quoted_json_with};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MAX_LEGACY_RESULT_BYTES: usize = 4 * 1024 * 1024;

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), CaptureError> {
    if cancelled() {
        return Err(error(
            "TUNING_RETIRED",
            "The exact legacy CAN result was cancelled.",
        ));
    }
    Ok(())
}

struct LegacyBudget {
    retained: usize,
}

impl LegacyBudget {
    fn add(&mut self, bytes: &[u8]) -> Result<(), CaptureError> {
        let retained = self.retained.checked_add(bytes.len()).ok_or_else(|| {
            error(
                "CAN_LEGACY_LIMIT",
                "The exact legacy CAN result length overflowed.",
            )
        })?;
        if retained > MAX_LEGACY_RESULT_BYTES {
            return Err(error(
                "CAN_LEGACY_LIMIT",
                "The exact legacy CAN result exceeds 4 MiB; no partial result was published.",
            ));
        }
        self.retained = retained;
        Ok(())
    }

    fn value(&mut self, value: &Value, cancelled: &dyn Fn() -> bool) -> Result<(), CaptureError> {
        legacy_canonical_json_with(value, cancelled, &mut |bytes| self.add(bytes)).map(|_| ())
    }
}
pub fn resolve_legacy_can_bindings(
    capture: &CanTuningCapture,
    bindings: &BTreeMap<OrdinaryRole, String>,
) -> Result<BTreeMap<OrdinaryRole, String>, CaptureError> {
    if bindings.len() != OrdinaryRole::ALL.len()
        || OrdinaryRole::ALL
            .iter()
            .any(|role| !bindings.contains_key(role))
    {
        return Err(error(
            "TUNING_MAPPING",
            "All eight distinct ordinary CAN roles are required.",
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
                "A saved CAN channel is unavailable in this exact source/DBC pair.",
            )
        })?;
        if matches.next().is_some() || !selected.insert(channel.id.clone()) {
            return Err(error(
                "TUNING_MAPPING",
                "Saved CAN roles must resolve to eight distinct, unambiguous source channels.",
            ));
        }
        result.insert(*role, channel.id.clone());
    }
    Ok(result)
}
impl OrdinaryResult {
    pub fn legacy_result_view(&self, capture: &CanTuningCapture) -> Result<Value, CaptureError> {
        self.legacy_result_view_with(capture, &|| false)
    }

    pub fn legacy_result_view_with(
        &self,
        capture: &CanTuningCapture,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, CaptureError> {
        check_cancelled(cancelled)?;
        if self.source.capture_type != "can"
            || self.source.capture_sha256 != capture.source_hash()
            || self.source.dbc_sha256.as_deref() != Some(capture.dbc_hash())
            || resolve_legacy_can_bindings(capture, &self.request.bindings)?
                != self.request.bindings
        {
            return Err(error(
                "TUNING_SOURCE_CHANGED",
                "The legacy CAN result requires its exact bound capture and DBC.",
            ));
        }
        // Charge the exact canonical representation before appending each
        // mapping or cell. In particular, repeated long first/last clocks can
        // never accumulate cell_count * source_line_limit retained strings.
        let mut view = json!({"method":CAN_METHOD,"mapping":{},"layer_index":self.request.layer_index,
            "accepted":self.accepted,"rejected":self.rejected,"minimum_records":MIN_CONTRIBUTING_RECORDS,
            "minimum_cell_duration_seconds":null,"cells":[],"insufficient_cells":[],"reasons":self.reasons,"rejection_reasons":null});
        let mut budget = LegacyBudget { retained: 0 };
        budget.value(&view, cancelled)?;
        for (index, (role, id)) in self.request.bindings.iter().enumerate() {
            check_cancelled(cancelled)?;
            let channel = capture
                .channels
                .iter()
                .find(|c| &c.id == id)
                .expect("Bound channel");
            if index != 0 {
                budget.add(b",")?;
            }
            legacy_quoted_json_with(role.as_str(), cancelled, &mut |bytes| budget.add(bytes))?;
            budget.add(b":")?;
            legacy_quoted_json_with(&channel.legacy_id, cancelled, &mut |bytes| {
                budget.add(bytes)
            })?;
            view["mapping"]
                .as_object_mut()
                .expect("Mapping object")
                .insert(
                    role.as_str().to_owned(),
                    Value::String(channel.legacy_id.clone()),
                );
        }
        for (index, cell) in self.cells.iter().enumerate() {
            check_cancelled(cancelled)?;
            let first = capture.frame(cell.first_frame)?.time;
            let last = capture.frame(cell.last_frame)?.time;
            let first_exact =
                clock::canonical_unsigned_parts_with(&first.whole, &first.fractional, cancelled)
                    .map_err(|()| {
                        error(
                            "TUNING_RETIRED",
                            "The exact legacy CAN clock was cancelled.",
                        )
                    })?
                    .ok_or_else(|| {
                        error(
                            "CAN_LEGACY_CLOCK",
                            "The exact first coordinate cannot be represented.",
                        )
                    })?;
            let last_exact =
                clock::canonical_unsigned_parts_with(&last.whole, &last.fractional, cancelled)
                    .map_err(|()| {
                        error(
                            "TUNING_RETIRED",
                            "The exact legacy CAN clock was cancelled.",
                        )
                    })?
                    .ok_or_else(|| {
                        error(
                            "CAN_LEGACY_CLOCK",
                            "The exact last coordinate cannot be represented.",
                        )
                    })?;
            let span = clock::span_unsigned_parts(
                (&first.whole, &first.fractional),
                (&last.whole, &last.fractional),
            )
            .ok_or_else(|| {
                error(
                    "CAN_LEGACY_SPAN",
                    "The exact source span cannot be represented by the legacy finite float field.",
                )
            })?;
            let text_bytes = first_exact
                .len()
                .saturating_add(last_exact.len())
                .saturating_add(cell.suggested_percent.len());
            if text_bytes > MAX_LEGACY_RESULT_BYTES.saturating_sub(budget.retained) {
                return Err(error(
                    "CAN_LEGACY_LIMIT",
                    "The exact legacy CAN result exceeds 4 MiB; no partial result was published.",
                ));
            }
            let value = json!({"site":cell.site,"count":cell.count,"clamped_count":cell.clamped_count,
                "before_percent":legacy_projected_text(cell.before_native_bits,100,1,1)?,
                "suggested_percent":cell.suggested_percent,"median_ratio":cell.median_ratio,
                "exhaust_lambda":cell.exhaust_lambda,"mixture_aim":cell.mixture_aim,"closed_loop_trim":cell.closed_loop_trim,
                "coolant_temperature":cell.coolant_temperature,"engine_run_time":cell.engine_run_time,"engine_overrun_state":0,
                "first_seconds_exact":first_exact,"last_seconds_exact":last_exact,"span_seconds":span,
                "dwell_seconds":null,"observation_age_seconds":null});
            if index != 0 {
                budget.add(b",")?;
            }
            budget.value(&value, cancelled)?;
            view["cells"]
                .as_array_mut()
                .expect("Cells array")
                .push(value);
        }
        // As with CSV, the old result omits the top-level minimum duration;
        // calculation_result_digest consequently binds null. Recipe duration
        // remains separately source-bound in the request, including nonzero.
        check_cancelled(cancelled)?;
        Ok(view)
    }
    pub fn legacy_result_digest(&self, capture: &CanTuningCapture) -> Result<String, CaptureError> {
        self.legacy_result_digest_with(capture, &|| false)
    }

    pub fn legacy_result_digest_with(
        &self,
        capture: &CanTuningCapture,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String, CaptureError> {
        let value = self.legacy_result_view_with(capture, cancelled)?;
        let mut digest = Sha256::new();
        legacy_canonical_json_with(&value, cancelled, &mut |bytes| {
            digest.update(bytes);
            Ok(())
        })?;
        check_cancelled(cancelled)?;
        Ok(format!("{:x}", digest.finalize()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn many_cell_legacy_view_fails_before_accumulating_oversized_json() {
        let proposal = super::super::tests::run(super::super::tests::LOG, 0);
        let mut result = proposal.result().clone();
        result.cells = vec![result.cells[0].clone(); 10_000];
        let near_limit = result.legacy_result_view(proposal.capture()).unwrap();
        let bytes = legacy_canonical_json(&near_limit).unwrap();
        assert!(bytes.len() > 3 * 1024 * 1024);
        assert!(bytes.len() <= MAX_LEGACY_RESULT_BYTES);
        drop((near_limit, bytes));
        result.cells = vec![result.cells[0].clone(); 20_000];
        let view = result.legacy_result_view(proposal.capture());
        assert!(
            view.is_err(),
            "A legacy view above 4 MiB must not be published."
        );
        assert_eq!(view.unwrap_err().code, "CAN_LEGACY_LIMIT");
    }

    #[test]
    fn incremental_canonical_bytes_match_shared_legacy_encoder() {
        let value = json!({"z":[0.0,-0.0,1.0,1e-7,1e-6,1e-5,1e-4,1e15,1e16,1e23],
            "a":"\u{00b0}C \u{1f680}\n\t\u{007f}\"\\\r\u{08}\u{0c}",
            "boundary":format!("{}\u{1f680}\"", "a".repeat(499)), "bools":[true,false,null]});
        let mut actual = Vec::new();
        legacy_canonical_json_with(&value, &|| false, &mut |bytes| {
            assert!(bytes.len() <= 512);
            actual.extend_from_slice(bytes);
            Ok(())
        })
        .unwrap();
        assert_eq!(actual, legacy_canonical_json(&value).unwrap());
        let mut budget = LegacyBudget { retained: 0 };
        budget.value(&value, &|| false).unwrap();
        assert_eq!(budget.retained, actual.len());
    }

    #[test]
    fn canonical_budget_includes_escaping_and_accepts_exact_limit() {
        let mut budget = LegacyBudget { retained: 0 };
        let text = Value::String("a".repeat(MAX_LEGACY_RESULT_BYTES - 2));
        budget.value(&text, &|| false).unwrap();
        assert_eq!(budget.retained, MAX_LEGACY_RESULT_BYTES);
        assert_eq!(budget.add(b"x").unwrap_err().code, "CAN_LEGACY_LIMIT");
        let mut budget = LegacyBudget { retained: 0 };
        // Unicode becomes six canonical ASCII bytes per UTF-16 unit.
        assert_eq!(
            budget
                .value(
                    &Value::String("\u{1f680}".repeat(MAX_LEGACY_RESULT_BYTES / 12 + 1)),
                    &|| false
                )
                .unwrap_err()
                .code,
            "CAN_LEGACY_LIMIT"
        );
    }

    #[test]
    fn view_and_digest_cancel_without_publishing_partial_values() {
        use std::cell::Cell;
        let proposal = super::super::tests::run(super::super::tests::LOG, 0);
        let result = proposal.result();
        assert_eq!(
            result
                .legacy_result_view_with(proposal.capture(), &|| true)
                .unwrap_err()
                .code,
            "TUNING_RETIRED"
        );
        assert_eq!(
            result
                .legacy_result_digest_with(proposal.capture(), &|| true)
                .unwrap_err()
                .code,
            "TUNING_RETIRED"
        );
        let expected =
            legacy_canonical_json(&result.legacy_result_view(proposal.capture()).unwrap()).unwrap();
        assert_eq!(
            result
                .legacy_result_digest_with(proposal.capture(), &|| false)
                .unwrap(),
            crate::offline_file::hash(&expected)
        );
        let mut large = result.clone();
        large.cells = vec![large.cells[0].clone(); 20_000];
        let checks = Cell::new(0);
        let cancelled = || {
            checks.set(checks.get() + 1);
            checks.get() == 1_000
        };
        assert_eq!(
            large
                .legacy_result_view_with(proposal.capture(), &cancelled)
                .unwrap_err()
                .code,
            "TUNING_RETIRED"
        );
        assert_eq!(checks.get(), 1_000);
    }

    #[test]
    fn legacy_view_propagates_cancellation_during_long_fraction_reduction() {
        use std::cell::Cell;
        let fractional = format!("{}1", "0".repeat(2_047));
        let log = String::from_utf8(super::super::tests::LOG.to_vec())
            .unwrap()
            .replace("101.000000", &format!("101.{fractional}"))
            .replace("102.000000", &format!("102.{fractional}"));
        let proposal = super::super::tests::run(log.as_bytes(), 0);
        let checks = Cell::new(0);
        let cancelled = || {
            checks.set(checks.get() + 1);
            checks.get() == 1_000
        };
        assert_eq!(
            proposal
                .result()
                .legacy_result_view_with(proposal.capture(), &cancelled)
                .unwrap_err()
                .code,
            "TUNING_RETIRED"
        );
        assert_eq!(checks.get(), 1_000);
    }
    #[test]
    fn exact_ordinary_legacy_view_binds_native_bits_source_and_dbc_and_retains_fraction_clocks() {
        let proposal = super::super::tests::run(super::super::tests::LOG, 0);
        let result = proposal.result();
        let capture = proposal.capture();
        let value = result.legacy_result_view(capture).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 11);
        assert_eq!(value["method"], CAN_METHOD);
        assert_eq!(
            value["mapping"]["exhaust_lambda"],
            "can:can0:651:standard:Exhaust_Lambda"
        );
        assert_eq!(value["minimum_cell_duration_seconds"], Value::Null);
        assert_eq!(value["cells"][0]["first_seconds_exact"], "101");
        assert_eq!(value["cells"][0]["last_seconds_exact"], "102");
        assert_eq!(value["cells"][0]["span_seconds"], 1.0);
        assert_eq!(value["cells"][0]["before_percent"], "50.0");
        assert_eq!(value["cells"][0]["suggested_percent"], "57.7");
        assert_eq!(
            result.legacy_result_digest(capture).unwrap(),
            crate::offline_file::hash(&legacy_canonical_json(&value).unwrap())
        );
        let legacy = result
            .request
            .bindings
            .iter()
            .map(|(role, id)| {
                (
                    *role,
                    capture
                        .channels
                        .iter()
                        .find(|c| &c.id == id)
                        .unwrap()
                        .legacy_id
                        .clone(),
                )
            })
            .collect();
        assert_eq!(
            resolve_legacy_can_bindings(capture, &legacy).unwrap(),
            result.request.bindings
        );
        let changed = CanTuningCapture::from_bytes_with(
            super::super::tests::LOG,
            "SYNTHETIC.log",
            false,
            &[super::super::tests::DBC, b"CM_ \"SYNTHETIC changed\";\n"].concat(),
            &|| false,
        )
        .unwrap();
        assert!(result.legacy_result_view(&changed).is_err());
    }
    #[test]
    fn can_clock_fraction_and_small_spans_retain_all_recorded_decimal_digits() {
        let whole = format!("1{}", "0".repeat(150));
        assert_eq!(
            clock::canonical_unsigned_parts(&whole, "1250").unwrap(),
            format!("{}1/8", "8".to_owned() + &"0".repeat(149))
        );
        assert_eq!(
            clock::span_unsigned_parts(
                (&whole, "00000000000000000001"),
                (&whole, "10000000000000000001")
            ),
            Some(0.1)
        );
    }
}
