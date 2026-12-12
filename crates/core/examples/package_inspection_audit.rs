//! Explicit private-fixture lane; default tests contain no vendor package data.
use ecuworkbench_core::package_inspection::{PackageInspection, compare_packages};
fn main() {
    let paths = std::env::args_os().skip(1).collect::<Vec<_>>();
    assert_eq!(
        paths.len(),
        3,
        "Pass baseline-b, edited-cell and GPR archive paths"
    );
    let a = PackageInspection::load_file(&paths[0]).unwrap();
    let b = PackageInspection::load_file(&paths[1]).unwrap();
    let gpr = PackageInspection::load_file(&paths[2]).unwrap();
    assert_eq!(a.tables.len(), 378);
    assert_eq!(
        a.tables.iter().map(|t| t.body.words.len()).sum::<usize>(),
        56876
    );
    assert_eq!(
        a.calibration[0].sha256,
        "03165f1f2798f62101eba20273d58617b2f1dff8ed37c655e1d6554456e21097"
    );
    assert_eq!(
        a.flags[0].sha256,
        "51351478182396a6b0c28ff41fd579e5b92e9fbacafea0809a46dfdc4e8d1b01"
    );
    assert_eq!(
        b.calibration[0].sha256,
        "4bcecfe8d82acbdd004dcc8069a18106bd027297f2f364b2ea5609d1cd959b87"
    );
    let d = compare_packages(&a, &b).unwrap();
    assert_eq!(d.summary.body_words, 2);
    assert_eq!(d.summary.axis_words, 0);
    assert_eq!(d.summary.flag_bytes, 0);
    assert_eq!(d.summary.unmapped_bytes, 0);
    assert_eq!(d.summary.metadata_records, 2);
    assert_eq!(d.summary.opaque_records, 1);
    assert_eq!(d.summary.structural_records, 0);
    assert_eq!(
        d.table_changes.iter().map(|c| c.index).collect::<Vec<_>>(),
        [0, 441]
    );
    assert_eq!(d.table_changes[1].coordinates, [0, 0, 1]);
    assert_eq!(d.table_changes[1].after, Some(0x3f7d70a4));
    assert_eq!(gpr.tables.len(), 349);
    assert_eq!(
        gpr.tables.iter().map(|t| t.body.words.len()).sum::<usize>(),
        57760
    );
    assert_eq!(
        gpr.tables
            .iter()
            .flat_map(|t| &t.axes)
            .filter_map(|a| a.values.as_ref())
            .map(|v| v.words.len())
            .sum::<usize>(),
        5249
    );
    assert_eq!(
        gpr.calibration[0].sha256,
        "3121e76a765c2961ddd7eb50ac919681ef8a077e88e4f7ebdeb5134664564bde"
    );
    assert_eq!(
        gpr.flags[0].sha256,
        "a3bfab1a0aeb1f5910d805cb260e5ab08f18d75e6fd0c6747a370c014a6cb366"
    );
    println!(
        "PASS Yaris378 tables/56876 body words; GPR349 tables/57760 body words; edited words0,441; all other decoded categories preserved"
    );
    println!(
        "Yaris package {} / selected {}",
        a.sha256, a.calibration[0].sha256
    );
    println!(
        "Edited package {} / selected {}",
        b.sha256, b.calibration[0].sha256
    );
    println!(
        "GPR package {} / selected {}",
        gpr.sha256, gpr.calibration[0].sha256
    );
    println!("Native difference summary: {:?}", d.summary);
}
