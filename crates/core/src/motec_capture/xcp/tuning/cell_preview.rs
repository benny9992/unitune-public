//! Fresh selected-cell PCAP calculation. Immutable packet evidence and current
//! native baseline remain separate from automatic merge or export authority.
use super::*;
use crate::motec_capture::{
    cell_preview::Target,
    ordinary::{OrdinaryRequest, OrdinarySourceBinding},
};
use crate::{CalibrationSession, package_units::DisplayProfile};

#[derive(Clone)]
pub struct PcapCellPreview {
    proposal: PcapProposal,
    target: Target,
}
impl std::fmt::Debug for PcapCellPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PcapCellPreview")
            .field("site", &self.target.site)
            .field("baseline_native_bits", &self.target.baseline_native_bits)
            .finish_non_exhaustive()
    }
}
impl PcapCellPreview {
    pub fn cell(&self) -> &PcapCellProposal {
        &self.proposal.result().cells()[0]
    }
    pub fn site(&self) -> [u32; 3] {
        self.target.site
    }
    pub fn baseline_native_bits(&self) -> u32 {
        self.target.baseline_native_bits
    }
    pub fn total_rows(&self) -> usize {
        self.proposal.result().total_rows()
    }
    pub fn accepted(&self) -> usize {
        self.proposal.result().accepted()
    }
    pub fn rejected(&self) -> usize {
        self.proposal.result().rejected()
    }
    pub fn outside_selected_cell(&self) -> usize {
        self.total_rows() - self.accepted() - self.rejected()
    }
    pub fn source(&self) -> &OrdinarySourceBinding {
        self.proposal.result().source_binding()
    }
    pub fn request(&self) -> &OrdinaryRequest {
        self.proposal.result().request()
    }
    pub fn is_current(
        &self,
        session: &CalibrationSession,
        profile: &DisplayProfile,
        capture: &PcapTuningCapture,
        request: &OrdinaryRequest,
    ) -> bool {
        self.proposal
            .result()
            .is_current(session, profile, capture, request)
    }
    pub fn view(&self, capture: &PcapTuningCapture) -> Result<serde_json::Value, CaptureError> {
        self.proposal.result().legacy_result_view(capture)
    }
    pub fn clamp_locators(&self) -> serde_json::Value {
        let decoded = self.proposal.capture().decoded();
        let rows=self.proposal.decisions().iter().filter(|row|row.accepted() && row.clamped()).take(32).map(|row|{
            let observation=&decoded.observations()[row.anchor_observation()];
            let session=&decoded.sessions()[observation.session_index()];
            let time=observation.time().source();
            serde_json::json!({"row":row.ordinal(),"observation_index":row.anchor_observation(),"packet_index":observation.packet_index(),"source_record_offset":observation.source_record_offset(),"session_index":observation.session_index(),"session_key":session.session_key,"section_index":session.section_index,"interface_id":session.interface_id,"time_seconds_exact":observation.time().canonical_fraction(),"coordinate_kind":"recorded-packet-arrival","ticks_exact":time.ticks.to_string(),"resolution_denominator_exact":time.resolution.denominator_decimal(),"offset_seconds_exact":time.offset_seconds.to_string(),"raw_lambda_word_hex":format!("{:08x}",observation.raw_u32()),"ecu_timestamp_raw_exact":observation.ecu_timestamp_raw().to_string(),"site":row.site(),"result_native_bits":row.result_native_bits()})
        }).collect::<Vec<_>>();
        serde_json::json!({"format":"native-pcap-xcp-source-locators/v1","rows":rows,"limit":32,"retained_evidence_complete":true,"clamped_records":self.proposal.result().clamped_records()})
    }
}
pub fn preview_pcap_cell(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    capture: &PcapTuningCapture,
    request: &OrdinaryRequest,
    site: [u32; 3],
    baseline_native_bits: u32,
    cancelled: &dyn Fn() -> bool,
) -> Result<PcapCellPreview, CaptureError> {
    let target = Target {
        site,
        baseline_native_bits,
    };
    let (proposal, _) = super::calculation::calculate_pcap_at(
        session,
        profile,
        capture,
        request,
        Some(target),
        cancelled,
    )?;
    if proposal.result().cells().len() != 1 {
        return Err(error(
            "TUNING_NO_SAMPLES",
            "The selected native cell has no usable observed PCAP lambda anchors passing the explicit method and duration gates.",
        ));
    }
    Ok(PcapCellPreview { proposal, target })
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    use crate::{CalibrationDocument, package_units::PackageUnits};
    fn source(
        records: &[(u32, [f32; 7])],
        minimum: u8,
    ) -> (
        CalibrationSession,
        DisplayProfile,
        PcapTuningCapture,
        OrdinaryRequest,
    ) {
        let package = include_bytes!("tests/SYNTHETIC-strict.m1pkg");
        let document = CalibrationDocument::load(
            include_bytes!("tests/SYNTHETIC-strict.m1cfg"),
            "SYNTHETIC-preview.m1cfg",
        )
        .unwrap();
        let profile = PackageUnits::from_bytes(package, "SYNTHETIC-preview.m1pkg")
            .unwrap()
            .bind(&document)
            .unwrap();
        let catalog = XcpCatalog::from_package_with(package, &|| false).unwrap();
        let records = records
            .iter()
            .map(|(ticks, values)| (*ticks, fixture::values(*values)))
            .collect::<Vec<_>>();
        let bytes = fixture::capture(&records);
        let capture =
            PcapTuningCapture::from_bytes_with(&bytes, "SYNTHETIC-preview.pcap", &catalog, &|| {
                false
            })
            .unwrap();
        let request = OrdinaryRequest {
            bindings: suggested_pcap_bindings(&capture),
            layer_index: 0,
            minimum_residence_tenths: minimum,
        };
        (CalibrationSession::new(document), profile, capture, request)
    }
    const TARGET: [f32; 7] = [3000., 100000., 1.1, 1., 1.05, 80., 7.];
    #[test]
    fn fresh_pcap_preview_uses_exact_working_baseline_target_and_packet_binding() {
        let (session, profile, capture, request) = source(&[(0, TARGET), (100000, TARGET)], 0);
        let automatic = calculate_pcap(&session, &profile, &capture, &request, &|| false).unwrap();
        let preview = preview_pcap_cell(
            &session,
            &profile,
            &capture,
            &request,
            [1, 1, 0],
            0.8f32.to_bits(),
            &|| false,
        )
        .unwrap();
        assert_eq!(preview.cell().suggested_percent, "92.4");
        assert_eq!(preview.cell().before_native_bits, 0.8f32.to_bits());
        assert_eq!(preview.site(), [1, 1, 0]);
        assert_eq!(preview.accepted(), 2);
        assert_eq!(automatic.result().cells()[0].suggested_percent, "61.2");
        assert_eq!(preview.source().capture_type, "pcap");
        assert_eq!(preview.source().dbc_sha256, None);
        assert_eq!(preview.source().capture_sha256, capture.source_hash());
        assert!(preview.is_current(&session, &profile, &capture, &request));
        assert_eq!(
            preview.view(&capture).unwrap()["cells"][0]["before_percent"],
            "80.0"
        );
        assert!(session.changes().is_empty());
    }
    #[test]
    fn selected_pcap_complete_counts_skip_other_native_cells_without_borrowing_their_exclusions() {
        let other = [0., 0., 1.1, 1., 1.05, 80., 7.];
        let invalid = [3000., 100000., f32::NAN, 1., 1.05, 80., 7.];
        let (session, profile, capture, request) =
            source(&[(0, TARGET), (100000, other), (200000, invalid)], 0);
        let preview = preview_pcap_cell(
            &session,
            &profile,
            &capture,
            &request,
            [1, 1, 0],
            0.8f32.to_bits(),
            &|| false,
        )
        .unwrap();
        assert_eq!(
            (
                preview.total_rows(),
                preview.accepted(),
                preview.rejected(),
                preview.outside_selected_cell()
            ),
            (3, 1, 1, 1)
        );
        assert!(
            preview
                .proposal
                .result()
                .excluded_cells()
                .values()
                .all(|sites| sites.keys().all(|site| *site == [1, 1, 0]))
        );
        assert_eq!(preview.proposal.decisions().len(), 2);
    }
    #[test]
    fn selected_pcap_requires_real_active_target_current_package_and_complete_duration() {
        let (session, profile, capture, request) = source(&[(0, TARGET)], 0);
        for (site, bits, code) in [
            ([99, 1, 0], 0.8f32.to_bits(), "TUNING_SITE"),
            ([1, 1, 1], 0.8f32.to_bits(), "TUNING_LAYER"),
            ([1, 1, 0], f32::NAN.to_bits(), "TUNING_VALUE"),
            ([0, 0, 0], 0.8f32.to_bits(), "TUNING_NO_SAMPLES"),
        ] {
            assert_eq!(
                preview_pcap_cell(&session, &profile, &capture, &request, site, bits, &|| {
                    false
                })
                .unwrap_err()
                .code,
                code
            );
        }
        let mut timed = request.clone();
        timed.minimum_residence_tenths = 1;
        assert_eq!(
            preview_pcap_cell(
                &session,
                &profile,
                &capture,
                &timed,
                [1, 1, 0],
                0.8f32.to_bits(),
                &|| false
            )
            .unwrap_err()
            .code,
            "TUNING_NO_SAMPLES"
        );
        assert_eq!(
            preview_pcap_cell(
                &session,
                &profile,
                &capture,
                &request,
                [1, 1, 0],
                0.8f32.to_bits(),
                &|| true
            )
            .unwrap_err()
            .code,
            "PCAP_CANCELLED"
        );
        let (foreign, foreign_profile) = crate::motec_capture::tests::source();
        assert_eq!(
            preview_pcap_cell(
                &foreign,
                &foreign_profile,
                &capture,
                &request,
                [1, 1, 0],
                0.8f32.to_bits(),
                &|| false
            )
            .unwrap_err()
            .code,
            "PCAP_PACKAGE_MISMATCH"
        );
    }
    #[test]
    fn selected_pcap_residence_observes_off_target_excursions_and_keeps_quality_failure_separate() {
        let other = [0., 0., 1.1, 1., 1.05, 80., 7.];
        let (session, profile, capture, request) = source(
            &[
                (0, TARGET),
                (100000, other),
                (200000, TARGET),
                (300000, TARGET),
            ],
            2,
        );
        assert_eq!(
            preview_pcap_cell(
                &session,
                &profile,
                &capture,
                &request,
                [1, 1, 0],
                0.8f32.to_bits(),
                &|| false
            )
            .unwrap_err()
            .code,
            "TUNING_NO_SAMPLES"
        );
        let invalid = [3000., 100000., f32::NAN, 1., 1.05, 80., 7.];
        let (session, profile, capture, request) =
            source(&[(0, TARGET), (100000, invalid), (200000, TARGET)], 2);
        let preview = preview_pcap_cell(
            &session,
            &profile,
            &capture,
            &request,
            [1, 1, 0],
            0.8f32.to_bits(),
            &|| false,
        )
        .unwrap();
        assert_eq!((preview.accepted(), preview.rejected()), (1, 2));
        assert_eq!(
            preview.view(&capture).unwrap()["cells"][0]["first_seconds_exact"],
            "6/5"
        );
    }
    #[test]
    fn selected_pcap_clamps_keep_native_packet_session_and_exact_arrival_locators() {
        let (session, profile, capture, request) = source(&[(0, TARGET)], 0);
        let preview = preview_pcap_cell(
            &session,
            &profile,
            &capture,
            &request,
            [1, 1, 0],
            2.0f32.to_bits(),
            &|| false,
        )
        .unwrap();
        let locators = preview.clamp_locators();
        let row = &locators["rows"][0];
        assert_eq!(preview.cell().suggested_percent, "200.0");
        assert_eq!(locators["clamped_records"], 1);
        assert_eq!(row["packet_index"], 4);
        assert_eq!(row["ticks_exact"], "1000000");
        assert_eq!(row["coordinate_kind"], "recorded-packet-arrival");
        assert_eq!(row["raw_lambda_word_hex"], "3f8ccccd");
        assert!(row["source_record_offset"].as_u64().unwrap() > 24);
        assert!(row["bus"].is_null());
        let (_, _, changed, _) = source(&[(0, TARGET), (100000, TARGET)], 0);
        assert!(!preview.is_current(&session, &profile, &changed, &request));
    }
}
