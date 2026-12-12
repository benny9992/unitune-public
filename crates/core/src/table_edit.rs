//! GUI-independent offline table block arithmetic and immutable native previews.
use crate::{
    CalibrationItemKind, CalibrationSession, MAX_CELLS, Result, fail, number,
    package_units::{DisplayProfile, native_float, precise_display_input},
};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableEditOperation {
    Set,
    Add,
    Subtract,
    Scale,
    PercentChange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableEditCell {
    pub id: String,
    pub site: String,
    pub unit: String,
    pub before: String,
    pub after: String,
    pub display_before: String,
    pub display_after: String,
    pub display_unit: String,
    pub changed: bool,
}

#[derive(Clone, Debug)]
pub struct TableEditPreview {
    cells: Vec<TableEditCell>,
    source_hash: String,
    revision: u64,
}

impl TableEditPreview {
    pub fn new(
        session: &CalibrationSession,
        profile: Option<&DisplayProfile>,
        cell_ids: &[&str],
        operation: TableEditOperation,
        operand: &str,
    ) -> Result<Self> {
        if cell_ids.is_empty() || cell_ids.len() > MAX_CELLS {
            return Err(fail(
                "Select a nonempty table block within the cell count limit",
            ));
        }
        let document = session.document();
        if profile.is_some_and(|profile| profile.calibration_hash() != document.source_hash()) {
            return Err(fail(
                "Display profile does not belong to this calibration source",
            ));
        }
        let operand_text = operand.trim_matches([' ', '\t', '\r', '\n']);
        let operand = precise_display_input(operand_text)
            .ok_or_else(|| fail("Enter a finite decimal operand using a decimal point"))?;
        let mut seen = HashSet::with_capacity(cell_ids.len());
        let mut table_plane = None;
        let mut proposals = Vec::with_capacity(cell_ids.len());
        for &id in cell_ids {
            if !seen.insert(id) {
                return Err(fail(
                    "A table block cannot target the same cell identity twice",
                ));
            }
            let location = document
                .lookup
                .get(id)
                .ok_or_else(|| fail("Cell identity does not belong to this document"))?;
            let item = &document.items[location.item];
            if location.axis.is_some() || item.kind() != CalibrationItemKind::Table {
                return Err(fail("Table block edits target Table Body cells only"));
            }
            let cell = &item.cells[location.cell];
            if !cell.is_editable() || cell.native_type() != "f32" {
                return Err(fail(
                    "Every table block cell must be an editable finite f32 cell",
                ));
            }
            let plane = (location.item, cell.z());
            if table_plane.is_some_and(|first| first != plane) {
                return Err(fail(
                    "A table block must belong to one table and one Z plane",
                ));
            }
            table_plane = Some(plane);
            let before = session.value(id)?;
            let native = number::parse(before)
                .ok_or_else(|| fail("Current table value is not a finite native float32 number"))?;
            let current = match profile {
                Some(profile) => profile
                    .display_numeric_value(cell, before)
                    .ok_or_else(|| fail("Current table value cannot be projected"))?,
                None => f64::from(native),
            };
            // Zero additive/percentage change and a unit multiplier preserve signed zero.
            let identity = (operand == 0.0
                && matches!(
                    operation,
                    TableEditOperation::Add
                        | TableEditOperation::Subtract
                        | TableEditOperation::PercentChange
                ))
                || (operand == 1.0 && operation == TableEditOperation::Scale);
            let result = if identity {
                current
            } else {
                match operation {
                    TableEditOperation::Set => operand,
                    TableEditOperation::Add => current + operand,
                    TableEditOperation::Subtract => current - operand,
                    TableEditOperation::Scale => current * operand,
                    TableEditOperation::PercentChange => current * (1.0 + operand / 100.0),
                }
            };
            if !result.is_finite() {
                return Err(fail("Table arithmetic produced a nonfinite result"));
            }
            // Set preserves typed-decimal semantics; arithmetic quantizes its exact
            // f64 result before formatting, so a decimal hop cannot change midpoint ties.
            let after = if operation == TableEditOperation::Set {
                match profile {
                    Some(profile) => profile.native_input(cell, operand_text)?,
                    None => operand_text.to_owned(),
                }
            } else {
                match profile {
                    Some(profile) => profile.native_numeric_input(cell, result)?,
                    None => number::canonical(native_float(result).ok_or_else(|| {
                        fail("Arithmetic result must retain a finite native float32 value without nonzero underflow")
                    })?),
                }
            };
            proposals.push((id, after));
        }
        Self::from_proposals(session, profile, cell_ids, &proposals)
    }

    /// Share native batch validation and frozen baselines with surface operations.
    /// Callers validate their target geometry; read-only anchors appear only in
    /// `cell_ids`, never in proposals passed to the native editing authority.
    pub(crate) fn from_proposals(
        session: &CalibrationSession,
        profile: Option<&DisplayProfile>,
        cell_ids: &[&str],
        proposals: &[(&str, String)],
    ) -> Result<Self> {
        let document = session.document();
        let proposal_refs: Vec<_> = proposals
            .iter()
            .map(|(id, text)| (*id, text.as_str()))
            .collect();
        let changed: HashMap<_, _> = session
            .preview_many(&proposal_refs)?
            .into_iter()
            .map(|change| (change.cell_id, change.after))
            .collect();
        let mut cells = Vec::with_capacity(cell_ids.len());
        for &id in cell_ids {
            let cell = document.cell(id).expect("validated table cell identity");
            let before = session.value(id)?.to_owned();
            let after = changed.get(id).unwrap_or(&before).clone();
            let display = |text: &str| match profile {
                Some(profile) => profile.display_text(cell, text),
                None => text.to_owned(),
            };
            cells.push(TableEditCell {
                id: id.to_owned(),
                site: cell.site().to_owned(),
                unit: cell.unit().to_owned(),
                display_before: display(&before),
                display_after: display(&after),
                display_unit: profile
                    .map_or(cell.unit(), |profile| profile.display_unit(cell))
                    .to_owned(),
                before,
                after,
                changed: changed.contains_key(id),
            });
        }
        Ok(Self {
            cells,
            source_hash: document.source_hash().to_owned(),
            revision: session.revision(),
        })
    }

    pub fn cells(&self) -> &[TableEditCell] {
        &self.cells
    }

    pub fn changed_count(&self) -> usize {
        self.cells.iter().filter(|cell| cell.changed).count()
    }

    /// Stage the frozen native proposals as one Undo action, only on their original baseline.
    pub fn stage(&self, session: &mut CalibrationSession) -> Result<usize> {
        if session.document().source_hash() != self.source_hash
            || session.revision() != self.revision
        {
            return Err(fail("Table edit preview is stale; build a new preview"));
        }
        for cell in &self.cells {
            if session.value(&cell.id)? != cell.before {
                return Err(fail("Table edit baseline changed; build a new preview"));
            }
        }
        let proposals: Vec<_> = self
            .cells
            .iter()
            .filter(|cell| cell.changed)
            .map(|cell| (cell.id.as_str(), cell.after.as_str()))
            .collect();
        session.stage_many(&proposals)
    }
}
