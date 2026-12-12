//! Compare the open tune with another one, with no GUI dependency.

use std::collections::BTreeMap;

use ecuworkbench_core::ecu::{Site, Table, TableId, TableSummary, TuneDocument};

use crate::model::full_name;

/// One table that is not the same in both tunes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDifference {
    pub id: TableId,
    pub name: String,
    /// Cells whose value differs. Zero when the tables cannot be lined up.
    pub changed: usize,
    /// Why the tables cannot be compared cell by cell, when that is so.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Comparison {
    pub tables: Vec<TableDifference>,
    /// Tables only the open tune has, and only the other has, by name.
    pub only_mine: Vec<String>,
    pub only_other: Vec<String>,
    /// Inputs and outputs assigned differently: `(function, mine, other)`.
    pub io: Vec<(String, String, String)>,
    /// How many tables are identical.
    pub same: usize,
}

/// The value at a site with any staged change applied.
fn current(table: &Table, drafts: Option<&BTreeMap<Site, String>>, site: Site) -> Option<String> {
    drafts
        .and_then(|draft| draft.get(&site).cloned())
        .or_else(|| table.cell(site).map(|cell| cell.text.clone()))
}

/// Cells that differ between two readings of the same table, or why they
/// cannot be compared.
pub fn differing_cells(
    mine: &Table,
    drafts: Option<&BTreeMap<Site, String>>,
    other: &Table,
) -> Result<usize, String> {
    if mine.shape() != other.shape() {
        return Err("The table is a different size in the other tune.".to_owned());
    }
    let labels = |table: &Table| -> Vec<Vec<String>> {
        table.axes.iter().map(|axis| axis.labels.clone()).collect()
    };
    if labels(mine) != labels(other) {
        return Err("The axes are different in the other tune.".to_owned());
    }
    Ok(mine
        .cells
        .iter()
        .filter(|cell| {
            current(mine, drafts, cell.site) != other.cell(cell.site).map(|c| c.text.clone())
        })
        .count())
}

pub fn compare(
    mine: &dyn TuneDocument,
    other: &dyn TuneDocument,
    drafts: &BTreeMap<TableId, BTreeMap<Site, String>>,
    io_drafts: &BTreeMap<String, String>,
) -> Comparison {
    let mut result = Comparison::default();
    let theirs: BTreeMap<TableId, TableSummary> = other
        .tables()
        .into_iter()
        .map(|table| (table.id.clone(), table))
        .collect();
    let mut seen = Vec::new();
    for summary in mine.tables() {
        let name = full_name(&summary);
        if !theirs.contains_key(&summary.id) {
            result.only_mine.push(name);
            continue;
        }
        seen.push(summary.id.clone());
        let (Ok(a), Ok(b)) = (mine.table(&summary.id), other.table(&summary.id)) else {
            continue;
        };
        match differing_cells(&a, drafts.get(&summary.id), &b) {
            Ok(0) => result.same += 1,
            Ok(changed) => result.tables.push(TableDifference {
                id: summary.id,
                name,
                changed,
                note: String::new(),
            }),
            Err(note) => result.tables.push(TableDifference {
                id: summary.id,
                name,
                changed: 0,
                note,
            }),
        }
    }
    result.only_other = theirs
        .values()
        .filter(|table| !seen.contains(&table.id))
        .map(full_name)
        .collect();
    if let (Some(a), Some(b)) = (mine.io(), other.io()) {
        for function in &a.functions {
            let assigned = io_drafts.get(&function.id).unwrap_or(&function.assigned);
            if let Some(theirs) = b.functions.iter().find(|known| known.id == function.id)
                && theirs.assigned != *assigned
            {
                result.io.push((
                    function.name.clone(),
                    assigned.clone(),
                    theirs.assigned.clone(),
                ));
            }
        }
    }
    result.tables.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

/// The other tune's table read at this tune's axis points, for when the
/// two have different points or a different number of them. Each value is
/// read between the other tune's cells around it and held at the edge
/// beyond them, then written with the decimals this tune's cell shows.
/// Only cells that would change are returned.
pub fn fitted(mine: &Table, other: &Table, plane: u64) -> Result<Vec<(Site, String)>, String> {
    use ecuworkbench_core::ecu::AxisRole;
    let points = |table: &Table, role: AxisRole| -> Result<Vec<f64>, String> {
        match table.axes.iter().find(|axis| axis.role == role) {
            Some(axis) if axis.labels.len() > 1 => axis
                .labels
                .iter()
                .map(|label| label.trim().parse::<f64>())
                .collect::<Result<_, _>>()
                .map_err(|_| {
                    "An axis here is not numbers, so the values cannot be fitted.".to_owned()
                }),
            _ => Ok(vec![0.0]),
        }
    };
    let (my_across, my_down) = (points(mine, AxisRole::X)?, points(mine, AxisRole::Y)?);
    let (their_across, their_down) = (points(other, AxisRole::X)?, points(other, AxisRole::Y)?);
    if (my_across.len() > 1) != (their_across.len() > 1)
        || (my_down.len() > 1) != (their_down.len() > 1)
    {
        return Err(
            "The other tune's table does not have the same axes, so its values cannot be fitted."
                .to_owned(),
        );
    }
    let unit = |table: &Table, role: AxisRole| {
        table
            .axes
            .iter()
            .find(|axis| axis.role == role)
            .map(|axis| axis.unit.clone())
    };
    for role in [AxisRole::X, AxisRole::Y] {
        if unit(mine, role) != unit(other, role) {
            return Err(
                "An axis is in a different unit in the other tune, so its values cannot be fitted."
                    .to_owned(),
            );
        }
    }
    let their_plane = if other.shape()[2] as u64 > plane {
        plane
    } else {
        0
    };
    let rows: Vec<Vec<f64>> = (0..their_down.len() as u64)
        .map(|y| {
            (0..their_across.len() as u64)
                .map(|x| {
                    other
                        .cell([x, y, their_plane])
                        .and_then(|cell| cell.text.trim().parse::<f64>().ok())
                        .ok_or_else(|| {
                            "The other tune's table is not all numbers, so it cannot be fitted."
                                .to_owned()
                        })
                })
                .collect()
        })
        .collect::<Result<_, _>>()?;
    let worked = crate::rework::rework(&their_across, &their_down, &rows, &my_across, &my_down);
    let mut values = Vec::new();
    for (y, row) in worked.iter().enumerate() {
        for (x, value) in row.iter().enumerate() {
            let site = [x as u64, y as u64, plane];
            let Some(cell) = mine.cell(site) else {
                continue;
            };
            let decimals = cell
                .text
                .trim()
                .split_once('.')
                .map_or(0, |(_, part)| part.len());
            let text = format!("{value:.decimals$}");
            if text != cell.text.trim() {
                values.push((site, text));
            }
        }
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecuworkbench_core::ecu::{Axis, AxisRole, Cell, EditPolicy};

    fn table(across: &[&str], down: &[&str], values: &[&[&str]]) -> Table {
        let axis = |role, unit: &str, labels: &[&str]| Axis {
            role,
            name: String::new(),
            unit: unit.into(),
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            channel: None,
        };
        Table {
            summary: TableSummary {
                single: false,
                id: TableId::new("fuel"),
                name: "Fuel".into(),
                group: Vec::new(),
                unit: "%".into(),
                edit: EditPolicy::Editable,
            },
            axes: vec![
                axis(AxisRole::X, "rpm", across),
                axis(AxisRole::Y, "kPa", down),
            ],
            cells: values
                .iter()
                .enumerate()
                .flat_map(|(y, row)| {
                    row.iter().enumerate().map(move |(x, text)| Cell {
                        site: [x as u64, y as u64, 0],
                        text: (*text).to_owned(),
                        native: None,
                        editable: true,
                    })
                })
                .collect(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn another_tunes_table_is_fitted_to_this_tunes_axis_points() {
        // Theirs runs 50 at 1,000 rpm to 70 at 3,000, ten more at 100 kPa.
        let theirs = table(
            &["1000", "3000"],
            &["50", "100"],
            &[&["50", "70"], &["60", "80"]],
        );
        // Mine has a point between, one beyond the end, and other loads.
        let mine = table(
            &["1000", "2000", "4000"],
            &["50", "75"],
            &[&["50.0", "0.0", "0.0"], &["0.0", "0.0", "0.0"]],
        );
        let values = fitted(&mine, &theirs, 0).unwrap();
        let at = |site: Site| {
            values
                .iter()
                .find(|(found, _)| *found == site)
                .map(|(_, text)| text.as_str())
        };
        assert_eq!(at([0, 0, 0]), None, "already 50.0, so left alone");
        assert_eq!(at([1, 0, 0]), Some("60.0"), "halfway along");
        assert_eq!(at([2, 0, 0]), Some("70.0"), "held at the end");
        assert_eq!(
            at([1, 1, 0]),
            Some("65.0"),
            "halfway along and halfway down"
        );
        // A different unit along an axis is refused.
        let mut psi = theirs.clone();
        psi.axes[1].unit = "psi".into();
        assert!(
            fitted(&mine, &psi, 0)
                .unwrap_err()
                .contains("different unit")
        );
    }
}
