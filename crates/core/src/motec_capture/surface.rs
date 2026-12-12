//! Legacy Decimal-context selection tools, separate from native Analyse surfaces.
use super::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacySurfaceMode {
    Smooth,
    Interpolate,
}
pub fn legacy_surface_changes(
    mode: LegacySurfaceMode,
    xs: &[(u32, f64)],
    ys: &[(u32, f64)],
    selected: &[[u32; 3]],
    baseline: &BTreeMap<[u32; 3], String>,
    mut cancelled: impl FnMut() -> bool,
) -> Result<BTreeMap<[u32; 3], String>, CaptureError> {
    use super::surface_decimal::Decimal;
    if cancelled() {
        return Err(error(
            "TUNING_RETIRED",
            "The selected surface operation was cancelled.",
        ));
    }
    if selected.is_empty() || selected.len() > 100_000 {
        return Err(error(
            "TUNING_SELECTION",
            "Choose between1 and100000 exact native sites.",
        ));
    }
    let z = selected[0][2];
    let sites = selected
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    if sites.len() != selected.len() || sites.iter().any(|s| s[2] != z) {
        return Err(error(
            "TUNING_SELECTION",
            "Choose unique native sites on one table layer.",
        ));
    }
    let mut axes = [Vec::new(), Vec::new()];
    for (dimension, full) in [xs, ys].into_iter().enumerate() {
        if full.is_empty()
            || full
                .iter()
                .any(|(_, value)| !value.is_finite() || *value < 0.0)
            || full.windows(2).any(|pair| pair[0].1 >= pair[1].1)
            || full
                .iter()
                .map(|(index, _)| index)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != full.len()
        {
            return Err(error(
                "TUNING_AXIS_UNSUPPORTED",
                "Surface tools require exact finite nonnegative strictly increasing native axes.",
            ));
        }
        let selected_indices = sites
            .iter()
            .map(|site| site[dimension])
            .collect::<std::collections::BTreeSet<_>>();
        let positions = full
            .iter()
            .enumerate()
            .filter(|(_, entry)| selected_indices.contains(&entry.0))
            .collect::<Vec<_>>();
        if positions.len() != selected_indices.len()
            || positions.windows(2).any(|pair| pair[1].0 != pair[0].0 + 1)
        {
            return Err(error(
                "TUNING_SELECTION",
                "Choose one continuous line or native rectangle.",
            ));
        }
        axes[dimension] = positions
            .into_iter()
            .map(|(_, entry)| {
                let text = String::from_utf8(legacy_canonical_json(&serde_json::json!(entry.1))?)
                    .expect("JSON number ASCII");
                Ok((entry.0, Decimal::parse(&text)?))
            })
            .collect::<Result<Vec<_>, CaptureError>>()?;
    }
    if axes[0].len().checked_mul(axes[1].len()) != Some(sites.len()) {
        return Err(error(
            "TUNING_SELECTION",
            "Choose the complete native line or rectangle.",
        ));
    }
    let values = sites
        .iter()
        .map(|site| {
            let value = baseline.get(site).ok_or_else(|| {
                error(
                    "TUNING_SELECTION",
                    "The immutable selected baseline is incomplete.",
                )
            })?;
            Ok((*site, Decimal::parse(value)?))
        })
        .collect::<Result<BTreeMap<_, _>, CaptureError>>()?;
    let mut output = BTreeMap::new();
    let one = Decimal::integer(1);
    if axes[0].len() == 1 || axes[1].len() == 1 {
        let horizontal = axes[0].len() > 1;
        let axis = if horizontal { &axes[0] } else { &axes[1] };
        let line = axis
            .iter()
            .map(|(index, _)| {
                if horizontal {
                    [*index, axes[1][0].0, z]
                } else {
                    [axes[0][0].0, *index, z]
                }
            })
            .collect::<Vec<_>>();
        if line.len() < 3 {
            return Ok(output);
        }
        let first = &values[&line[0]];
        let last = &values[line.last().expect("Nonempty selected line")];
        for i in 1..line.len() - 1 {
            if cancelled() {
                return Err(error(
                    "TUNING_RETIRED",
                    "The selected surface operation was cancelled.",
                ));
            }
            let value = match mode {
                LegacySurfaceMode::Smooth => line[i - 1..=i + 1]
                    .iter()
                    .fold(Decimal::integer(0), |sum, site| sum.plus(&values[site]))
                    .divided(&Decimal::integer(3))?,
                LegacySurfaceMode::Interpolate => {
                    let t = axis[i]
                        .1
                        .minus(&axis[0].1)
                        .divided(&axis.last().expect("Line endpoint").1.minus(&axis[0].1))?;
                    first.plus(&t.times(&last.minus(first)))
                }
            };
            output.insert(line[i], value.percent()?);
        }
    } else {
        let (x0, x1) = (axes[0][0].0, axes[0].last().expect("Selected X endpoint").0);
        let (y0, y1) = (axes[1][0].0, axes[1].last().expect("Selected Y endpoint").0);
        for (xp, (x, xv)) in axes[0].iter().enumerate() {
            for (yp, (y, yv)) in axes[1].iter().enumerate() {
                if cancelled() {
                    return Err(error(
                        "TUNING_RETIRED",
                        "The selected surface operation was cancelled.",
                    ));
                }
                let site = [*x, *y, z];
                let edge_x = xp == 0 || xp + 1 == axes[0].len();
                let edge_y = yp == 0 || yp + 1 == axes[1].len();
                let value = match mode {
                    LegacySurfaceMode::Smooth => {
                        if edge_x || edge_y {
                            continue;
                        }
                        let neighbors = [
                            site,
                            [axes[0][xp - 1].0, *y, z],
                            [axes[0][xp + 1].0, *y, z],
                            [*x, axes[1][yp - 1].0, z],
                            [*x, axes[1][yp + 1].0, z],
                        ];
                        neighbors
                            .iter()
                            .fold(Decimal::integer(0), |sum, site| sum.plus(&values[site]))
                            .divided(&Decimal::integer(5))?
                    }
                    LegacySurfaceMode::Interpolate => {
                        if edge_x && edge_y {
                            continue;
                        }
                        let tx = xv
                            .minus(&axes[0][0].1)
                            .divided(&axes[0].last().expect("X endpoint").1.minus(&axes[0][0].1))?;
                        let ty = yv
                            .minus(&axes[1][0].1)
                            .divided(&axes[1].last().expect("Y endpoint").1.minus(&axes[1][0].1))?;
                        let low = values[&[x0, y0, z]]
                            .times(&one.minus(&tx))
                            .plus(&values[&[x1, y0, z]].times(&tx));
                        let high = values[&[x0, y1, z]]
                            .times(&one.minus(&tx))
                            .plus(&values[&[x1, y1, z]].times(&tx));
                        low.times(&one.minus(&ty)).plus(&high.times(&ty))
                    }
                };
                output.insert(site, value.percent()?);
            }
        }
    }
    Ok(output)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_surface_uses_snapshot_and_preserves_edges_corners_and_native_indices() {
        let xs = [(0, 0.0), (2, 1000.0), (5, 3000.0)];
        let ys = [(0, 0.0), (1, 50.0), (2, 100.0)];
        let sites = xs
            .iter()
            .flat_map(|(x, _)| ys.iter().map(move |(y, _)| [*x, *y, 7]))
            .collect::<Vec<_>>();
        let mut baseline = sites
            .iter()
            .map(|site| (*site, "100.0".to_owned()))
            .collect::<BTreeMap<_, _>>();
        baseline.insert([2, 1, 7], "125.5".into());
        let smooth = legacy_surface_changes(
            LegacySurfaceMode::Smooth,
            &xs,
            &ys,
            &sites,
            &baseline,
            || false,
        )
        .unwrap();
        assert_eq!(smooth.len(), 1);
        assert_eq!(smooth[&[2, 1, 7]], "105.1");
        for (site, value) in [
            ([0, 0, 7], "60.0"),
            ([5, 0, 7], "90.0"),
            ([0, 2, 7], "120.0"),
            ([5, 2, 7], "180.0"),
        ] {
            baseline.insert(site, value.into());
        }
        let interpolated = legacy_surface_changes(
            LegacySurfaceMode::Interpolate,
            &xs,
            &ys,
            &sites,
            &baseline,
            || false,
        )
        .unwrap();
        assert_eq!(interpolated.len(), 5);
        assert_eq!(interpolated[&[2, 1, 7]], "105.0");
        assert!(!interpolated.contains_key(&[0, 0, 7]));
        assert!(
            legacy_surface_changes(
                LegacySurfaceMode::Smooth,
                &xs,
                &ys,
                &sites[..8],
                &baseline,
                || false
            )
            .is_err()
        );
        assert!(
            legacy_surface_changes(
                LegacySurfaceMode::Smooth,
                &xs,
                &ys,
                &[[0, 0, 7], [5, 0, 7]],
                &baseline,
                || false
            )
            .is_err()
        );
        assert!(
            legacy_surface_changes(
                LegacySurfaceMode::Smooth,
                &xs,
                &ys,
                &sites,
                &baseline,
                || true
            )
            .is_err()
        );
        assert_eq!(baseline[&[2, 1, 7]], "125.5");
    }
}
