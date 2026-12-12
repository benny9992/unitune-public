//! Opt-in, read-only decoder diagnostics. Does not grant tuning eligibility.
use ecuworkbench_core::log::can::{CanDocument, DbcDocument};
use serde_json::json;
use std::{collections::BTreeMap, fs};
#[test]
#[ignore = "Requires explicit private CAN_AUDIT_LOG, CAN_AUDIT_DBC and CAN_AUDIT_OUTPUT"]
fn production_decoder_coolant_and_required_channels() {
    let log = std::env::var("CAN_AUDIT_LOG").unwrap();
    let dbc_path = std::env::var("CAN_AUDIT_DBC").unwrap();
    let output = std::env::var("CAN_AUDIT_OUTPUT").unwrap();
    let dbc = DbcDocument::from_bytes_with(&fs::read(&dbc_path).unwrap(), &|| false).unwrap();
    let capture =
        CanDocument::from_reader_with(fs::File::open(&log).unwrap(), log.clone(), true, &|| false)
            .unwrap();
    let names = [
        "Engine_Speed",
        "Inlet_Manifold_Pressure",
        "Exhaust_Lambda",
        "Fuel_Mixture_Aim",
        "Fuel_Closed_Loop_Ctrl_Bk_1_Trim",
        "Coolant_Temperature",
        "Engine_Run_Time",
        "Engine_Overrun_State",
    ];
    let mut stats = BTreeMap::<String, (u64, u64, f64, f64, u64, u64)>::new();
    let mut frames = 0u64;
    for frame in capture.frames_with().unwrap() {
        let frame = frame.unwrap();
        frames += 1;
        for name in names {
            if let Some(value) = dbc.decode_signal(&frame, name) {
                let key = format!(
                    "{}|{}|0x{:X}|{}",
                    value.name, frame.bus, frame.frame_id, value.unit
                );
                let row =
                    stats
                        .entry(key)
                        .or_insert((0, 0, f64::INFINITY, f64::NEG_INFINITY, 0, 0));
                row.0 += 1;
                if let Some(v) = value.value.filter(|v| v.is_finite()) {
                    row.2 = row.2.min(v);
                    row.3 = row.3.max(v);
                    if v == 0. {
                        row.4 += 1;
                    }
                    if name == "Coolant_Temperature" && (60.0..=100.0).contains(&v) {
                        row.5 += 1;
                    }
                } else {
                    row.1 += 1;
                }
            }
        }
    }
    let rows:Vec<_>=stats.into_iter().map(|(channel,(count,nonfinite,min,max,zero,coolant_in_legacy_window))|
        json!({"channel":channel,"count":count,"nonfinite":nonfinite,"min":min,"max":max,"zero":zero,"coolant_in_legacy_window":coolant_in_legacy_window})).collect();
    let report = json!({"scope":"Production CAN reader and exact named DBC decoder; channel-wise statistics, not per-anchor eligibility or physical validity","log":log,"dbc":dbc_path,"dbc_sha256":dbc.source_hash(),"frames":frames,"channels":rows});
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .unwrap();
    use std::io::Write;
    file.write_all(serde_json::to_string_pretty(&report).unwrap().as_bytes())
        .unwrap();
    println!("{report}");
}
