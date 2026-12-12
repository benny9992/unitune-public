//! GUI-independent offline MoTeC calibration editing.
use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::{Path, PathBuf},
};
pub mod comparison;
pub mod corrections;
pub mod ecu;
mod file;
pub mod haltech_log;
pub mod haltech_txt;
pub mod log;
pub mod motec_capture;
pub mod ms3;
mod number;
pub mod offline_file;
pub mod package_inspection;
pub mod package_units;
mod parser;
pub mod source_status;
pub mod table_edit;
pub mod table_surface;
pub mod tracking;
pub mod tune_file;

pub const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_CELLS: usize = 250_000;
pub(crate) fn unflagged_state(state: Option<&str>) -> bool {
    state.is_none_or(|state| {
        !state.is_empty()
            && state.bytes().all(|byte| byte.is_ascii_digit())
            && state.parse::<u32>().is_ok_and(|state| state == 0)
    })
}
#[derive(Debug, Clone)]
pub struct CalibrationError(String);
impl fmt::Display for CalibrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for CalibrationError {}
pub type Result<T> = std::result::Result<T, CalibrationError>;
fn fail(message: impl Into<String>) -> CalibrationError {
    CalibrationError(message.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalibrationItemKind {
    Parameter,
    Table,
}
#[derive(Debug, Clone)]
pub struct CalibrationCell {
    id: String,
    site: String,
    coordinates: [u32; 3],
    original_text: String,
    source_literal_override: Option<String>,
    state: Option<String>,
    native_type: String,
    unit: String,
    editable: bool,
    /// Editable in every respect except that MoTeC has a State flag on it.
    flag_blocked: bool,
    byte_span: std::ops::Range<usize>,
}
impl CalibrationCell {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn site(&self) -> &str {
        &self.site
    }
    pub fn coordinates(&self) -> [u32; 3] {
        self.coordinates
    }
    pub fn x(&self) -> u32 {
        self.coordinates[0]
    }
    pub fn y(&self) -> u32 {
        self.coordinates[1]
    }
    pub fn z(&self) -> u32 {
        self.coordinates[2]
    }
    pub fn original_text(&self) -> &str {
        &self.original_text
    }
    /// Original trimmed value token from the existing edit span, before XML entity decoding.
    /// Outer whitespace and a surrounding CDATA wrapper are outside this token.
    pub fn source_literal(&self) -> &str {
        self.source_literal_override
            .as_deref()
            .unwrap_or(&self.original_text)
    }
    pub fn state(&self) -> Option<&str> {
        self.state.as_deref()
    }
    pub fn native_type(&self) -> &str {
        &self.native_type
    }
    pub fn unit(&self) -> &str {
        &self.unit
    }
    pub fn is_editable(&self) -> bool {
        self.editable
    }
}
#[derive(Debug, Clone)]
pub struct CalibrationAxis {
    name: String,
    unit: String,
    native_type: String,
    cells_container_present: bool,
    declared_native_type: Option<String>,
    declared_unit: Option<String>,
    cells: Vec<CalibrationCell>,
}
impl CalibrationAxis {
    pub fn has_cells_container(&self) -> bool {
        self.cells_container_present
    }
    pub fn declared_native_type(&self) -> Option<&str> {
        self.declared_native_type.as_deref()
    }
    pub fn declared_unit(&self) -> Option<&str> {
        self.declared_unit.as_deref()
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn unit(&self) -> &str {
        &self.unit
    }
    pub fn native_type(&self) -> &str {
        &self.native_type
    }
    pub fn cells(&self) -> &[CalibrationCell] {
        &self.cells
    }
}
#[derive(Debug, Clone)]
pub struct CalibrationItem {
    id: String,
    name: String,
    kind: CalibrationItemKind,
    unit: String,
    native_type: String,
    body_container_present: bool,
    declared_native_type: Option<String>,
    declared_unit: Option<String>,
    cells: Vec<CalibrationCell>,
    axes: Vec<CalibrationAxis>,
}
impl CalibrationItem {
    /// Whether a Table has a Body/Cells container; always false for Parameters.
    pub fn has_body_container(&self) -> bool {
        self.body_container_present
    }
    /// Actual Table Body/Cells Type declaration, distinct from the legacy display summary.
    pub fn declared_native_type(&self) -> Option<&str> {
        self.declared_native_type.as_deref()
    }
    pub fn declared_unit(&self) -> Option<&str> {
        self.declared_unit.as_deref()
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn kind(&self) -> CalibrationItemKind {
        self.kind
    }
    pub fn unit(&self) -> &str {
        &self.unit
    }
    pub fn native_type(&self) -> &str {
        &self.native_type
    }
    pub fn cells(&self) -> &[CalibrationCell] {
        &self.cells
    }
    pub fn axes(&self) -> &[CalibrationAxis] {
        &self.axes
    }
}
#[derive(Debug, Clone)]
pub struct CalibrationDocument {
    source: Vec<u8>,
    source_name: String,
    source_hash: String,
    source_path: Option<PathBuf>,
    items: Vec<CalibrationItem>,
    encoding: parser::Encoding,
    lookup: HashMap<String, CellLocation>,
}
impl CalibrationDocument {
    /// Let body cells that carry a MoTeC State flag (such as a tagged cell)
    /// be edited like any other. The flag itself is written back unchanged.
    /// Without this call such cells stay inspection-only.
    pub fn unlock_flagged_cells(&mut self) {
        for item in &mut self.items {
            for cell in &mut item.cells {
                if cell.flag_blocked {
                    cell.editable = true;
                    cell.flag_blocked = false;
                }
            }
        }
    }
}
#[derive(Debug, Clone, Copy)]
struct CellLocation {
    item: usize,
    axis: Option<usize>,
    cell: usize,
}
impl CalibrationDocument {
    pub fn load(bytes: &[u8], source_name: impl Into<String>) -> Result<Self> {
        parser::load(bytes, source_name.into())
    }
    pub fn source_name(&self) -> &str {
        &self.source_name
    }
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn source_path(&self) -> Option<&Path> {
        self.source_path.as_deref()
    }
    pub fn items(&self) -> &[CalibrationItem] {
        &self.items
    }
    pub fn cell(&self, id: &str) -> Option<&CalibrationCell> {
        let p = self.lookup.get(id)?;
        let item = &self.items[p.item];
        Some(if let Some(axis) = p.axis {
            &item.axes[axis].cells[p.cell]
        } else {
            &item.cells[p.cell]
        })
    }
    fn all_cells(&self) -> impl Iterator<Item = &CalibrationCell> {
        self.items.iter().flat_map(|item| {
            item.cells
                .iter()
                .chain(item.axes.iter().flat_map(|axis| axis.cells.iter()))
        })
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalibrationChange {
    pub cell_id: String,
    pub item_name: String,
    pub site: String,
    pub before: String,
    pub after: String,
}
#[derive(Debug, Clone)]
pub struct CalibrationExportReceipt {
    pub output_path: PathBuf,
    pub output_hash: String,
    pub byte_count: u64,
    pub change_count: usize,
    pub readback_verified: bool,
}
#[derive(Debug, Clone)]
struct Edit {
    cell_id: String,
    before: String,
    after: String,
}
#[derive(Debug, Clone)]
struct EditAction(Vec<Edit>);
#[derive(Debug, Clone)]
pub struct CalibrationSession {
    document: CalibrationDocument,
    staged: HashMap<String, String>,
    undo: Vec<EditAction>,
    redo: Vec<EditAction>,
    revision: u64,
}
impl CalibrationSession {
    pub fn new(document: CalibrationDocument) -> Self {
        Self {
            document,
            staged: HashMap::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
        }
    }
    pub fn document(&self) -> &CalibrationDocument {
        &self.document
    }
    pub fn value(&self, cell_id: &str) -> Result<&str> {
        self.staged
            .get(cell_id)
            .map(String::as_str)
            .or_else(|| {
                self.document
                    .cell(cell_id)
                    .map(CalibrationCell::original_text)
            })
            .ok_or_else(|| fail("Cell identity does not belong to this document"))
    }
    pub fn stage(&mut self, cell_id: &str, text: &str) -> Result<bool> {
        self.stage_many(&[(cell_id, text)]).map(|count| count != 0)
    }
    /// Stage a new label on a single enum cell, such as the input or output
    /// a function is assigned to. The label is written exactly as given, so
    /// it must be plain text. Returns whether anything changed.
    pub fn stage_enum(&mut self, cell_id: &str, text: &str) -> Result<bool> {
        let cell = self
            .document
            .cell(cell_id)
            .ok_or_else(|| fail("Cell identity does not belong to this document"))?;
        // A choice takes its label. A whole number takes the text a tune
        // file writes for it: decimal when signed, 0x and capital hex when not.
        let digits = |text: &str, hex: bool| {
            !text.is_empty()
                && text.len() <= 10
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (hex && (b'A'..=b'F').contains(&byte)))
        };
        let fits = match cell.native_type.as_str() {
            "enum" => plain_enum_label(text),
            "s32" => {
                digits(text.strip_prefix('-').unwrap_or(text), false) && text.parse::<i32>().is_ok()
            }
            "u32" => text
                .strip_prefix("0x")
                .is_some_and(|hex| digits(hex, true) && u32::from_str_radix(hex, 16).is_ok()),
            _ => return Err(fail("Only a choice or a whole number is set this way")),
        };
        if !fits {
            return Err(fail("That is not a value this setting can hold"));
        }
        let before = self.value(cell_id)?.to_owned();
        if before == text {
            return Ok(false);
        }
        let revision = self.revision.checked_add(1).ok_or_else(|| {
            fail("Session revision limit reached; reopen the configuration before editing")
        })?;
        self.set_value(cell_id, text);
        self.undo.push(EditAction(vec![Edit {
            cell_id: cell_id.to_owned(),
            before,
            after: text.to_owned(),
        }]));
        self.redo.clear();
        self.revision = revision;
        Ok(true)
    }
    fn prepare_edit(&self, cell_id: &str, text: &str) -> Result<Option<Edit>> {
        let cell = self
            .document
            .cell(cell_id)
            .ok_or_else(|| fail("Cell identity does not belong to this document"))?;
        if !cell.editable {
            return Err(fail(
                "This cell is inspection-only. Only finite f32 Body/Parameter cells with unflagged State can be edited",
            ));
        }
        let text = text.trim_matches([' ', '\t', '\r', '\n']);
        let next=number::parse(text).ok_or_else(|| fail("Enter a finite native float32 number using a decimal point. Overflow and nonzero underflow are rejected"))?;
        let original = number::parse(&cell.original_text).expect("editable cell native number");
        let current = number::parse(self.value(cell_id)?).expect("session native number");
        if next.to_bits() == current.to_bits() {
            return Ok(None);
        }
        let after = if next.to_bits() == original.to_bits() {
            cell.original_text.clone()
        } else {
            number::canonical(next)
        };
        Ok(Some(Edit {
            cell_id: cell_id.to_owned(),
            before: self.value(cell_id)?.to_owned(),
            after,
        }))
    }
    fn prepare_many(&self, proposals: &[(&str, &str)]) -> Result<Vec<Edit>> {
        let mut seen = HashSet::with_capacity(proposals.len());
        let mut edits = Vec::new();
        for &(id, text) in proposals {
            if !seen.insert(id) {
                return Err(fail(
                    "A batch cannot target the same cell identity more than once",
                ));
            }
            if let Some(edit) = self.prepare_edit(id, text)? {
                edits.push(edit);
            }
        }
        Ok(edits)
    }

    /// Validate every proposal before mutation, then stage changed cells as one action.
    /// Empty/equivalent proposals and errors preserve values, history and revision.
    pub fn stage_many(&mut self, proposals: &[(&str, &str)]) -> Result<usize> {
        let edits = self.prepare_many(proposals)?;
        if edits.is_empty() {
            return Ok(0);
        }
        let revision = self.revision.checked_add(1).ok_or_else(|| {
            fail("Session revision limit reached; reopen the configuration before editing")
        })?;
        let changed = edits.len();
        for edit in &edits {
            self.set_value(&edit.cell_id, &edit.after);
        }
        self.undo.push(EditAction(edits));
        self.redo.clear();
        self.revision = revision;
        Ok(changed)
    }

    /// Stage new points along a table's axes, as one action. Each is a
    /// finite float32 number, or `-inf` for a spare point on an axis with
    /// no lower limit, written exactly as given. Only float32 axis cells
    /// with unflagged State take this; body cells go through
    /// [`Self::stage_many`]. Every proposal is checked before anything
    /// changes. Returns how many cells changed.
    pub fn stage_axis(&mut self, proposals: &[(&str, &str)]) -> Result<usize> {
        let mut seen = HashSet::with_capacity(proposals.len());
        let mut edits = Vec::new();
        for &(id, text) in proposals {
            if !seen.insert(id) {
                return Err(fail(
                    "A batch cannot target the same cell identity more than once",
                ));
            }
            let place = self
                .document
                .lookup
                .get(id)
                .ok_or_else(|| fail("Cell identity does not belong to this document"))?;
            let cell = self
                .document
                .cell(id)
                .ok_or_else(|| fail("Cell identity does not belong to this document"))?;
            if place.axis.is_none()
                || cell.native_type != "f32"
                || !unflagged_state(cell.state.as_deref())
            {
                return Err(fail(
                    "Only an unflagged float32 axis point can be set this way",
                ));
            }
            let next = match text {
                "-inf" => f32::NEG_INFINITY,
                text => number::parse(text)
                    .ok_or_else(|| fail("An axis point has to be a finite float32 number"))?,
            };
            let current = self.value(id)?;
            let same = match current.trim() {
                "-inf" => next == f32::NEG_INFINITY,
                current => {
                    number::parse(current).is_some_and(|now| now.to_bits() == next.to_bits())
                }
            };
            if !same {
                edits.push(Edit {
                    cell_id: id.to_owned(),
                    before: current.to_owned(),
                    after: text.to_owned(),
                });
            }
        }
        if edits.is_empty() {
            return Ok(0);
        }
        let revision = self.revision.checked_add(1).ok_or_else(|| {
            fail("Session revision limit reached; reopen the configuration before editing")
        })?;
        let changed = edits.len();
        for edit in &edits {
            self.set_value(&edit.cell_id, &edit.after);
        }
        self.undo.push(EditAction(edits));
        self.redo.clear();
        self.revision = revision;
        Ok(changed)
    }

    /// Non-mutating batch validation. Returns changed cells in proposal order;
    /// `before` is current session text, and `after` uses stage's f32 semantics.
    pub fn preview_many(&self, proposals: &[(&str, &str)]) -> Result<Vec<CalibrationChange>> {
        self.prepare_many(proposals).map(|edits| {
            edits
                .into_iter()
                .map(|edit| {
                    let location = self.document.lookup[&edit.cell_id];
                    let item = &self.document.items[location.item];
                    let cell = &item.cells[location.cell];
                    CalibrationChange {
                        cell_id: edit.cell_id,
                        item_name: item.name.clone(),
                        site: cell.site.clone(),
                        before: edit.before,
                        after: edit.after,
                    }
                })
                .collect()
        })
    }

    /// Monotonic state identity for rejecting previews made before edits/history.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo(&mut self) -> bool {
        let Some(revision) = self.revision.checked_add(1) else {
            return false;
        };
        let Some(action) = self.undo.pop() else {
            return false;
        };
        for edit in action.0.iter().rev() {
            self.set_value(&edit.cell_id, &edit.before);
        }
        self.redo.push(action);
        self.revision = revision;
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(revision) = self.revision.checked_add(1) else {
            return false;
        };
        let Some(action) = self.redo.pop() else {
            return false;
        };
        for edit in &action.0 {
            self.set_value(&edit.cell_id, &edit.after);
        }
        self.undo.push(action);
        self.revision = revision;
        true
    }
    fn set_value(&mut self, id: &str, text: &str) {
        if self
            .document
            .cell(id)
            .is_some_and(|cell| cell.original_text == text)
        {
            self.staged.remove(id);
        } else {
            self.staged.insert(id.to_owned(), text.to_owned());
        }
    }
    pub fn changes(&self) -> Vec<CalibrationChange> {
        self.document
            .items
            .iter()
            .flat_map(|item| {
                item.cells.iter().filter_map(|cell| {
                    self.staged.get(&cell.id).map(|after| CalibrationChange {
                        cell_id: cell.id.clone(),
                        item_name: item.name.clone(),
                        site: cell.site.clone(),
                        before: cell.original_text.clone(),
                        after: after.clone(),
                    })
                })
            })
            .collect()
    }
    pub fn build_export(&self) -> Result<Vec<u8>> {
        if self.staged.is_empty() {
            return Ok(self.document.source.clone());
        }
        let mut selected: Vec<_> = self
            .document
            .all_cells()
            .filter(|cell| self.staged.contains_key(&cell.id))
            .collect();
        selected.sort_by_key(|cell| cell.byte_span.start);
        let mut output = Vec::with_capacity(self.document.source.len());
        let mut position = 0;
        for cell in selected {
            let span = cell.byte_span.clone();
            let expected = self.document.encoding.encode(&cell.original_text);
            if span.start < position
                || self.document.source.get(span.clone()) != Some(expected.as_slice())
            {
                return Err(fail(
                    "Original numeric byte span is inconsistent; export refused",
                ));
            }
            output.extend_from_slice(&self.document.source[position..span.start]);
            output.extend_from_slice(&self.document.encoding.encode(&self.staged[&cell.id]));
            position = span.end;
        }
        output.extend_from_slice(&self.document.source[position..]);
        if output.len() > MAX_FILE_BYTES {
            return Err(fail("Edited output exceeds the 32 MiB size limit"));
        }
        self.verify_readback(&output)?;
        Ok(output)
    }
    fn verify_readback(&self, bytes: &[u8]) -> Result<()> {
        let reopened = CalibrationDocument::load(bytes, self.document.source_name.clone())?;
        if reopened.lookup.len() != self.document.lookup.len() {
            return Err(fail("Export readback changed document structure"));
        }
        for cell in self.document.all_cells() {
            let other = reopened
                .cell(&cell.id)
                .ok_or_else(|| fail("Export readback changed document structure"))?;
            if other.original_text != self.value(&cell.id)? {
                return Err(fail("Export readback does not match staged native values"));
            }
        }
        Ok(())
    }
}
/// Whether a label can be written into a tune as an enum value as it is.
pub(crate) fn plain_enum_label(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text == text.trim()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " ._-+()/".contains(c))
}

pub fn compact_native_number(text: &str) -> String {
    number::parse(text).map_or_else(
        || text.to_owned(),
        |n| {
            let plain = n.to_string();
            let sci = format!("{n:e}");
            if sci.len() < plain.len() && plain.len() > 12 {
                sci
            } else {
                plain
            }
        },
    )
}
