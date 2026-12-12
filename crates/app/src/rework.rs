//! A table's values worked out again for new axis points, so that moving
//! or adding a point leaves the shape of the table as it was.

/// Where a value sits among an axis's points: the point at or before it
/// and how far it is toward the next, from 0 to 1. Beyond either end it
/// is held at the end, as an ECU holds a table.
fn between(axis: &[f64], value: f64) -> (usize, f64) {
    for (index, pair) in axis.windows(2).enumerate() {
        if value <= pair[1] {
            let share = (value - pair[0]) / (pair[1] - pair[0]);
            return (index, share.clamp(0.0, 1.0));
        }
    }
    (
        axis.len().saturating_sub(2),
        if axis.len() > 1 { 1.0 } else { 0.0 },
    )
}

/// The table read at new points. `rows` is the old table, a row for each
/// old point down and a value for each old point across. The answer is
/// laid out the same way for the new points. Each new value is read
/// between the four old cells around it.
pub fn rework(
    old_across: &[f64],
    old_down: &[f64],
    rows: &[Vec<f64>],
    new_across: &[f64],
    new_down: &[f64],
) -> Vec<Vec<f64>> {
    let at =
        |column: usize, row: usize| rows[row.min(rows.len() - 1)][column.min(rows[0].len() - 1)];
    new_down
        .iter()
        .map(|down| {
            let (row, down_share) = between(old_down, *down);
            new_across
                .iter()
                .map(|across| {
                    let (column, across_share) = between(old_across, *across);
                    let mix = |a: f64, b: f64, share: f64| a + (b - a) * share;
                    mix(
                        mix(at(column, row), at(column + 1, row), across_share),
                        mix(at(column, row + 1), at(column + 1, row + 1), across_share),
                        down_share,
                    )
                })
                .collect()
        })
        .collect()
}

/// A list of axis points as typed: numbers with spaces or commas between,
/// rising from each to the next.
pub fn points(text: &str) -> Result<Vec<f64>, String> {
    let found: Vec<f64> = text
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("\"{part}\" is not a number."))
        })
        .collect::<Result<_, _>>()?;
    if found.is_empty() {
        return Err("An axis needs at least one point.".to_owned());
    }
    if found.windows(2).any(|pair| pair[1] <= pair[0]) {
        return Err("The points have to rise from each one to the next.".to_owned());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_keeps_its_shape_when_its_points_move() {
        // 10 across at 1000 and 3000 rpm, twice that one row down.
        let (across, down) = ([1000.0, 3000.0], [50.0, 100.0]);
        let rows = vec![vec![10.0, 30.0], vec![20.0, 60.0]];
        // The same points give the same table.
        assert_eq!(rework(&across, &down, &rows, &across, &down), rows);
        // A point added half way reads half way between its neighbours.
        let more = rework(&across, &down, &rows, &[1000.0, 2000.0, 3000.0], &down);
        assert_eq!(more, [[10.0, 20.0, 30.0], [20.0, 40.0, 60.0]]);
        // Both ways at once, and held at the edge beyond the old points.
        let moved = rework(
            &across,
            &down,
            &rows,
            &[500.0, 2000.0, 4000.0],
            &[75.0, 150.0],
        );
        assert_eq!(moved, [[15.0, 30.0, 45.0], [20.0, 40.0, 60.0]]);
        // A table with one row, and one with a single value.
        let row = rework(&across, &[0.0], &[vec![10.0, 30.0]], &[1500.0], &[0.0]);
        assert_eq!(row, [[15.0]]);
        let one = rework(&[0.0], &[0.0], &[vec![7.0]], &[0.0, 5.0], &[0.0]);
        assert_eq!(one, [[7.0, 7.0]]);
    }

    #[test]
    fn points_are_read_as_typed_and_have_to_rise() {
        assert_eq!(
            points("0 500, 1000;1500.5"),
            Ok(vec![0.0, 500.0, 1000.0, 1500.5])
        );
        assert!(points("0 500 500").unwrap_err().contains("rise"));
        assert!(points("0 fast").unwrap_err().contains("\"fast\""));
        assert!(points("  ").is_err());
    }
}
