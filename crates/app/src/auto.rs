//! Applying the live fuel review to the running ECU as it goes: the quick
//! lambda, done by the Review screen.
//!
//! Each round, a cell that has had enough readings since its value was
//! last changed is moved toward what its readings ask for, by no more
//! than a step, and never further from where it started than the tuner
//! allows. The new values are staged on the tune, so they are saved as
//! any other change is, and sent to the ECU on the live connection.
//! Nothing here talks to the ECU: [`next`] only says what to write.

use std::collections::BTreeMap;

use ecuworkbench_core::ecu::{Site, Table, TableId};

use crate::review::CellResult;

/// What the tuner allows it to do. All of it is his to change on the
/// Review screen; these are only where it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    /// A cell is left alone until it has had this many readings since
    /// its value was last changed.
    pub readings: usize,
    /// The most a cell is moved in one go, in percent.
    pub step: f64,
    /// The furthest a cell may end up from where it started, in percent.
    pub total: f64,
    /// A correction smaller than this, in percent, is not worth a write.
    pub least: f64,
    /// Seconds between rounds.
    pub every: f64,
    /// Seconds after a write before that cell's readings count again,
    /// while the mixture and the closed-loop trim catch up.
    pub settle: f64,
    /// Hold off while the ECU has a warning on.
    pub hold_on_warnings: bool,
    /// Save in the ECU when the tuner unticks the box. Off unless he
    /// asks: without it, switching the ignition off undoes a session.
    pub save_when_stopped: bool,
    /// Hold off while knock control is pulling timing. Always on for the
    /// tuner; the stand-in ECU's made-up knock needs it off to be tried.
    pub hold_on_knock: bool,
    /// Count readings only while the ECU says closed loop is running.
    pub closed_loop_only: bool,
    /// Leave readings out after the throttle moved quickly, and for how
    /// long. Off unless the tuner ticks it.
    pub after_throttle: bool,
    pub after_throttle_seconds: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            readings: 50,
            step: 5.0,
            total: 15.0,
            least: 1.0,
            every: 3.0,
            settle: 2.0,
            hold_on_warnings: false,
            save_when_stopped: false,
            hold_on_knock: true,
            closed_loop_only: true,
            after_throttle: false,
            after_throttle_seconds: 2.0,
        }
    }
}

#[derive(Debug, Default)]
pub struct Auto {
    /// The tuner ticked the box and is being asked once more.
    pub asked: bool,
    pub on: bool,
    pub limits: Limits,
    /// The table it is working on.
    pub table: Option<TableId>,
    /// Each cell's value when it was turned on, for the limit on how far
    /// a cell may go.
    pub base: BTreeMap<Site, f64>,
    /// What the ECU holds now where that is not the open tune's value.
    pub applied: BTreeMap<Site, String>,
    /// From when each changed cell's readings count again.
    pub since: BTreeMap<[u64; 2], f64>,
    /// Values sent and not yet answered for.
    pub waiting: Option<Vec<(Site, String)>>,
    pub last: Option<std::time::Instant>,
    /// How many values have been written since it was turned on.
    pub written: usize,
    /// What it is doing, or why it is holding off, for the screen.
    pub note: String,
    /// The tuner stopped it with "save when I untick this" ticked, and
    /// the save is waiting for the connection to be free.
    pub save_due: bool,
}

impl Auto {
    /// Forget what was applied: the ECU no longer holds it, or another
    /// tune is open.
    pub fn forget(&mut self) {
        let limits = self.limits.clone();
        *self = Self {
            limits,
            ..Self::default()
        };
    }
}

/// What to write this round: for each cell of `plane` with enough
/// readings, its new value as text. `table` holds what the ECU holds now,
/// and `cells` what the readings since each cell's last change ask for
/// (the average of measured over aimed lambda, times the trim).
pub fn next(
    table: &Table,
    plane: u64,
    cells: &BTreeMap<[u64; 2], CellResult>,
    base: &BTreeMap<Site, f64>,
    limits: &Limits,
) -> Vec<(Site, String)> {
    cells
        .iter()
        .filter(|(_, result)| result.samples >= limits.readings.max(1) && result.ratio.is_finite())
        .filter_map(|(cell, result)| {
            let site = [cell[0], cell[1], plane];
            let held = table.cell(site).filter(|cell| cell.editable)?;
            let old_text = held.text.trim();
            let old: f64 = old_text.parse().ok()?;
            let asked = (result.ratio - 1.0) * 100.0;
            if old <= 0.0 || asked.abs() < limits.least {
                return None;
            }
            let step = asked.clamp(-limits.step, limits.step);
            let began = base.get(&site).copied().unwrap_or(old);
            let reach = began.abs() * limits.total / 100.0;
            let new = (old * (1.0 + step / 100.0)).clamp(began - reach, began + reach);
            let decimals = old_text.split_once('.').map_or(0, |(_, part)| part.len());
            let text = format!("{new:.decimals$}");
            (text != old_text).then_some((site, text))
        })
        .collect()
}

/// How many values have been written, as the start of a line for the
/// screen. Nothing when none have.
pub fn so_far(written: usize) -> String {
    match written {
        0 => String::new(),
        1 => "One value written so far. ".to_owned(),
        many => format!("{many} values written so far. "),
    }
}

/// Whether a cell has gone as far from where it started as it may.
pub fn at_its_limit(began: f64, now: f64, limits: &Limits) -> bool {
    began != 0.0 && ((now / began - 1.0) * 100.0).abs() >= limits.total - 0.05
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecuworkbench_core::ecu::{Axis, AxisRole, Cell, EditPolicy, TableSummary};

    fn table(values: &[&str]) -> Table {
        Table {
            summary: TableSummary {
                single: false,
                id: TableId::new("fuel"),
                name: "Fuel".into(),
                group: Vec::new(),
                unit: "%".into(),
                edit: EditPolicy::Editable,
            },
            axes: vec![Axis {
                role: AxisRole::X,
                name: "Engine Speed".into(),
                unit: "rpm".into(),
                labels: (0..values.len()).map(|at| at.to_string()).collect(),
                channel: None,
            }],
            cells: values
                .iter()
                .enumerate()
                .map(|(at, text)| Cell {
                    site: [at as u64, 0, 0],
                    text: (*text).to_owned(),
                    native: None,
                    editable: true,
                })
                .collect(),
            notes: Vec::new(),
        }
    }

    fn asks(ratio: f64, samples: usize) -> CellResult {
        CellResult {
            samples,
            ratio,
            lambda: ratio,
            aim: 1.0,
        }
    }

    #[test]
    fn saving_when_stopped_is_off_until_asked_for_and_outlasts_a_fresh_start() {
        let mut auto = Auto::default();
        assert!(!auto.limits.save_when_stopped && !auto.save_due);
        auto.limits.save_when_stopped = true;
        auto.save_due = true;
        auto.forget();
        assert!(auto.limits.save_when_stopped, "his setting is kept");
        assert!(!auto.save_due, "a save that was waiting is not");
    }

    #[test]
    fn a_cell_moves_a_step_at_a_time_and_no_further_than_allowed() {
        let limits = Limits::default();
        let held = table(&["60.0", "60.0", "60.0", "60.0", "60.0"]);
        let cells = BTreeMap::from([
            // 3 % lean: all of it at once.
            ([0, 0], asks(1.03, 50)),
            // 20 % lean: one step of 5 %.
            ([1, 0], asks(1.20, 80)),
            // Too few readings yet.
            ([2, 0], asks(1.10, 49)),
            // Not worth a write.
            ([3, 0], asks(1.004, 500)),
            // 8 % rich: one step down.
            ([4, 0], asks(0.92, 60)),
        ]);
        let base: BTreeMap<Site, f64> = (0..5).map(|at| ([at, 0, 0], 60.0)).collect();
        assert_eq!(
            next(&held, 0, &cells, &base, &limits),
            [
                ([0, 0, 0], "61.8".to_owned()),
                ([1, 0, 0], "63.0".to_owned()),
                ([4, 0, 0], "57.0".to_owned()),
            ]
        );
        // A cell already 13 % up from where it began stops at 15 %.
        let held = table(&["67.8"]);
        let cells = BTreeMap::from([([0, 0], asks(1.20, 80))]);
        let wrote = next(&held, 0, &cells, &base, &limits);
        assert_eq!(wrote, [([0, 0, 0], "69.0".to_owned())]);
        assert!(at_its_limit(60.0, 69.0, &limits));
        // And there it stays, however lean it still reads.
        assert!(next(&table(&["69.0"]), 0, &cells, &base, &limits).is_empty());
    }
}
