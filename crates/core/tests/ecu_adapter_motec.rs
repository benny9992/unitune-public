use std::collections::BTreeMap;

use ecuworkbench_core::{
    CalibrationDocument, CalibrationSession,
    ecu::{
        AdapterRegistry, Detection, EcuErrorKind, SourceBytes, TableDraft, TableId, TuneDocument,
        motec_m1,
    },
    package_units::PackageUnits,
};
#[allow(dead_code)]
#[path = "support/synthetic_package.rs"]
mod synthetic;

const VE: &str = "item:Alternative%20Fuel.Mixture%20Aim";
// A complete 2 x 3 x 2 stored grid whose third pressure row is a reset tail.
const TUNE: &str = r#"<Configuration Synthetic="true"><Group Name=""><Table Name="Alternative Fuel.Mixture Aim"><X><Cells Type="f32" Unit="deg/s"><Cell Site="0,0,0">3000</Cell><Cell Site="1,0,0">6000</Cell></Cells></X><Y><Cells Type="f32" Unit="Pa"><Cell Site="0,0,0">100000</Cell><Cell Site="0,1,0">200000</Cell><Cell Site="0,2,0">0</Cell></Cells></Y><Z><Cells Type="enum" Unit=""><Cell Site="0,0,0">0</Cell><Cell Site="0,0,1">1</Cell></Cells></Z><Body><Cells Type="f32" Unit="LA"><Cell Site="0,0,0">.81</Cell><Cell Site="1,0,0">.82</Cell><Cell Site="0,1,0">.83</Cell><Cell Site="1,1,0">.84</Cell><Cell Site="0,2,0">.85</Cell><Cell Site="1,2,0">.86</Cell><Cell Site="0,0,1">.91</Cell><Cell Site="1,0,1">.92</Cell><Cell Site="0,1,1">.93</Cell><Cell Site="1,1,1">.94</Cell><Cell Site="0,2,1">.95</Cell><Cell Site="1,2,1">.96</Cell></Cells></Body></Table></Group></Configuration>"#;

fn open(with_package: bool) -> (Vec<u8>, Box<dyn TuneDocument>) {
    let tune = TUNE.as_bytes().to_vec();
    let package = synthetic::package_from_xml(&synthetic::alternative_mixture_definition());
    let mut sources = vec![SourceBytes {
        key: "tune",
        file_name: "SYNTHETIC-fuel.m1cfg",
        bytes: &tune,
    }];
    if with_package {
        sources.push(SourceBytes {
            key: "package",
            file_name: "SYNTHETIC.m1pkg",
            bytes: &package,
        });
    }
    let document = AdapterRegistry::builtin()
        .find(motec_m1::ID)
        .expect("built-in MoTeC adapter")
        .open(&sources)
        .expect("synthetic tune opens");
    (tune, document)
}

fn draft(changes: &[([u64; 3], &str)]) -> TableDraft {
    TableDraft {
        table: TableId::new(VE),
        changes: changes
            .iter()
            .map(|(site, value)| (*site, (*value).to_owned()))
            .collect(),
    }
}

#[test]
fn detection_needs_the_configuration_root_for_an_exact_match() {
    let registry = AdapterRegistry::builtin();
    let tune = TUNE.as_bytes().to_vec();
    let found = registry.detect("tune.m1cfg", &tune[..64]);
    assert_eq!(found[0].0.descriptor().id, motec_m1::ID);
    assert_eq!(found[0].1, Detection::Match);
    assert_eq!(
        registry.detect("tune.xml", &tune[..64])[0].1,
        Detection::Possible
    );
    assert_eq!(
        registry.detect("pkg.m1pkg-archive", &[0, 1])[0].1,
        Detection::Possible
    );
}

#[test]
fn package_tables_use_the_existing_units_active_size_and_labels() {
    let (tune, document) = open(true);
    let direct = CalibrationDocument::load(&tune, "SYNTHETIC-fuel.m1cfg").unwrap();
    let profile = PackageUnits::from_bytes(
        &synthetic::package_from_xml(&synthetic::alternative_mixture_definition()),
        "SYNTHETIC.m1pkg",
    )
    .unwrap()
    .bind(&direct)
    .unwrap();
    let item = direct.items().iter().find(|item| item.id() == VE).unwrap();
    let shape = profile.active_shape(&direct, VE).unwrap();

    let summary = document
        .tables()
        .into_iter()
        .find(|table| table.id.as_str() == VE)
        .unwrap();
    assert!(summary.edit.is_editable());
    assert_eq!(summary.group, ["Alternative Fuel"]);
    assert_eq!(summary.name, "Mixture Aim");
    assert_eq!(summary.unit, "LA");

    let table = document.table(&TableId::new(VE)).unwrap();
    table.validate().unwrap();
    assert_eq!(table.shape(), [2, 2, 2], "the reset tail row is hidden");
    assert!(
        table
            .notes
            .iter()
            .any(|(key, value)| key == "stored_size" && value == "2 x 3 x 2")
    );
    for (index, axis) in shape.axes.iter().enumerate() {
        if let Some(axis) = axis {
            assert_eq!(table.shape()[index], axis.sites.len());
        }
    }
    assert_eq!(table.axes[0].name, "Engine Speed");
    assert_eq!(table.axes[0].unit, "rpm");
    let mut shown = 0;
    for cell in item.cells() {
        let site = cell.coordinates().map(u64::from);
        if let Some(found) = table.cell(site) {
            shown += 1;
            assert_eq!(found.text, profile.table_label(cell, cell.original_text()));
            assert_eq!(found.editable, cell.is_editable());
            assert!(found.native.is_some());
        }
    }
    assert_eq!(shown, table.cells.len());
    assert_eq!(
        document.identity().source_sha256,
        direct.source_hash().to_owned()
    );
    assert!(document.capabilities().edit_tables.is_available());
    assert!(!document.capabilities().any_connected());
}

#[test]
fn export_equals_the_existing_session_and_no_change_is_byte_identical() {
    let (tune, document) = open(true);
    let unchanged = document.export("m1cfg", &[]).unwrap();
    assert_eq!(unchanged.bytes, tune);
    assert_eq!(unchanged.changed_cells, 0);

    let direct = CalibrationDocument::load(&tune, "SYNTHETIC-fuel.m1cfg").unwrap();
    let profile = PackageUnits::from_bytes(
        &synthetic::package_from_xml(&synthetic::alternative_mixture_definition()),
        "SYNTHETIC.m1pkg",
    )
    .unwrap()
    .bind(&direct)
    .unwrap();
    let item = direct.items().iter().find(|item| item.id() == VE).unwrap();
    let cell = item
        .cells()
        .iter()
        .find(|cell| cell.coordinates() == [1, 0, 0])
        .unwrap();
    let stored = profile.native_input(cell, "0.95").unwrap();
    let mut session = CalibrationSession::new(direct.clone());
    assert!(session.stage(cell.id(), &stored).unwrap());

    let output = document
        .export("m1cfg", &[draft(&[([1, 0, 0], "0.95")])])
        .unwrap();
    assert_eq!(output.bytes, session.build_export().unwrap());
    assert_eq!(output.changed_cells, 1);
    assert_ne!(output.bytes, tune);
    assert_eq!(
        document
            .normalize(&TableId::new(VE), [1, 0, 0], "0.95")
            .unwrap(),
        profile.table_label(cell, &stored)
    );
}

#[test]
fn a_tagged_cell_is_edited_like_any_other_and_keeps_its_tag() {
    let tune = TUNE
        .replace(
            "<Cell Site=\"1,0,0\">.82</Cell>",
            "<Cell Site=\"1,0,0\" State=\"4\">.82</Cell>",
        )
        .into_bytes();
    assert_ne!(tune, TUNE.as_bytes());
    // The older path still treats it as inspection-only.
    let direct = CalibrationDocument::load(&tune, "SYNTHETIC-fuel.m1cfg").unwrap();
    let flagged = |document: &CalibrationDocument| {
        let item = document
            .items()
            .iter()
            .find(|item| item.id() == VE)
            .unwrap();
        item.cells()
            .iter()
            .find(|cell| cell.coordinates() == [1, 0, 0])
            .unwrap()
            .is_editable()
    };
    assert!(!flagged(&direct));

    let package = synthetic::package_from_xml(&synthetic::alternative_mixture_definition());
    let document = AdapterRegistry::builtin()
        .find(motec_m1::ID)
        .unwrap()
        .open(&[
            SourceBytes {
                key: "tune",
                file_name: "SYNTHETIC-fuel.m1cfg",
                bytes: &tune,
            },
            SourceBytes {
                key: "package",
                file_name: "SYNTHETIC.m1pkg",
                bytes: &package,
            },
        ])
        .unwrap();
    let table = document.table(&TableId::new(VE)).unwrap();
    assert!(table.cell([1, 0, 0]).unwrap().editable);
    let output = document
        .export("m1cfg", &[draft(&[([1, 0, 0], "0.95")])])
        .unwrap();
    assert_eq!(output.changed_cells, 1);
    let text = String::from_utf8(output.bytes).unwrap();
    assert!(
        text.contains("<Cell Site=\"1,0,0\" State=\"4\">"),
        "the tag stays"
    );
    assert!(!text.contains("State=\"4\">.82<"), "the value changed");
}

#[test]
fn single_settings_are_listed_beside_the_tables_and_a_number_can_be_changed() {
    let tune = TUNE
        .replace(
            "<Group Name=\"\">",
            "<Group Name=\"\"><Parameter Name=\"Fuel.Pump.Prime.Value\"><Cell Type=\"f32\" Unit=\"s\">3.00000000000000000e+00</Cell></Parameter><Parameter Name=\"Fuel.Film.Mode\"><Cell Type=\"enum\">Enabled</Cell></Parameter><Parameter Name=\"Engine.Cylinders\"><Cell Type=\"u32\">0x06</Cell></Parameter><Parameter Name=\"Engine.Cylinder 1.Bank\"><Cell Type=\"s32\">1</Cell></Parameter><Parameter Name=\"Boost.Normal Output Resource.Value\"><Cell Type=\"enum\">Not in Use</Cell></Parameter>",
        )
        .into_bytes();
    let document = AdapterRegistry::builtin()
        .find(motec_m1::ID)
        .unwrap()
        .open(&[SourceBytes {
            key: "tune",
            file_name: "SYNTHETIC-fuel.m1cfg",
            bytes: &tune,
        }])
        .unwrap();
    let singles: Vec<_> = document
        .tables()
        .into_iter()
        .filter(|table| table.single)
        .collect();
    assert_eq!(
        singles
            .iter()
            .map(|table| table.name.as_str())
            .collect::<Vec<_>>(),
        ["Value", "Mode", "Cylinders", "Bank"],
        "a hardware assignment belongs to the input and output list"
    );
    let (prime, mode) = (&singles[0], &singles[1]);
    assert_eq!(prime.group, ["Fuel", "Pump", "Prime"]);
    assert_eq!(prime.unit, "s");
    assert!(prime.edit.is_editable());
    assert!(
        !mode.edit.is_editable(),
        "a choice needs the package that lists what it takes"
    );
    assert!(document.choices(&mode.id).is_empty());

    let table = document.table(&prime.id).unwrap();
    assert_eq!(table.shape(), [1, 1, 1]);
    assert_eq!(table.cells[0].text, "3");
    assert_eq!(
        document.normalize(&prime.id, [0; 3], " 4.5 ").unwrap(),
        "4.5"
    );
    assert!(document.normalize(&prime.id, [0; 3], "soon").is_err());
    assert!(document.normalize(&prime.id, [1, 0, 0], "4").is_err());
    assert!(document.normalize(&mode.id, [0; 3], "Enabled").is_err());

    // Whole numbers: shown as a count, written as a tune file writes them.
    let (cylinders, bank) = (&singles[2], &singles[3]);
    assert!(cylinders.edit.is_editable() && bank.edit.is_editable());
    assert_eq!(document.table(&cylinders.id).unwrap().cells[0].text, "6");
    assert_eq!(document.normalize(&cylinders.id, [0; 3], "8").unwrap(), "8");
    assert!(document.normalize(&cylinders.id, [0; 3], "-1").is_err());
    assert!(document.normalize(&cylinders.id, [0; 3], "6.5").is_err());
    assert_eq!(document.normalize(&bank.id, [0; 3], "-2").unwrap(), "-2");

    let draft = |table: &ecuworkbench_core::ecu::TableSummary, value: &str| TableDraft {
        table: table.id.clone(),
        changes: BTreeMap::from([([0; 3], value.to_owned())]),
    };
    let output = document
        .export(
            "m1cfg",
            &[
                draft(prime, "4.5"),
                draft(cylinders, "300"),
                draft(bank, "2"),
            ],
        )
        .unwrap();
    assert_eq!(output.changed_cells, 3);
    let before = String::from_utf8(tune).unwrap();
    assert_eq!(
        String::from_utf8(output.bytes).unwrap(),
        before
            .replace("3.00000000000000000e+00", "4.5")
            .replace("0x06", "0x012C")
            .replace("\"s32\">1<", "\"s32\">2<")
    );
}

#[test]
fn resource_settings_are_listed_as_inputs_and_outputs() {
    let (_, plain) = open(true);
    assert!(
        plain.io().is_none(),
        "a tune with no resource settings has no I/O list"
    );
    let tune = TUNE
        .replace(
            "<Group Name=\"\">",
            "<Group Name=\"\"><Parameter Name=\"Boost.Normal Output Resource.Value\"><Cell Type=\"enum\">Half Bridge Output 3</Cell></Parameter><Parameter Name=\"Coolant.Temperature.Sensor.Resource.Value\"><Cell Type=\"enum\">Not in Use</Cell></Parameter>",
        )
        .into_bytes();
    assert_ne!(tune, TUNE.as_bytes());
    let document = AdapterRegistry::builtin()
        .find(motec_m1::ID)
        .unwrap()
        .open(&[SourceBytes {
            key: "tune",
            file_name: "SYNTHETIC-fuel.m1cfg",
            bytes: &tune,
        }])
        .unwrap();
    let map = document.io().expect("resource settings make an I/O list");
    let names: Vec<(&str, &str, bool)> = map
        .functions
        .iter()
        .map(|function| {
            (
                function.name.as_str(),
                function.assigned.as_str(),
                function.in_use,
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("Boost Normal Output", "Half Bridge Output 3", true),
            ("Coolant Temperature Sensor", "Not in Use", false),
        ]
    );
    use ecuworkbench_core::ecu::IoDirection;
    assert_eq!(map.functions[0].direction, IoDirection::Output);
    assert_eq!(map.functions[1].direction, IoDirection::Input);
    // Pins need the ECU model, which only the package states.
    assert!(map.pins.is_empty() && map.functions[0].pin.is_none());
}

#[test]
fn an_assignment_label_is_staged_and_written_in_place() {
    let tune = TUNE
        .replace(
            "<Group Name=\"\">",
            "<Group Name=\"\"><Parameter Name=\"Boost.Normal Output Resource.Value\"><Cell Type=\"enum\"><![CDATA[Half Bridge Output 3]]></Cell></Parameter>",
        )
        .into_bytes();
    let document = CalibrationDocument::load(&tune, "SYNTHETIC-fuel.m1cfg").unwrap();
    let cell = document
        .items()
        .iter()
        .find(|item| item.name() == "Boost.Normal Output Resource.Value")
        .unwrap()
        .cells()[0]
        .id()
        .to_owned();
    let mut session = CalibrationSession::new(document);
    assert!(session.stage_enum(&cell, "Bad <label>").is_err());
    assert!(
        !session.stage_enum(&cell, "Half Bridge Output 3").unwrap(),
        "no change"
    );
    assert!(session.stage_enum(&cell, "Half Bridge Output 5").unwrap());
    let output = String::from_utf8(session.build_export().unwrap()).unwrap();
    let original = String::from_utf8(tune).unwrap();
    assert_eq!(
        output,
        original.replace("Half Bridge Output 3", "Half Bridge Output 5"),
        "only the label changes"
    );
    // A number cell does not take a label.
    let number = session
        .document()
        .items()
        .iter()
        .find(|item| item.id() == VE)
        .unwrap()
        .cells()[0]
        .id()
        .to_owned();
    assert!(session.stage_enum(&number, "Half Bridge Output 5").is_err());
}

#[test]
fn invalid_requests_fail_whole() {
    let (_, document) = open(true);
    let ve = TableId::new(VE);
    for drafts in [
        vec![draft(&[([1, 0, 0], "0.95"), ([99, 0, 0], "50")])],
        vec![draft(&[([1, 0, 0], "0.95"), ([0, 0, 0], "99")])],
        vec![draft(&[([1, 0, 0], "abc")])],
        vec![TableDraft {
            table: TableId::new("item:Missing"),
            changes: BTreeMap::new(),
        }],
    ] {
        assert_eq!(
            document.export("m1cfg", &drafts).unwrap_err().kind,
            EcuErrorKind::Invalid
        );
    }
    assert_eq!(
        document.export("csv", &[]).unwrap_err().kind,
        EcuErrorKind::Invalid
    );
    assert_eq!(
        document.normalize(&ve, [99, 0, 0], "50").unwrap_err().kind,
        EcuErrorKind::Invalid
    );
}

#[test]
fn without_a_package_every_table_is_view_only_as_stored() {
    let (tune, document) = open(false);
    let capabilities = document.capabilities();
    assert!(!capabilities.edit_tables.is_available());
    assert!(!capabilities.export.is_available());
    let tables = document.tables();
    assert!(!tables.is_empty());
    assert!(tables.iter().all(|table| !table.edit.is_editable()));
    let summary = tables.iter().find(|t| t.id.as_str() == VE).unwrap();
    assert!(!summary.edit.is_editable());
    // A sparse stored table cannot be drawn as a grid; a complete one is shown
    // as stored, with nothing editable.
    let mut shown = 0;
    for summary in &tables {
        match document.table(&summary.id) {
            Ok(table) => {
                shown += 1;
                assert!(table.cells.iter().all(|cell| !cell.editable));
            }
            Err(error) => assert_eq!(error.kind, EcuErrorKind::Unavailable),
        }
    }
    assert!(shown > 0);
    assert_eq!(
        document
            .normalize(&summary.id, [0, 0, 0], "50")
            .unwrap_err()
            .kind,
        EcuErrorKind::Unavailable
    );
    assert_eq!(
        document
            .export("m1cfg", &[draft(&[([0, 0, 0], "50")])])
            .unwrap_err()
            .kind,
        EcuErrorKind::Unavailable
    );
    assert_eq!(document.export("m1cfg", &[]).unwrap().bytes, tune);
}
