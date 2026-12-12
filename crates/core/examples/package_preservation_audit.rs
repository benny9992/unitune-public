//! Explicit local characterization lane. No private fixture is embedded or distributed.
use ecuworkbench_core::package_inspection::{PreservedPackage, compare_packages};
use serde_json::json;
use std::path::Path;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 2 {
        return Err("Use inspect INPUT | compare BEFORE AFTER | copy INPUT NEW_OUTPUT".into());
    }
    let a = PreservedPackage::load_file(&args[1])?;
    match args[0].as_str() {
        "inspect" if args.len() == 2 => println!(
            "{}",
            json!({"sha256":a.inspection().sha256,"bytes":a.source_bytes().len(),"tables":a.inspection().tables.len(),"parameters":a.inspection().parameters.len(),"resources":a.inspection().parameters.iter().filter(|p|p.native_type=="resource-record").count(),"issues":a.inspection().issues})
        ),
        "copy" if args.len() == 3 => {
            let receipt = a.export_unchanged_with(Path::new(&args[2]), &|| false)?;
            let b = PreservedPackage::load_file(&args[2])?;
            assert_eq!(a.source_bytes(), b.source_bytes());
            assert!(compare_packages(a.inspection(), b.inspection())?.file_equal);
            println!(
                "{}",
                json!({"path":receipt.path,"sha256":receipt.sha256,"bytes":receipt.bytes,"readback_verified":receipt.readback_verified,"exact_copy":true})
            );
        }
        "compare" if args.len() == 3 => {
            let b = PreservedPackage::load_file(&args[2])?;
            let d = compare_packages(a.inspection(), b.inspection())?;
            a.check_source_with(&|| false)?;
            b.check_source_with(&|| false)?;
            let parameter_changes = d.parameter_changes.iter().map(|p|json!({"name":p.name,"before":p.before.as_ref().map(|p|json!({"type":p.native_type,"base":p.base,"offset":p.offset,"bytes":p.bytes,"declaration":p.declaration_sha256})),"after":p.after.as_ref().map(|p|json!({"type":p.native_type,"base":p.base,"offset":p.offset,"bytes":p.bytes,"declaration":p.declaration_sha256}))})).collect::<Vec<_>>();
            let table_changes = d.table_changes.iter().map(|p|json!({"table":p.table,"part":p.part,"index":p.index,"coordinates":p.coordinates,"before":p.before,"after":p.after})).collect::<Vec<_>>();
            let byte_changes = d.byte_changes.iter().map(|p|json!({"region":p.region,"base":p.base,"offset":p.offset,"before":p.before,"after":p.after})).collect::<Vec<_>>();
            let record_changes = d.record_changes.iter().map(|p|json!({"path":p.path,"role":p.role,"before":p.before.as_ref().map(|r|json!({"kind":r.kind,"header":r.header,"sha256":r.sha256,"bytes":r.byte_len})),"after":p.after.as_ref().map(|r|json!({"kind":r.kind,"header":r.header,"sha256":r.sha256,"bytes":r.byte_len}))})).collect::<Vec<_>>();
            println!(
                "{}",
                json!({"before":a.inspection().sha256,"after":b.inspection().sha256,"file_equal":d.file_equal,"schema_changed":d.schema_changed,"parameter_changes":parameter_changes,"table_words":d.table_changes.len(),"table_changes":table_changes,"byte_changes":byte_changes,"record_changes":record_changes,"raw_non_table_bytes":d.summary.unmapped_bytes,"flag_bytes":d.summary.flag_bytes,"records":d.record_changes.len()})
            );
        }
        _ => return Err("Use inspect INPUT | compare BEFORE AFTER | copy INPUT NEW_OUTPUT".into()),
    }
    Ok(())
}
