//! Haltech NSP Base table TXT as an ECU adapter.
//!
//! A thin wrapper: [`crate::haltech_txt`] remains the only authority for the
//! layout, quantisation and export rules.

use std::collections::BTreeMap;

use super::{
    AdapterDescriptor, Availability, Axis, AxisRole, Capabilities, Cell, Detection,
    DocumentIdentity, EcuAdapter, EcuError, EcuResult, EditPolicy, ExportFormat, ExportOutput,
    InputSlot, Site, SourceBytes, Table, TableDraft, TableId, TableSummary, TuneDocument,
    check_inputs,
};
use crate::haltech_txt::{self, TxtDocument};

pub const ID: &str = "haltech-base-txt";
pub const BASE_TABLE: &str = "base";
const SIGNATURE: &str = "AxisChannel1: 384";
const FORMAT: ExportFormat = ExportFormat {
    key: "txt",
    label: "Base table TXT",
    extension: "txt",
};
const INPUTS: [InputSlot; 1] = [InputSlot {
    key: "tune",
    label: "Base table TXT",
    required: true,
    hint: "A Base table saved as text from Haltech NSP.",
    extensions: &["txt"],
}];

pub struct HaltechBaseTxt;

impl EcuAdapter for HaltechBaseTxt {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: ID,
            brand: "Haltech",
            profile: "NSP Base table TXT",
        }
    }

    fn inputs(&self) -> Vec<InputSlot> {
        INPUTS.to_vec()
    }

    fn detect(&self, file_name: &str, head: &[u8]) -> Detection {
        let utf16 = head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]);
        let text = head.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(head);
        if !utf16 && text.starts_with(SIGNATURE.as_bytes()) {
            Detection::Match
        } else if utf16 && file_name.to_ascii_lowercase().ends_with(".txt") {
            Detection::Possible
        } else {
            Detection::No
        }
    }

    fn open(&self, sources: &[SourceBytes<'_>]) -> EcuResult<Box<dyn TuneDocument>> {
        check_inputs(&INPUTS, sources)?;
        let document = TxtDocument::parse(sources[0].bytes).map_err(EcuError::not_supported)?;
        Ok(Box::new(Document { document }))
    }
}

struct Document {
    document: TxtDocument,
}

impl Document {
    fn summary(&self) -> TableSummary {
        TableSummary {
            single: false,
            id: TableId::new(BASE_TABLE),
            name: "Base Fuel Tuning".into(),
            group: vec!["Fuel".into()],
            unit: "%".into(),
            edit: EditPolicy::Editable,
        }
    }

    fn require_base(id: &TableId) -> EcuResult<()> {
        if id.as_str() == BASE_TABLE {
            Ok(())
        } else {
            Err(EcuError::invalid(format!(
                "This TXT has no table \"{id}\"."
            )))
        }
    }

    fn original(&self, site: Site) -> EcuResult<&str> {
        let position = |index: u64| usize::try_from(index).ok();
        match (position(site[0]), position(site[1]), site[2]) {
            (Some(x), Some(y), 0) => self
                .document
                .rows
                .get(x)
                .and_then(|row| row.get(y))
                .map(String::as_str),
            _ => None,
        }
        .ok_or_else(|| EcuError::invalid("That cell is outside the Base table."))
    }
}

impl TuneDocument for Document {
    fn identity(&self) -> DocumentIdentity {
        DocumentIdentity {
            adapter: ID,
            brand: "Haltech".into(),
            profile: "NSP Base table TXT".into(),
            source_sha256: self.document.source_hash().into(),
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::files_only(
            Availability::Available,
            Availability::unavailable(
                "A Base table TXT carries no tune or log pairing, so corrections from a log are not available.",
            ),
            Availability::Available,
        )
    }

    fn tables(&self) -> Vec<TableSummary> {
        vec![self.summary()]
    }

    fn table(&self, id: &TableId) -> EcuResult<Table> {
        Self::require_base(id)?;
        let cells = self
            .document
            .rows
            .iter()
            .enumerate()
            .flat_map(|(x, row)| {
                row.iter().enumerate().map(move |(y, text)| Cell {
                    site: [x as u64, y as u64, 0],
                    text: text.clone(),
                    native: None,
                    editable: true,
                })
            })
            .collect();
        Ok(Table {
            summary: self.summary(),
            axes: vec![
                Axis {
                    role: AxisRole::X,
                    name: "Engine speed".into(),
                    unit: "rpm".into(),
                    labels: self.document.rpm_axis.clone(),
                    channel: None,
                },
                Axis {
                    role: AxisRole::Y,
                    name: "Manifold pressure".into(),
                    unit: "kPa".into(),
                    labels: self.document.load_axis.clone(),
                    channel: None,
                },
            ],
            cells,
            notes: vec![("pressure_reference".into(), "gauge".into())],
        })
    }

    fn normalize(&self, id: &TableId, site: Site, input: &str) -> EcuResult<String> {
        Self::require_base(id)?;
        self.original(site)?;
        haltech_txt::normalize(input).map_err(EcuError::invalid)
    }

    fn export_formats(&self) -> Vec<ExportFormat> {
        vec![FORMAT]
    }

    fn export(&self, format: &str, drafts: &[TableDraft]) -> EcuResult<ExportOutput> {
        if format != FORMAT.key {
            return Err(EcuError::invalid(
                "A Base table TXT exports as a Base table TXT only.",
            ));
        }
        let mut changes = BTreeMap::new();
        let mut changed_cells = 0;
        for draft in drafts {
            Self::require_base(&draft.table)?;
            for (site, value) in &draft.changes {
                let stored = self.normalize(&draft.table, *site, value)?;
                if changes.insert(*site, value.clone()).is_some() {
                    return Err(EcuError::invalid("A cell is staged more than once."));
                }
                if stored != self.original(*site)? {
                    changed_cells += 1;
                }
            }
        }
        let bytes = self
            .document
            .build_export(&changes)
            .map_err(EcuError::invalid)?;
        Ok(ExportOutput {
            format: FORMAT.key,
            bytes,
            changed_cells,
        })
    }
}
