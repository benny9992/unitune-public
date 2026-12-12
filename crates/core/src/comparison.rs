//! Read-only comparison of supported observations in immutable saved sources.
use crate::{CalibrationDocument, CalibrationError, CalibrationItemKind, Result, fail, number};

pub const MAX_COMPARISON_OBSERVATIONS: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationLocation {
    Item {
        item: usize,
    },
    Axis {
        item: usize,
        axis: usize,
    },
    Cell {
        item: usize,
        axis: Option<usize>,
        cell: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DifferenceKind {
    Added,
    Removed,
    Metadata,
    Value,
    LiteralOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DifferenceRow {
    pub primary: Option<ObservationLocation>,
    pub reference: Option<ObservationLocation>,
    pub kind: DifferenceKind,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DifferenceCounts {
    pub added: usize,
    pub removed: usize,
    pub metadata: usize,
    pub value: usize,
    pub literal_only: usize,
}

#[derive(Debug, Clone)]
pub struct SourceComparison {
    primary_hash: String,
    reference_hash: String,
    bytes_identical: bool,
    primary_observations: usize,
    reference_observations: usize,
    rows: Vec<DifferenceRow>,
    counts: DifferenceCounts,
}
impl SourceComparison {
    pub fn primary_hash(&self) -> &str {
        &self.primary_hash
    }
    pub fn reference_hash(&self) -> &str {
        &self.reference_hash
    }
    pub fn bytes_identical(&self) -> bool {
        self.bytes_identical
    }
    pub fn primary_observations(&self) -> usize {
        self.primary_observations
    }
    pub fn reference_observations(&self) -> usize {
        self.reference_observations
    }
    pub fn rows(&self) -> &[DifferenceRow] {
        &self.rows
    }
    pub fn counts(&self) -> DifferenceCounts {
        self.counts
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Observation<'a> {
    pub item_name: &'a str,
    pub item_kind: CalibrationItemKind,
    pub role: &'a str,
    pub coordinates: Option<[u32; 3]>,
    pub native_type: &'a str,
    pub unit: &'a str,
    pub state: Option<&'a str>,
    pub literal: Option<&'a str>,
    pub cell_id: Option<&'a str>,
    /// Some for Table Body/Cells or axis Cells observations; None for cells and Parameter summaries.
    pub container_present: Option<bool>,
    pub declared_native_type: Option<&'a str>,
    pub declared_unit: Option<&'a str>,
}

pub fn observation(
    document: &CalibrationDocument,
    location: ObservationLocation,
) -> Option<Observation<'_>> {
    let (item_index, axis_index, cell_index) = match location {
        ObservationLocation::Item { item } => (item, None, None),
        ObservationLocation::Axis { item, axis } => (item, Some(axis), None),
        ObservationLocation::Cell { item, axis, cell } => (item, axis, Some(cell)),
    };
    let item = document.items().get(item_index)?;
    let axis = match axis_index {
        Some(index) => Some(item.axes().get(index)?),
        None => None,
    };
    let role = if let Some(axis) = axis {
        axis.name()
    } else if cell_index.is_none() {
        "Item"
    } else {
        match item.kind() {
            CalibrationItemKind::Table => "Body",
            CalibrationItemKind::Parameter => "Parameter",
        }
    };
    let cell = match cell_index {
        Some(index) => Some(axis.map_or(item.cells(), |axis| axis.cells()).get(index)?),
        None => None,
    };
    let declared = if cell.is_some() {
        None
    } else if let Some(axis) = axis {
        Some((
            axis.has_cells_container(),
            axis.declared_native_type(),
            axis.declared_unit(),
        ))
    } else if item.kind() == CalibrationItemKind::Table {
        Some((
            item.has_body_container(),
            item.declared_native_type(),
            item.declared_unit(),
        ))
    } else {
        None
    };
    Some(Observation {
        item_name: item.name(),
        item_kind: item.kind(),
        role,
        coordinates: cell.map(|cell| cell.coordinates()),
        native_type: cell.map_or_else(
            || {
                declared.map_or(item.native_type(), |(_, native_type, _)| {
                    native_type.unwrap_or("")
                })
            },
            |cell| cell.native_type(),
        ),
        unit: cell.map_or_else(
            || declared.map_or(item.unit(), |(_, _, unit)| unit.unwrap_or("")),
            |cell| cell.unit(),
        ),
        state: cell.and_then(|cell| cell.state()),
        literal: cell.map(|cell| cell.source_literal()),
        cell_id: cell.map(|cell| cell.id()),
        container_present: declared.map(|(present, _, _)| present),
        declared_native_type: declared.and_then(|(_, native_type, _)| native_type),
        declared_unit: declared.and_then(|(_, _, unit)| unit),
    })
}

fn check_cancelled(cancelled: &impl Fn() -> bool) -> Result<()> {
    if cancelled() {
        Err(fail(
            "COMPARISON_CANCELLED: saved source comparison cancelled; no result published",
        ))
    } else {
        Ok(())
    }
}

fn limit_error() -> CalibrationError {
    fail(format!(
        "COMPARISON_LIMIT: combined input exceeds {MAX_COMPARISON_OBSERVATIONS} supported observations"
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key<'a> {
    name: &'a str,
    kind: u8,
    role: &'a str,
    coordinates: Option<[u32; 3]>,
}
struct Indexed<'a> {
    key: Key<'a>,
    location: ObservationLocation,
}

fn observation_count(
    document: &CalibrationDocument,
    cancelled: &impl Fn() -> bool,
) -> Result<usize> {
    let mut count = 0usize;
    for item in document.items() {
        check_cancelled(cancelled)?;
        for additional in std::iter::once(1 + item.cells().len())
            .chain(item.axes().iter().map(|axis| 1 + axis.cells().len()))
        {
            count = count
                .checked_add(additional)
                .filter(|count| *count <= MAX_COMPARISON_OBSERVATIONS)
                .ok_or_else(limit_error)?;
        }
    }
    Ok(count)
}

fn index<'a>(
    document: &'a CalibrationDocument,
    count: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<Indexed<'a>>> {
    let mut result = Vec::with_capacity(count);
    let mut push = |location| {
        check_cancelled(cancelled)?;
        let value =
            observation(document, location).expect("location built from this immutable document");
        result.push(Indexed {
            key: Key {
                name: value.item_name,
                kind: match value.item_kind {
                    CalibrationItemKind::Parameter => 0,
                    CalibrationItemKind::Table => 1,
                },
                role: value.role,
                coordinates: value.coordinates,
            },
            location,
        });
        Ok(())
    };
    for (item_index, item) in document.items().iter().enumerate() {
        push(ObservationLocation::Item { item: item_index })?;
        for cell in 0..item.cells().len() {
            push(ObservationLocation::Cell {
                item: item_index,
                axis: None,
                cell,
            })?;
        }
        for (axis_index, axis) in item.axes().iter().enumerate() {
            push(ObservationLocation::Axis {
                item: item_index,
                axis: axis_index,
            })?;
            for cell in 0..axis.cells().len() {
                push(ObservationLocation::Cell {
                    item: item_index,
                    axis: Some(axis_index),
                    cell,
                })?;
            }
        }
    }
    result.sort_unstable_by_key(|value| value.key);
    check_cancelled(cancelled)?;
    Ok(result)
}

fn difference(before: Observation<'_>, after: Observation<'_>) -> Option<DifferenceKind> {
    if before.native_type != after.native_type
        || before.unit != after.unit
        || before.state != after.state
        || before.container_present != after.container_present
        || before.declared_native_type != after.declared_native_type
        || before.declared_unit != after.declared_unit
    {
        Some(DifferenceKind::Metadata)
    } else if before.literal == after.literal {
        None
    } else {
        let numeric_change = before.native_type == "f32"
            && before
                .literal
                .and_then(number::parse)
                .zip(after.literal.and_then(number::parse))
                .is_some_and(|(a, b)| a.to_bits() != b.to_bits());
        Some(if numeric_change {
            DifferenceKind::Value
        } else {
            DifferenceKind::LiteralOnly
        })
    }
}

pub fn compare_sources(
    primary: &CalibrationDocument,
    reference: &CalibrationDocument,
    cancelled: &impl Fn() -> bool,
) -> Result<SourceComparison> {
    check_cancelled(cancelled)?;
    let primary_observations = observation_count(primary, cancelled)?;
    let reference_observations = observation_count(reference, cancelled)?;
    if primary_observations
        .checked_add(reference_observations)
        .is_none_or(|count| count > MAX_COMPARISON_OBSERVATIONS)
    {
        return Err(limit_error());
    }
    let primary_index = index(primary, primary_observations, cancelled)?;
    let reference_index = index(reference, reference_observations, cancelled)?;
    let mut comparison = SourceComparison {
        primary_hash: primary.source_hash().into(),
        reference_hash: reference.source_hash().into(),
        bytes_identical: primary.source == reference.source,
        primary_observations: primary_index.len(),
        reference_observations: reference_index.len(),
        rows: vec![],
        counts: DifferenceCounts::default(),
    };
    let (mut left, mut right) = (0, 0);
    while left < primary_index.len() || right < reference_index.len() {
        check_cancelled(cancelled)?;
        let before = primary_index.get(left);
        let after = reference_index.get(right);
        let row = match (before, after) {
            (Some(before), Some(after)) if before.key == after.key => {
                left += 1;
                right += 1;
                let a = observation(primary, before.location).expect("indexed immutable location");
                let b = observation(reference, after.location).expect("indexed immutable location");
                difference(a, b).map(|kind| DifferenceRow {
                    primary: Some(before.location),
                    reference: Some(after.location),
                    kind,
                })
            }
            (Some(before), after) if after.is_none_or(|after| before.key < after.key) => {
                left += 1;
                Some(DifferenceRow {
                    primary: Some(before.location),
                    reference: None,
                    kind: DifferenceKind::Removed,
                })
            }
            (_, Some(after)) => {
                right += 1;
                Some(DifferenceRow {
                    primary: None,
                    reference: Some(after.location),
                    kind: DifferenceKind::Added,
                })
            }
            _ => unreachable!("at least one indexed observation remains"),
        };
        if let Some(row) = row {
            match row.kind {
                DifferenceKind::Added => comparison.counts.added += 1,
                DifferenceKind::Removed => comparison.counts.removed += 1,
                DifferenceKind::Metadata => comparison.counts.metadata += 1,
                DifferenceKind::Value => comparison.counts.value += 1,
                DifferenceKind::LiteralOnly => comparison.counts.literal_only += 1,
            }
            comparison.rows.push(row);
        }
    }
    check_cancelled(cancelled)?;
    Ok(comparison)
}
