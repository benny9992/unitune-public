//! Fresh single-cell working-baseline calculations. This type never grants
//! automatic merge, file publication, or native application validation authority.
use super::*;

#[derive(Debug, Clone, Copy)]
pub(super) struct Target {
    pub site: [u32; 3],
    pub baseline_native_bits: u32,
}

/// Read-only calculation bound to one immutable source and explicit working
/// baseline. Applying it requires the desktop's independent current-draft token.
#[derive(Debug, Clone)]
pub struct CellPreview {
    csv: CsvProposal,
    target: Target,
}
impl CellPreview {
    pub fn csv_cell(&self) -> &CsvCellProposal {
        &self.csv.cells[0]
    }
    pub fn site(&self) -> [u32; 3] {
        self.target.site
    }
    pub fn baseline_native_bits(&self) -> u32 {
        self.target.baseline_native_bits
    }
    pub fn total_rows(&self) -> usize {
        self.csv.total_rows
    }
    pub fn accepted(&self) -> usize {
        self.csv.accepted
    }
    pub fn rejected(&self) -> usize {
        self.csv.rejected
    }
    pub fn outside_selected_cell(&self) -> usize {
        self.total_rows() - self.accepted() - self.rejected()
    }
    pub fn csv_source(&self) -> &CsvSourceBinding {
        &self.csv.source
    }
    pub fn csv_request(&self) -> &CsvRequest {
        &self.csv.request
    }
    pub fn csv_is_current(
        &self,
        session: &CalibrationSession,
        profile: &DisplayProfile,
        log: &LogDocument,
        request: &CsvRequest,
    ) -> bool {
        self.csv.is_current(session, profile, log, request)
    }
    pub fn csv_view(&self, log: &LogDocument) -> Result<serde_json::Value, CaptureError> {
        self.csv.legacy_result_view(log)
    }
    /// Bounded native locator examples from the retained query evidence. Full
    /// contributing/rejected/clamped totals remain independent of this page.
    pub fn clamp_locators(&self) -> serde_json::Value {
        let rows=self.csv.evidence.iter().filter(|row|row.accepted && row.clamped).take(32).map(|row|serde_json::json!({"row":row.row,"source_record":row.source_record,"time_literal":row.time_literal,"site":row.site,"result_native_bits":row.result_native_bits})).collect::<Vec<_>>();
        serde_json::json!({"format":"native-csv-source-locators/v1","rows":rows,"limit":32,"retained_evidence_complete":!self.csv.evidence_truncated,"clamped_records":self.csv.clamped_records})
    }
}
pub fn preview_csv_cell(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    log: &LogDocument,
    request: &CsvRequest,
    site: [u32; 3],
    baseline_native_bits: u32,
    cancelled: impl FnMut() -> bool,
) -> Result<CellPreview, CaptureError> {
    let target = Target {
        site,
        baseline_native_bits,
    };
    let csv = calculate_csv_at(session, profile, log, request, Some(target), cancelled)?;
    if csv.cells.len() != 1 {
        return Err(error(
            "TUNING_NO_SAMPLES",
            "The selected native cell has no usable records passing the current explicit method and duration gates.",
        ));
    }
    Ok(CellPreview { csv, target })
}
pub(super) fn validate_target(
    target: Target,
    layer: u32,
    exists: bool,
) -> Result<(), CaptureError> {
    if target.site[2] != layer {
        return Err(error(
            "TUNING_LAYER",
            "The selected native site belongs to another calculation layer.",
        ));
    }
    if !exists {
        return Err(error(
            "TUNING_SITE",
            "The selected cell is not active in this native table layer.",
        ));
    }
    let baseline = f32::from_bits(target.baseline_native_bits);
    if !baseline.is_finite() || baseline <= 0. {
        return Err(error(
            "TUNING_VALUE",
            "The explicit working baseline must be positive finite native binary32.",
        ));
    }
    Ok(())
}

/// Ordinary CAN preview keeps its original packet and DBC identities, clocks
/// and complete selected calculation private. It cannot be merged automatically.
#[derive(Debug, Clone)]
pub struct CanCellPreview {
    proposal: ordinary::OrdinaryProposal,
    target: Target,
}
impl CanCellPreview {
    pub fn cell(&self) -> &ordinary::OrdinaryCellProposal {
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
    pub fn source(&self) -> &ordinary::OrdinarySourceBinding {
        self.proposal.result().source_binding()
    }
    pub fn request(&self) -> &ordinary::OrdinaryRequest {
        self.proposal.result().request()
    }
    pub fn is_current(
        &self,
        session: &CalibrationSession,
        profile: &DisplayProfile,
        capture: &ordinary::CanTuningCapture,
        request: &ordinary::OrdinaryRequest,
    ) -> bool {
        self.proposal
            .result()
            .is_current(session, profile, capture, request)
    }
    pub fn view(
        &self,
        capture: &ordinary::CanTuningCapture,
    ) -> Result<serde_json::Value, CaptureError> {
        self.proposal.result().legacy_result_view(capture)
    }
    pub fn view_with(
        &self,
        capture: &ordinary::CanTuningCapture,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<serde_json::Value, CaptureError> {
        self.proposal
            .result()
            .legacy_result_view_with(capture, cancelled)
    }
    pub fn clamp_locators(
        &self,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<serde_json::Value, CaptureError> {
        let mut rows = Vec::new();
        if self.proposal.result().clamped_records() > 0 {
            for row in self.proposal.decisions().iter() {
                if cancelled() {
                    return Err(error("TUNING_RETIRED", "CAN clamp evidence cancelled."));
                }
                let row = row?;
                if row.accepted() && row.clamped() {
                    let frame = self.proposal.capture().frame(row.anchor_frame())?;
                    rows.push(serde_json::json!({"row":row.ordinal(),"frame_index":row.anchor_frame(),"line_number":frame.line_number,"byte_offset":frame.byte_offset,"time_literal":frame.time.literal,"clock_id":frame.clock_id,"bus":frame.bus,"site":row.site(),"result_native_bits":row.result_native_bits()}));
                    if rows.len() == 32 {
                        break;
                    }
                }
            }
        }
        Ok(
            serde_json::json!({"format":"native-can-source-locators/v1","rows":rows,"limit":32,"retained_evidence_complete":true,"clamped_records":self.proposal.result().clamped_records()}),
        )
    }
}
pub fn preview_can_cell(
    session: &CalibrationSession,
    profile: &DisplayProfile,
    capture: &ordinary::CanTuningCapture,
    request: &ordinary::OrdinaryRequest,
    site: [u32; 3],
    baseline_native_bits: u32,
    cancelled: impl FnMut() -> bool,
) -> Result<CanCellPreview, CaptureError> {
    let target = Target {
        site,
        baseline_native_bits,
    };
    let (proposal, _) = ordinary::calculation::calculate_can_at(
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
            "The selected native cell has no usable ordinary lambda anchors passing the current explicit method and duration gates.",
        ));
    }
    Ok(CanCellPreview { proposal, target })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn log(rows: &str) -> LogDocument {
        LogDocument::from_motec_csv(format!("Format,MoTeC CSV File\nTime,Engine Speed,Inlet Manifold Pressure,Exhaust Lambda Normalised,Fuel Mixture Aim,Coolant Temperature,Engine Run Time,Engine Overrun State\ns,rpm,kPa,LA,LA,C,s,\n{rows}").as_bytes(),"SYNTHETIC-cell-preview.csv").unwrap()
    }
    fn request(log: &LogDocument) -> CsvRequest {
        CsvRequest {
            bindings: suggested_bindings(log),
            layer_index: 1,
            minimum_residence_tenths: 0,
        }
    }
    #[test]
    fn fresh_csv_preview_uses_working_baseline_and_one_target_without_rebinding_source() {
        let (session, profile) = super::super::tests::source();
        let log = log("0,0,0,1.5,1,80,7,0\n0.1,500,100,1.5,1,80,7,0\n0.2,0,0,,1,80,7,0\n");
        let request = request(&log);
        let automatic = calculate_csv(&session, &profile, &log, &request, || false).unwrap();
        let preview = preview_csv_cell(
            &session,
            &profile,
            &log,
            &request,
            [0, 0, 1],
            0.95f32.to_bits(),
            || false,
        )
        .unwrap();
        assert_eq!(preview.csv_cell().suggested_percent, "142.5");
        assert_eq!(preview.csv_cell().before_native_bits, 0.95f32.to_bits());
        assert_eq!(
            (
                preview.total_rows(),
                preview.accepted(),
                preview.rejected(),
                preview.outside_selected_cell()
            ),
            (3, 1, 1, 1)
        );
        assert_eq!(preview.csv_cell().site, [0, 0, 1]);
        assert_eq!(automatic.cells()[0].suggested_percent, "75.0");
        assert!(preview.csv_is_current(&session, &profile, &log, &request));
        assert!(session.changes().is_empty());
        let view = preview.csv_view(&log).unwrap();
        assert_eq!(view["cells"][0]["before_percent"], "95.0");
        assert_eq!(view["cells"][0]["suggested_percent"], "142.5");
    }
    #[test]
    fn selected_csv_cell_requires_valid_target_baseline_samples_and_exact_residence() {
        let (session, profile) = super::super::tests::source();
        let log = log("0,0,0,1.5,1,80,7,0\n");
        let mut request = request(&log);
        for (site, bits, code) in [
            ([99, 0, 1], 0.8f32.to_bits(), "TUNING_SITE"),
            ([0, 0, 0], 0.8f32.to_bits(), "TUNING_LAYER"),
            ([0, 0, 1], f32::NAN.to_bits(), "TUNING_VALUE"),
            ([1, 0, 1], 0.8f32.to_bits(), "TUNING_NO_SAMPLES"),
        ] {
            assert_eq!(
                preview_csv_cell(&session, &profile, &log, &request, site, bits, || false)
                    .unwrap_err()
                    .code,
                code
            );
        }
        request.minimum_residence_tenths = 1;
        assert_eq!(
            preview_csv_cell(
                &session,
                &profile,
                &log,
                &request,
                [0, 0, 1],
                0.8f32.to_bits(),
                || false
            )
            .unwrap_err()
            .code,
            "TUNING_NO_SAMPLES"
        );
        assert_eq!(
            preview_csv_cell(
                &session,
                &profile,
                &log,
                &request,
                [0, 0, 1],
                0.8f32.to_bits(),
                || true
            )
            .unwrap_err()
            .code,
            "TUNING_RETIRED"
        );
    }
    #[test]
    fn selected_csv_median_uses_each_record_and_preserves_native_baseline_beyond_display_rounding()
    {
        let (session, profile) = super::super::tests::source();
        let capture = log("0,0,0,1,1,80,7,0\n0.1,0,0,1,0.5,80,7,0\n0.2,500,100,,1,80,7,0\n");
        let req = request(&capture);
        let preview = preview_csv_cell(
            &session,
            &profile,
            &capture,
            &req,
            [0, 0, 1],
            0.95f32.to_bits(),
            || false,
        )
        .unwrap();
        assert_eq!(preview.csv_cell().suggested_percent, "142.5");
        assert_eq!(
            (
                preview.csv_cell().normalised_lambda,
                preview.csv_cell().mixture_aim
            ),
            (1.0, 0.75)
        );
        assert_eq!(preview.rejected(), 1);
        assert!(
            preview
                .csv
                .excluded_cells
                .values()
                .all(|sites| sites.keys().all(|site| *site == [0, 0, 1]))
        );
        let one = log("0,0,0,1.5,1,80,7,0\n");
        let request = request(&one);
        let exact = preview_csv_cell(
            &session,
            &profile,
            &one,
            &request,
            [0, 0, 1],
            0.3125f32.to_bits(),
            || false,
        )
        .unwrap();
        assert_eq!(exact.csv_cell().suggested_percent, "46.9");
        assert_eq!(
            exact.csv_view(&one).unwrap()["cells"][0]["before_percent"],
            "31.3"
        );
        assert_eq!(exact.baseline_native_bits(), 0.3125f32.to_bits());
        assert!(!preview.csv_is_current(&session, &profile, &one, &request));
    }
    const DBC:&[u8]=b"VERSION \"SYNTHETIC cell preview\"\nBO_ 1600 Engine: 8 ECU\n SG_ Engine_Speed : 7|16@0+ (1,0) [0|65535] \"RPM\" ECU\n SG_ Inlet_Manifold_Pressure : 23|16@0+ (0.1,0) [0|6553.5] \"kPa\" ECU\n SG_ Coolant_Temperature : 39|16@0+ (0.1,0) [0|6553.5] \"C\" ECU\n SG_ Engine_Run_Time : 55|16@0+ (0.001,0) [0|65.535] \"s\" ECU\nBO_ 1601 Aim: 8 ECU\n SG_ Engine_Overrun_State : 7|8@0+ (1,0) [0|255] \"\" ECU\n SG_ Fuel_Mixture_Aim : 23|16@0+ (0.01,0) [0|655.35] \"LA\" ECU\nBO_ 1615 Trim: 8 ECU\n SG_ Fuel_Closed_Loop_Ctrl_Bk_1_Trim : 23|8@0+ (0.005,0) [0|1.275] \"ratio\" ECU\nBO_ 1617 Lambda: 8 ECU\n SG_ Exhaust_Lambda : 7|8@0+ (0.01,0) [0|2.55] \"LA\" ECU\n";
    const CAN:&[u8]=b"(1) can0 640#0000000003202710\n(1.1) can0 641#0000006400000000\n(1.2) can0 64F#0000D20000000000\n(101) can0 651#6E00000000000000\n(101.5) can0 640#01F403E803202710\n(102) can0 651#6E00000000000000\n(102.5) can0 640#0000000003202710\n(103) can0 651#FF00000000000000\n";
    #[test]
    fn clamp_examples_remain_bounded_native_source_locators_with_raw_result_bits() {
        let (session, profile) = super::super::tests::source();
        let csv = log("0,0,0,1.5,0.2,80,7,0\n");
        let request = request(&csv);
        let preview = preview_csv_cell(
            &session,
            &profile,
            &csv,
            &request,
            [0, 0, 1],
            0.95f32.to_bits(),
            || false,
        )
        .unwrap();
        let locators = preview.clamp_locators();
        assert_eq!(locators["clamped_records"], 1);
        assert_eq!(locators["rows"][0]["result_native_bits"], 2.0f32.to_bits());
        assert_eq!(locators["rows"][0]["time_literal"], "0");
        assert_eq!(locators["retained_evidence_complete"], true);
        let raw = std::str::from_utf8(CAN)
            .unwrap()
            .replace("641#0000006400000000", "641#0000001400000000");
        let capture = ordinary::CanTuningCapture::from_bytes_with(
            raw.as_bytes(),
            "SYNTHETIC-clamp.log",
            false,
            DBC,
            &|| false,
        )
        .unwrap();
        let request = ordinary::OrdinaryRequest {
            bindings: ordinary::suggested_can_bindings(&capture),
            layer_index: 1,
            minimum_residence_tenths: 0,
        };
        let preview = preview_can_cell(
            &session,
            &profile,
            &capture,
            &request,
            [0, 0, 1],
            0.8f32.to_bits(),
            || false,
        )
        .unwrap();
        let locators = preview.clamp_locators(|| false).unwrap();
        assert_eq!(locators["clamped_records"], 1);
        assert_eq!(locators["rows"][0]["line_number"], 4);
        assert_eq!(locators["rows"][0]["time_literal"], "101");
        assert_eq!(locators["rows"][0]["result_native_bits"], 2.0f32.to_bits());
    }
    #[test]
    fn fresh_can_preview_uses_working_binary32_baseline_original_async_alignment_and_exact_target()
    {
        let (session, profile) = super::super::tests::source();
        let capture = ordinary::CanTuningCapture::from_bytes_with(
            CAN,
            "SYNTHETIC-preview.log",
            false,
            DBC,
            &|| false,
        )
        .unwrap();
        let request = ordinary::OrdinaryRequest {
            bindings: ordinary::suggested_can_bindings(&capture),
            layer_index: 1,
            minimum_residence_tenths: 0,
        };
        let automatic =
            ordinary::calculate_can(&session, &profile, &capture, &request, || false).unwrap();
        let preview = preview_can_cell(
            &session,
            &profile,
            &capture,
            &request,
            [0, 0, 1],
            0.8f32.to_bits(),
            || false,
        )
        .unwrap();
        assert_eq!(preview.cell().suggested_percent, "92.4");
        assert_eq!(preview.cell().before_native_bits, 0.8f32.to_bits());
        assert_eq!(
            (
                preview.total_rows(),
                preview.accepted(),
                preview.rejected(),
                preview.outside_selected_cell()
            ),
            (3, 1, 1, 1)
        );
        assert_eq!(automatic.result().cells()[0].suggested_percent, "57.7");
        assert!(preview.is_current(&session, &profile, &capture, &request));
        assert_eq!(
            preview.view(&capture).unwrap()["cells"][0]["before_percent"],
            "80.0"
        );
        assert!(session.changes().is_empty());
    }
}
