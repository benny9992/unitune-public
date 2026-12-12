use std::collections::BTreeMap;

use ecuworkbench_core::{
    ecu::{
        AdapterDescriptor, AdapterRegistry, Availability, Axis, AxisRole, Capabilities, Cell,
        Detection, DocumentIdentity, EcuAdapter, EcuErrorKind, EcuResult, EditPolicy, ExportFormat,
        ExportOutput, InputSlot, NOT_BUILT, Site, SourceBytes, Table, TableDraft, TableId,
        TableSummary, TuneDocument, check_inputs, haltech_txt,
    },
    haltech_txt::TxtDocument,
    offline_file,
};

const TXT: &str = "AxisChannel1: 384\nAxisBehaviour1: 1\nAxisValues1:\t0000\t2000\n\nAxisChannel2: 385\nAxisBehaviour2: 1\nAxisValues2:\t-1\t1013\t2013\n\nTableUnits: 2\n\nCellValues:\n\n00440\t441\t2000\n0\t1\t1250\n\n";

fn tune(bytes: &[u8]) -> [SourceBytes<'_>; 1] {
    [SourceBytes {
        key: "tune",
        file_name: "SYNTHETIC-base.txt",
        bytes,
    }]
}

fn open_txt() -> Box<dyn TuneDocument> {
    AdapterRegistry::builtin()
        .find(haltech_txt::ID)
        .expect("built-in TXT adapter")
        .open(&tune(TXT.as_bytes()))
        .expect("synthetic TXT opens")
}

fn base() -> TableId {
    TableId::new(haltech_txt::BASE_TABLE)
}

fn draft(changes: &[(Site, &str)]) -> TableDraft {
    TableDraft {
        table: base(),
        changes: changes
            .iter()
            .map(|(site, value)| (*site, (*value).to_owned()))
            .collect(),
    }
}

#[test]
fn txt_adapter_is_detected_by_its_signature_not_its_name() {
    let registry = AdapterRegistry::builtin();
    let found = registry.detect("anything.bin", TXT.as_bytes());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.descriptor().id, haltech_txt::ID);
    assert_eq!(found[0].1, Detection::Match);

    let with_bom = [&[0xef, 0xbb, 0xbf][..], TXT.as_bytes()].concat();
    assert_eq!(registry.detect("a.txt", &with_bom)[0].1, Detection::Match);
    assert_eq!(
        registry.detect("a.txt", &[0xff, 0xfe, b'A', 0])[0].1,
        Detection::Possible
    );
    assert!(registry.detect("a.bin", &[0xff, 0xfe, b'A', 0]).is_empty());
    assert!(
        registry
            .detect("base.txt", b"AxisChannel1: 385\n")
            .is_empty()
    );
}

#[test]
fn txt_table_matches_the_existing_reader_exactly() {
    let direct = TxtDocument::parse(TXT.as_bytes()).unwrap();
    let document = open_txt();
    let identity = document.identity();
    assert_eq!(identity.adapter, haltech_txt::ID);
    assert_eq!(identity.source_sha256, offline_file::hash(TXT.as_bytes()));

    let tables = document.tables();
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].group, ["Fuel"]);
    assert_eq!(tables[0].edit, EditPolicy::Editable);

    let table = document.table(&base()).unwrap();
    table.validate().unwrap();
    assert_eq!(table.shape(), [2, 3, 1]);
    assert_eq!(table.axes[0].labels, direct.rpm_axis);
    assert_eq!(table.axes[1].labels, direct.load_axis);
    for (x, row) in direct.rows.iter().enumerate() {
        for (y, text) in row.iter().enumerate() {
            let cell = table.cell([x as u64, y as u64, 0]).unwrap();
            assert_eq!(&cell.text, text);
            assert!(cell.editable);
        }
    }
    assert_eq!(table.cell([0, 0, 0]).unwrap().text, "44.0");
    assert_eq!(
        document.table(&TableId::new("target")).unwrap_err().kind,
        EcuErrorKind::Invalid
    );
}

#[test]
fn txt_values_use_the_existing_quantisation_and_reject_bad_sites() {
    let document = open_txt();
    assert_eq!(
        document.normalize(&base(), [0, 0, 0], "44.05").unwrap(),
        "44.1"
    );
    for (site, value) in [
        ([0, 0, 0], "200.01"),
        ([0, 0, 0], "abc"),
        ([2, 0, 0], "50"),
        ([0, 3, 0], "50"),
        ([0, 0, 1], "50"),
    ] {
        assert_eq!(
            document.normalize(&base(), site, value).unwrap_err().kind,
            EcuErrorKind::Invalid,
            "{site:?} {value}"
        );
    }
}

#[test]
fn txt_export_equals_the_existing_writer_and_counts_real_changes() {
    let direct = TxtDocument::parse(TXT.as_bytes()).unwrap();
    let document = open_txt();
    assert_eq!(document.export_formats()[0].key, "txt");

    let changes = [([0, 1, 0], "50"), ([1, 2, 0], "125.0")];
    let output = document.export("txt", &[draft(&changes)]).unwrap();
    let expected = direct
        .build_export(
            &changes
                .iter()
                .map(|(site, value)| (*site, (*value).to_owned()))
                .collect::<BTreeMap<_, _>>(),
        )
        .unwrap();
    assert_eq!(output.bytes, expected);
    assert_eq!(output.changed_cells, 1, "125.0 is the stored value");
    assert_eq!(
        String::from_utf8(output.bytes).unwrap(),
        TXT.replace("\t441\t", "\t500\t")
    );

    let unchanged = document.export("txt", &[]).unwrap();
    assert_eq!(unchanged.bytes, TXT.as_bytes());
    assert_eq!(unchanged.changed_cells, 0);
}

#[test]
fn txt_export_fails_whole_on_any_invalid_request() {
    let document = open_txt();
    let good = ([0, 1, 0], "50");
    for drafts in [
        vec![draft(&[good, ([1, 0, 0], "201")])],
        vec![draft(&[good, ([9, 0, 0], "50")])],
        vec![draft(&[good]), draft(&[([0, 1, 0], "51")])],
        vec![TableDraft {
            table: TableId::new("target"),
            changes: BTreeMap::new(),
        }],
    ] {
        assert_eq!(
            document.export("txt", &drafts).unwrap_err().kind,
            EcuErrorKind::Invalid
        );
    }
    assert_eq!(
        document
            .export("m1cfg", &[draft(&[good])])
            .unwrap_err()
            .kind,
        EcuErrorKind::Invalid
    );
}

#[test]
fn txt_inputs_are_checked_before_parsing() {
    let registry = AdapterRegistry::builtin();
    let adapter = registry.find(haltech_txt::ID).unwrap();
    let kind = |sources: &[SourceBytes<'_>]| adapter.open(sources).err().unwrap().kind;
    let one = tune(TXT.as_bytes())[0];
    assert_eq!(kind(&[]), EcuErrorKind::Inputs);
    assert_eq!(kind(&[one, one]), EcuErrorKind::Inputs);
    assert_eq!(
        kind(&[SourceBytes { key: "log", ..one }]),
        EcuErrorKind::Inputs
    );
    assert_eq!(kind(&tune(b"not a table")), EcuErrorKind::NotSupported);
}

#[test]
fn files_only_adapters_expose_no_connected_feature() {
    let registry = AdapterRegistry::builtin();
    for adapter in registry.adapters() {
        assert!(adapter.live_data().is_none());
        assert!(adapter.device_link().is_none());
    }
    let capabilities = open_txt().capabilities();
    assert!(capabilities.edit_tables.is_available());
    assert!(capabilities.export.is_available());
    assert!(!capabilities.log_corrections.is_available());
    assert!(!capabilities.any_connected());
    for connected in [
        &capabilities.live_data,
        &capabilities.read_from_ecu,
        &capabilities.write_to_ecu,
    ] {
        assert_eq!(connected.reason(), Some(NOT_BUILT));
    }
}

struct Synthetic {
    id: &'static str,
    detection: Detection,
}

struct SyntheticDocument;

impl EcuAdapter for Synthetic {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: self.id,
            brand: "Synthetic",
            profile: "Two-table test ECU",
        }
    }
    fn inputs(&self) -> Vec<InputSlot> {
        SLOTS.to_vec()
    }
    fn detect(&self, _: &str, _: &[u8]) -> Detection {
        self.detection
    }
    fn open(&self, sources: &[SourceBytes<'_>]) -> EcuResult<Box<dyn TuneDocument>> {
        check_inputs(&SLOTS, sources)?;
        Ok(Box::new(SyntheticDocument))
    }
}

const SLOTS: [InputSlot; 2] = [
    InputSlot {
        key: "tune",
        label: "tune file",
        required: true,
        hint: "",
        extensions: &["syn"],
    },
    InputSlot {
        key: "log",
        label: "log",
        required: false,
        hint: "",
        extensions: &[],
    },
];

fn summary(id: &str, edit: EditPolicy) -> TableSummary {
    TableSummary {
        single: false,
        id: TableId::new(id),
        name: id.to_owned(),
        group: vec!["Fuel".into()],
        unit: "%".into(),
        edit,
    }
}

fn grid(edit: EditPolicy, editable: bool) -> Table {
    Table {
        summary: summary("ve", edit),
        axes: vec![
            Axis {
                role: AxisRole::X,
                name: "Engine speed".into(),
                unit: "rpm".into(),
                labels: vec!["1000".into(), "2000".into()],
                channel: None,
            },
            Axis {
                role: AxisRole::Z,
                name: "Plane".into(),
                unit: String::new(),
                labels: vec!["0".into(), "1".into()],
                channel: None,
            },
        ],
        cells: [[0, 0, 0], [1, 0, 0], [0, 0, 1], [1, 0, 1]]
            .into_iter()
            .map(|site| Cell {
                site,
                text: "50.0".into(),
                native: None,
                editable,
            })
            .collect(),
        notes: Vec::new(),
    }
}

fn editable() -> EditPolicy {
    EditPolicy::Editable
}

impl TuneDocument for SyntheticDocument {
    fn identity(&self) -> DocumentIdentity {
        DocumentIdentity {
            adapter: "synthetic",
            brand: "Synthetic".into(),
            profile: "Two-table test ECU".into(),
            source_sha256: String::new(),
        }
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::files_only(
            Availability::Available,
            Availability::Available,
            Availability::unavailable("No writer."),
        )
    }
    fn tables(&self) -> Vec<TableSummary> {
        vec![
            summary("ve", editable()),
            summary(
                "target",
                EditPolicy::ReadOnly {
                    reason: "View only.".into(),
                },
            ),
        ]
    }
    fn table(&self, _: &TableId) -> EcuResult<Table> {
        Ok(grid(editable(), true))
    }
    fn normalize(&self, _: &TableId, _: Site, input: &str) -> EcuResult<String> {
        Ok(input.to_owned())
    }
    fn export_formats(&self) -> Vec<ExportFormat> {
        Vec::new()
    }
    fn export(&self, _: &str, _: &[TableDraft]) -> EcuResult<ExportOutput> {
        Err(ecuworkbench_core::ecu::EcuError::unavailable("No writer."))
    }
}

fn synthetic(id: &'static str, detection: Detection) -> Box<dyn EcuAdapter> {
    Box::new(Synthetic { id, detection })
}

#[test]
fn registry_orders_detection_and_rejects_duplicate_identifiers() {
    let mut registry = AdapterRegistry::new();
    registry
        .register(synthetic("maybe", Detection::Possible))
        .unwrap();
    registry.register(synthetic("no", Detection::No)).unwrap();
    registry
        .register(synthetic("first", Detection::Match))
        .unwrap();
    registry
        .register(synthetic("second", Detection::Match))
        .unwrap();
    for id in ["first", ""] {
        assert_eq!(
            registry
                .register(synthetic(id, Detection::No))
                .unwrap_err()
                .kind,
            EcuErrorKind::Invalid
        );
    }
    let order: Vec<_> = registry
        .detect("file.syn", b"")
        .into_iter()
        .map(|(adapter, _)| adapter.descriptor().id)
        .collect();
    assert_eq!(order, ["first", "second", "maybe"]);
    assert!(registry.find("no").is_some());
    assert!(registry.find("missing").is_none());
}

#[test]
fn a_document_reports_view_only_tables_and_unavailable_export() {
    let registry = {
        let mut registry = AdapterRegistry::new();
        registry
            .register(synthetic("synthetic", Detection::Match))
            .unwrap();
        registry
    };
    let adapter = registry.find("synthetic").unwrap();
    let bytes = [0u8];
    let tune = SourceBytes {
        key: "tune",
        file_name: "a.syn",
        bytes: &bytes,
    };
    let log = SourceBytes { key: "log", ..tune };
    assert_eq!(
        adapter.open(&[log]).err().unwrap().message,
        "Choose the tune file."
    );
    let document = adapter.open(&[tune, log]).unwrap();
    let tables = document.tables();
    assert!(tables[0].edit.is_editable());
    assert!(!tables[1].edit.is_editable());
    assert_eq!(document.capabilities().export.reason(), Some("No writer."));
    assert_eq!(
        document.export("any", &[]).unwrap_err().kind,
        EcuErrorKind::Unavailable
    );
}

#[test]
fn table_validation_requires_a_complete_consistent_grid() {
    let good = grid(editable(), true);
    good.validate().unwrap();
    assert_eq!(good.shape(), [2, 1, 2]);

    let mut missing = good.clone();
    missing.cells.pop();
    let mut repeated = good.clone();
    repeated.cells[3].site = [0, 0, 0];
    let mut outside = good.clone();
    outside.cells[3].site = [1, 1, 1];
    let mut twice = good.clone();
    twice.axes[1].role = AxisRole::X;
    let mut empty = good.clone();
    empty.axes[0].labels.clear();
    let locked = grid(
        EditPolicy::ReadOnly {
            reason: "View only.".into(),
        },
        true,
    );
    for table in [missing, repeated, outside, twice, empty, locked] {
        assert_eq!(table.validate().unwrap_err().kind, EcuErrorKind::Invalid);
    }
    grid(
        EditPolicy::ReadOnly {
            reason: "View only.".into(),
        },
        false,
    )
    .validate()
    .unwrap();
}
