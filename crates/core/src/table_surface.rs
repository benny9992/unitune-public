//! One-pass selected-surface tools with exact current values and reviewed staging.
use crate::{
    CalibrationCell, CalibrationItem, CalibrationItemKind, CalibrationSession, MAX_CELLS, Result,
    fail, number,
    package_units::{DisplayProfile, native_float},
    table_edit::{TableEditCell, TableEditPreview},
};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableSurfaceOperation {
    Smooth,
    /// Physical-axis line interpolation, or four-corner bilinear interpolation.
    Interpolate,
    InterpolateX,
    InterpolateY,
}

#[derive(Clone, Debug)]
pub struct TableSurfacePreview {
    preview: TableEditPreview,
}

impl TableSurfacePreview {
    /// `cell_ids` is a complete row-major rectangle in the caller's visible order.
    /// Coordinates, values and interpolation axes come from this session; the
    /// caller supplies no numeric values or interpolation weights.
    pub fn new(
        session: &CalibrationSession,
        profile: Option<&DisplayProfile>,
        cell_ids: &[&str],
        columns: usize,
        operation: TableSurfaceOperation,
    ) -> Result<Self> {
        if cell_ids.is_empty()
            || cell_ids.len() > MAX_CELLS
            || columns == 0
            || !cell_ids.len().is_multiple_of(columns)
        {
            return Err(fail(
                "Select a complete nonempty table rectangle within the cell count limit",
            ));
        }
        let rows = cell_ids.len() / columns;
        let document = session.document();
        if profile.is_some_and(|profile| profile.calibration_hash() != document.source_hash()) {
            return Err(fail(
                "Display profile does not belong to this calibration source",
            ));
        }
        let mut seen = HashSet::with_capacity(cell_ids.len());
        let mut table_plane = None;
        let mut cells = Vec::with_capacity(cell_ids.len());
        let mut current = Vec::with_capacity(cell_ids.len());
        for &id in cell_ids {
            if !seen.insert(id) {
                return Err(fail(
                    "A surface rectangle cannot contain duplicate cell identities",
                ));
            }
            let location = document
                .lookup
                .get(id)
                .ok_or_else(|| fail("Cell identity does not belong to this document"))?;
            let item = &document.items[location.item];
            if location.axis.is_some() || item.kind() != CalibrationItemKind::Table {
                return Err(fail("Surface operations target Table Body cells only"));
            }
            let cell = &item.cells[location.cell];
            let identity = (location.item, cell.z());
            if table_plane.is_some_and(|first| first != identity) {
                return Err(fail(
                    "A surface rectangle must belong to one table and one Z plane",
                ));
            }
            table_plane = Some(identity);
            if cell.native_type() != "f32"
                || cells
                    .first()
                    .is_some_and(|first: &&CalibrationCell| first.unit() != cell.unit())
            {
                return Err(fail(
                    "Every surface cell must contain compatible finite f32 values",
                ));
            }
            let before = session.value(id)?;
            let native = number::parse(before).ok_or_else(|| {
                fail("Current surface value is not a finite native float32 number")
            })?;
            let value = match profile {
                Some(profile) => profile
                    .display_numeric_value(cell, before)
                    .ok_or_else(|| fail("Current surface value cannot be projected"))?,
                None => f64::from(native),
            };
            cells.push(cell);
            current.push(value);
        }
        let xs: Vec<_> = cells[..columns].iter().map(|cell| cell.x()).collect();
        let ys: Vec<_> = cells.iter().step_by(columns).map(|cell| cell.y()).collect();
        for (i, cell) in cells.iter().enumerate() {
            if cell.x() != xs[i % columns] || cell.y() != ys[i / columns] {
                return Err(fail(
                    "Surface cells must form one complete row-major rectangle",
                ));
            }
        }
        let mode = operation.mode(columns, rows)?;
        let item = &document.items[table_plane.expect("nonempty validated rectangle").0];
        let x_weights = if matches!(mode, Mode::X | Mode::Box) {
            Some(axis_weights(session, item, "X", &xs)?)
        } else {
            None
        };
        let y_weights = if matches!(mode, Mode::Y | Mode::Box) {
            Some(axis_weights(session, item, "Y", &ys)?)
        } else {
            None
        };
        let mut proposals = Vec::new();
        for row in 0..rows {
            for column in 0..columns {
                let i = row * columns + column;
                let result = match mode {
                    Mode::SmoothX if column > 0 && column + 1 < columns => {
                        Some((current[i - 1] + current[i] + current[i + 1]) / 3.0)
                    }
                    Mode::SmoothY if row > 0 && row + 1 < rows => {
                        Some((current[i - columns] + current[i] + current[i + columns]) / 3.0)
                    }
                    Mode::SmoothBox
                        if column > 0 && column + 1 < columns && row > 0 && row + 1 < rows =>
                    {
                        Some(
                            (current[i]
                                + current[i - 1]
                                + current[i + 1]
                                + current[i - columns]
                                + current[i + columns])
                                / 5.0,
                        )
                    }
                    Mode::X if column > 0 && column + 1 < columns => Some(lerp(
                        current[row * columns],
                        current[(row + 1) * columns - 1],
                        x_weights.as_ref().expect("X weights")[column],
                    )),
                    Mode::Y if row > 0 && row + 1 < rows => Some(lerp(
                        current[column],
                        current[(rows - 1) * columns + column],
                        y_weights.as_ref().expect("Y weights")[row],
                    )),
                    Mode::Box
                        if !((row == 0 || row + 1 == rows)
                            && (column == 0 || column + 1 == columns)) =>
                    {
                        let x = x_weights.as_ref().expect("X weights")[column];
                        let y = y_weights.as_ref().expect("Y weights")[row];
                        Some(lerp(
                            lerp(current[0], current[columns - 1], x),
                            lerp(
                                current[(rows - 1) * columns],
                                current[rows * columns - 1],
                                x,
                            ),
                            y,
                        ))
                    }
                    _ => None,
                };
                let Some(result) = result else { continue };
                let cell = cells[i];
                if !cell.is_editable() {
                    return Err(fail(
                        "Every surface interior target must be an editable finite f32 cell",
                    ));
                }
                if !result.is_finite() {
                    return Err(fail("Surface arithmetic produced a nonfinite result"));
                }
                let after = match profile {
                    Some(profile) => profile.native_numeric_input(cell, result)?,
                    None => number::canonical(native_float(result).ok_or_else(|| fail("Surface result must retain a finite native float32 value without nonzero underflow"))?),
                };
                // Preserve exact identity tokens/bits, including negative zero;
                // the conversion above still validates the result's limits.
                let after = if result == current[i] {
                    session.value(cell.id())?.to_owned()
                } else {
                    after
                };
                proposals.push((cell.id(), after));
            }
        }
        TableEditPreview::from_proposals(session, profile, cell_ids, &proposals)
            .map(|preview| Self { preview })
    }

    pub fn cells(&self) -> &[TableEditCell] {
        self.preview.cells()
    }
    pub fn changed_count(&self) -> usize {
        self.preview.changed_count()
    }
    pub fn stage(&self, session: &mut CalibrationSession) -> Result<usize> {
        self.preview.stage(session)
    }
}

#[derive(Clone, Copy)]
enum Mode {
    SmoothX,
    SmoothY,
    SmoothBox,
    X,
    Y,
    Box,
}

impl TableSurfaceOperation {
    fn mode(self, columns: usize, rows: usize) -> Result<Mode> {
        match self {
            Self::Smooth if rows == 1 && columns >= 3 => Ok(Mode::SmoothX),
            Self::Smooth if columns == 1 && rows >= 3 => Ok(Mode::SmoothY),
            Self::Smooth if columns >= 3 && rows >= 3 => Ok(Mode::SmoothBox),
            Self::InterpolateX if columns >= 3 => Ok(Mode::X),
            Self::InterpolateY if rows >= 3 => Ok(Mode::Y),
            Self::Interpolate if rows == 1 && columns >= 3 => Ok(Mode::X),
            Self::Interpolate if columns == 1 && rows >= 3 => Ok(Mode::Y),
            Self::Interpolate if columns >= 2 && rows >= 2 && (columns >= 3 || rows >= 3) => {
                Ok(Mode::Box)
            }
            _ => Err(fail(
                "Select at least one interior cell: three sites along the interpolation axis, or a three-by-three block for Smooth",
            )),
        }
    }
}

fn lerp(first: f64, last: f64, weight: f64) -> f64 {
    if weight == 0.0 {
        first
    } else if weight == 1.0 {
        last
    } else {
        first + (last - first) * weight
    }
}

fn axis_weights(
    session: &CalibrationSession,
    item: &CalibrationItem,
    name: &str,
    sites: &[u32],
) -> Result<Vec<f64>> {
    let mut axes = item.axes().iter().filter(|axis| axis.name() == name);
    let axis = axes
        .next()
        .ok_or_else(|| fail(format!("Interpolation requires a numeric {name} axis")))?;
    if axes.next().is_some() || axis.native_type() != "f32" {
        return Err(fail(format!(
            "Interpolation requires an unambiguous numeric {name} axis"
        )));
    }
    let mut positions = Vec::with_capacity(sites.len());
    for &site in sites {
        let mut matches = axis.cells().iter().filter(|cell| {
            if name == "X" {
                cell.x() == site
            } else {
                cell.y() == site
            }
        });
        let cell = matches
            .next()
            .ok_or_else(|| fail(format!("Interpolation is missing {name} axis site {site}")))?;
        if matches.next().is_some() || cell.native_type() != "f32" || cell.unit() != axis.unit() {
            return Err(fail(format!(
                "Interpolation has ambiguous {name} axis site {site}"
            )));
        }
        let value = number::parse(session.value(cell.id())?).ok_or_else(|| {
            fail(format!(
                "Interpolation requires finite {name} axis positions"
            ))
        })?;
        positions.push(f64::from(value));
    }
    let ascending = positions[1] > positions[0];
    if positions.windows(2).any(|pair| {
        if ascending {
            pair[1] <= pair[0]
        } else {
            pair[1] >= pair[0]
        }
    }) {
        return Err(fail(format!(
            "Interpolation requires strictly monotonic {name} axis positions"
        )));
    }
    let first = positions[0];
    let distance = positions[positions.len() - 1] - first;
    Ok(positions
        .into_iter()
        .map(|value| (value - first) / distance)
        .collect())
}
