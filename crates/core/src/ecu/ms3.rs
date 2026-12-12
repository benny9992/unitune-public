//! Non-Pro MS3 1.4.0 MSQ as an ECU adapter.
//!
//! A thin wrapper: [`crate::ms3`] remains the only authority for the exact
//! definition binding, table rules and the byte-preserving export.

use super::{
    AdapterDescriptor, Availability, Axis, AxisRole, Capabilities, Cell, Detection,
    DocumentIdentity, EcuAdapter, EcuError, EcuResult, EditPolicy, ExportFormat, ExportOutput,
    InputSlot, Site, SourceBytes, Table, TableDraft, TableId, TableSummary, TuneDocument,
    check_inputs,
};
use crate::ms3::{Ms3Axis, Ms3Document, Ms3Edit, Ms3Table, SOURCE_STATE_LIMITATION};

pub const ID: &str = "ms3-1.4.0";
const PROFILE: &str = "Non-Pro MS3 firmware 1.4.0";
const READ_ONLY: &str = "Only VE Table 1 and AFR Table 1 in AFR display can be edited so far.";
const FORMAT: ExportFormat = ExportFormat {
    key: "msq",
    label: "MSQ tune",
    extension: "msq",
};
const INPUTS: [InputSlot; 2] = [
    InputSlot {
        key: "tune",
        label: "MSQ tune",
        required: true,
        hint: "A tune saved by TunerStudio for non-Pro MS3 firmware 1.4.0.",
        extensions: &["msq"],
    },
    InputSlot {
        key: "definition",
        label: "ms3.ini definition",
        required: true,
        hint: "The official ms3.ini for firmware 1.4.0.",
        extensions: &["ini"],
    },
];

pub struct Ms3;

impl EcuAdapter for Ms3 {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: ID,
            brand: "MegaSquirt",
            profile: PROFILE,
        }
    }

    fn inputs(&self) -> Vec<InputSlot> {
        INPUTS.to_vec()
    }

    fn detect(&self, file_name: &str, head: &[u8]) -> Detection {
        // Another firmware family may share the extension or root element;
        // only a full open against the exact definition decides.
        let named = file_name.to_ascii_lowercase().ends_with(".msq") && !head.contains(&0);
        if named || String::from_utf8_lossy(head).contains("<msq") {
            Detection::Possible
        } else {
            Detection::No
        }
    }

    fn open(&self, sources: &[SourceBytes<'_>]) -> EcuResult<Box<dyn TuneDocument>> {
        check_inputs(&INPUTS, sources)?;
        let bytes = |key| {
            sources
                .iter()
                .find(|source| source.key == key)
                .map(|source| source.bytes)
                .expect("checked inputs include every required key")
        };
        let document = Ms3Document::parse(bytes("tune"), bytes("definition"))
            .map_err(|error| EcuError::not_supported(error.to_string()))?;
        Ok(Box::new(Ms3Tune { document }))
    }
}

/// A loaded MS3 tune behind the shared interface.
pub struct Ms3Tune {
    document: Ms3Document,
}

fn display_name(native: &str) -> String {
    let (prefix, label) = if native.starts_with("ve") {
        ("veTable", "VE Table")
    } else {
        ("afrTable", "AFR Table")
    };
    match native.strip_prefix(prefix) {
        Some(number) if !number.is_empty() => format!("{label} {number}"),
        _ => native.to_owned(),
    }
}

fn summary(table: &Ms3Table) -> TableSummary {
    TableSummary {
        single: false,
        id: TableId::new(table.name.clone()),
        name: display_name(&table.name),
        group: vec!["Fuel".into()],
        unit: table.units.clone(),
        edit: if table.export_supported {
            EditPolicy::Editable
        } else {
            EditPolicy::ReadOnly {
                reason: READ_ONLY.into(),
            }
        },
    }
}

fn axis(role: AxisRole, axis: &Ms3Axis) -> Axis {
    Axis {
        role,
        name: axis.name.clone(),
        unit: axis.unit.clone(),
        labels: axis.values.clone(),
        channel: None,
    }
}

impl Ms3Tune {
    #[cfg(test)]
    pub(crate) fn from_document(document: Ms3Document) -> Self {
        Self { document }
    }

    fn find(&self, id: &TableId) -> EcuResult<&Ms3Table> {
        self.document
            .tables()
            .iter()
            .find(|table| table.name == id.as_str())
            .ok_or_else(|| EcuError::invalid(format!("This tune has no table \"{id}\".")))
    }

    /// Shared sites are `[column, row, 0]`, as the desktop already stores them.
    fn position(table: &Ms3Table, site: Site) -> EcuResult<(usize, usize)> {
        let index = |value: u64| usize::try_from(value).ok();
        match (index(site[1]), index(site[0]), site[2]) {
            (Some(row), Some(column), 0) if row < table.shape[0] && column < table.shape[1] => {
                Ok((row, column))
            }
            _ => Err(EcuError::invalid("That cell is outside the table.")),
        }
    }
}

impl TuneDocument for Ms3Tune {
    fn identity(&self) -> DocumentIdentity {
        DocumentIdentity {
            adapter: ID,
            brand: "MegaSquirt".into(),
            profile: self.document.firmware_info().into(),
            source_sha256: self.document.source_sha256().into(),
        }
    }

    fn capabilities(&self) -> Capabilities {
        let editable = self
            .document
            .tables()
            .iter()
            .any(|table| table.export_supported);
        let edit = if editable {
            Availability::Available
        } else {
            Availability::unavailable(READ_ONLY)
        };
        Capabilities::files_only(
            edit.clone(),
            Availability::unavailable("Corrections from a log are not available for MS3."),
            edit,
        )
    }

    fn tables(&self) -> Vec<TableSummary> {
        self.document.tables().iter().map(summary).collect()
    }

    fn table(&self, id: &TableId) -> EcuResult<Table> {
        let table = self.find(id)?;
        let cells = table
            .values
            .iter()
            .enumerate()
            .flat_map(|(row, values)| {
                values.iter().enumerate().map(move |(column, text)| Cell {
                    site: [column as u64, row as u64, 0],
                    text: text.clone(),
                    native: None,
                    editable: table.export_supported,
                })
            })
            .collect();
        Ok(Table {
            summary: summary(table),
            axes: vec![axis(AxisRole::X, &table.x), axis(AxisRole::Y, &table.y)],
            cells,
            notes: vec![
                ("row_order".into(), table.row_order.into()),
                ("active_status".into(), table.active_status.clone()),
                ("source_state".into(), SOURCE_STATE_LIMITATION.into()),
            ],
        })
    }

    fn normalize(&self, id: &TableId, site: Site, input: &str) -> EcuResult<String> {
        let table = self.find(id)?;
        Self::position(table, site)?;
        self.document
            .normalize_value(&table.name, input)
            .map_err(|error| EcuError::invalid(error.to_string()))
    }

    fn export_formats(&self) -> Vec<ExportFormat> {
        vec![FORMAT]
    }

    fn export(&self, format: &str, drafts: &[TableDraft]) -> EcuResult<ExportOutput> {
        if format != FORMAT.key {
            return Err(EcuError::invalid("An MS3 tune exports as an MSQ only."));
        }
        let mut edits = Vec::new();
        for draft in drafts {
            let table = self.find(&draft.table)?;
            for (site, value) in &draft.changes {
                let (row, column) = Self::position(table, *site)?;
                edits.push(Ms3Edit {
                    table: table.name.clone(),
                    row,
                    column,
                    value: value.clone(),
                });
            }
        }
        let output = self
            .document
            .export(self.document.source_sha256(), &edits)
            .map_err(|error| EcuError::invalid(error.to_string()))?;
        Ok(ExportOutput {
            format: FORMAT.key,
            bytes: output.bytes,
            changed_cells: output.receipt.changed_cell_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{
        ecu::EcuErrorKind,
        ms3::tests::{fixture, trusted},
    };

    fn open(lambda: bool) -> (Vec<u8>, Ms3Document, Ms3Tune) {
        let (source, ini) = fixture(lambda);
        let direct = trusted(&source, &ini).unwrap();
        let tune = Ms3Tune::from_document(trusted(&source, &ini).unwrap());
        (source, direct, tune)
    }

    fn draft(table: &str, changes: &[(Site, &str)]) -> TableDraft {
        TableDraft {
            table: TableId::new(table),
            changes: changes
                .iter()
                .map(|(site, value)| (*site, (*value).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn six_tables_match_the_existing_reader_and_only_two_are_editable() {
        let (_, direct, tune) = open(false);
        let tables = tune.tables();
        assert_eq!(tables.len(), 6);
        assert_eq!(tables[0].name, "VE Table 1");
        assert_eq!(tables[4].name, "AFR Table 1");
        let editable: Vec<_> = tables
            .iter()
            .filter(|table| table.edit.is_editable())
            .map(|table| table.id.as_str().to_owned())
            .collect();
        assert_eq!(editable, ["veTable1", "afrTable1"]);
        for native in direct.tables() {
            let table = tune.table(&TableId::new(native.name.clone())).unwrap();
            table.validate().unwrap();
            assert_eq!(table.shape(), [native.shape[1], native.shape[0], 1]);
            assert_eq!(table.axes[0].labels, native.x.values);
            assert_eq!(table.axes[1].labels, native.y.values);
            for (row, values) in native.values.iter().enumerate() {
                for (column, text) in values.iter().enumerate() {
                    let cell = table.cell([column as u64, row as u64, 0]).unwrap();
                    assert_eq!(&cell.text, text);
                    assert_eq!(cell.editable, native.export_supported);
                }
            }
        }
        assert_eq!(tune.identity().source_sha256, direct.source_sha256());
        assert_eq!(tune.identity().profile, direct.firmware_info());
        let capabilities = tune.capabilities();
        assert!(capabilities.edit_tables.is_available());
        assert!(!capabilities.log_corrections.is_available());
        assert!(!capabilities.any_connected());
    }

    #[test]
    fn lambda_display_leaves_only_ve1_editable() {
        let (_, _, tune) = open(true);
        let editable: Vec<_> = tune
            .tables()
            .into_iter()
            .filter(|table| table.edit.is_editable())
            .map(|table| table.id.as_str().to_owned())
            .collect();
        assert_eq!(editable, ["veTable1"]);
    }

    #[test]
    fn one_cell_export_equals_the_existing_writer() {
        let (source, direct, tune) = open(false);
        let unchanged = tune.export("msq", &[]).unwrap();
        assert_eq!(unchanged.bytes, source);
        assert_eq!(unchanged.changed_cells, 0);

        // Shared site [column 2, row 1] is the existing writer's row 1, column 2.
        let output = tune
            .export("msq", &[draft("veTable1", &[([2, 1, 0], "60.1")])])
            .unwrap();
        let expected = direct
            .export(
                direct.source_sha256(),
                &[Ms3Edit {
                    table: "veTable1".into(),
                    row: 1,
                    column: 2,
                    value: "60.1".into(),
                }],
            )
            .unwrap();
        assert_eq!(output.bytes, expected.bytes);
        assert_eq!(output.changed_cells, 1);
        let ve1 = TableId::new("veTable1");
        assert_eq!(tune.normalize(&ve1, [2, 1, 0], "60.10").unwrap(), "60.1");
        // The existing rule: a value must be exactly storable, never rounded.
        assert_eq!(
            tune.normalize(&ve1, [2, 1, 0], "60.04").unwrap_err().kind,
            EcuErrorKind::Invalid
        );
    }

    #[test]
    fn several_cells_across_tables_export_together() {
        let (_, direct, tune) = open(false);
        let output = tune
            .export(
                "msq",
                &[
                    draft("veTable1", &[([0, 0, 0], "50"), ([1, 0, 0], "50")]),
                    draft("afrTable1", &[([0, 0, 0], "13.5")]),
                ],
            )
            .unwrap();
        assert_eq!(output.changed_cells, 3);
        let edit = |table: &str, column, value: &str| Ms3Edit {
            table: table.into(),
            row: 0,
            column,
            value: value.into(),
        };
        let expected = direct
            .export(
                direct.source_sha256(),
                &[
                    edit("veTable1", 0, "50"),
                    edit("veTable1", 1, "50"),
                    edit("afrTable1", 0, "13.5"),
                ],
            )
            .unwrap();
        assert_eq!(output.bytes, expected.bytes);
    }

    #[test]
    fn invalid_requests_fail_whole() {
        let (_, _, tune) = open(false);
        let ve1 = TableId::new("veTable1");
        for drafts in [
            vec![draft("veTable2", &[([0, 0, 0], "50")])],
            vec![draft("veTable1", &[([16, 0, 0], "50")])],
            vec![draft("veTable1", &[([0, 0, 1], "50")])],
            vec![draft("veTable1", &[([0, 0, 0], "256")])],
            vec![TableDraft {
                table: TableId::new("spark"),
                changes: BTreeMap::new(),
            }],
        ] {
            assert_eq!(
                tune.export("msq", &drafts).unwrap_err().kind,
                EcuErrorKind::Invalid
            );
        }
        assert_eq!(
            tune.export("txt", &[]).unwrap_err().kind,
            EcuErrorKind::Invalid
        );
        assert_eq!(
            tune.normalize(&ve1, [0, 16, 0], "50").unwrap_err().kind,
            EcuErrorKind::Invalid
        );
        assert_eq!(
            tune.normalize(&TableId::new("veTable2"), [0, 0, 0], "50")
                .unwrap_err()
                .kind,
            EcuErrorKind::Invalid
        );
    }

    #[test]
    fn open_requires_both_files_and_the_exact_definition() {
        let (source, ini) = fixture(false);
        let tune = SourceBytes {
            key: "tune",
            file_name: "SYNTHETIC.msq",
            bytes: &source,
        };
        let definition = SourceBytes {
            key: "definition",
            file_name: "ms3.ini",
            bytes: &ini,
        };
        let kind = |sources: &[SourceBytes<'_>]| Ms3.open(sources).err().unwrap().kind;
        assert_eq!(kind(&[tune]), EcuErrorKind::Inputs);
        // The synthetic definition is not the pinned official file.
        assert_eq!(kind(&[tune, definition]), EcuErrorKind::NotSupported);
        assert_eq!(Ms3.detect("a.msq", &source[..64]), Detection::Possible);
        assert_eq!(Ms3.detect("a.txt", b"AxisChannel1: 384"), Detection::No);
        assert_eq!(Ms3.detect("a.msq", &[0, 1, 2]), Detection::No);
    }
}
