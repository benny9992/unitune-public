//! Review table changes from a log, with no GUI dependency.
//!
//! For every lambda sample the engine's operating point picks the nearest
//! table cell. The cell's suggested value is its tune value multiplied by the
//! average of `measured lambda / aimed lambda` (times the closed-loop trim
//! when one is logged). Nothing here changes the tune: the screen stages the
//! suggestions the tuner accepts.

use std::collections::BTreeMap;

use ecuworkbench_core::ecu::{Axis, AxisRole, Site, Table};

use crate::logs::{LogView, Trace};

/// Change, in percent, at which the review colour is at full strength.
pub const FULL_COLOUR_PERCENT: f64 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Across,
    Down,
    Lambda,
    Aim,
    Trim,
    Coolant,
    FuelCut,
}

impl Role {
    pub const ALL: [Self; 7] = [
        Self::Across,
        Self::Down,
        Self::Lambda,
        Self::Aim,
        Self::Trim,
        Self::Coolant,
        Self::FuelCut,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Across => "Across axis",
            Self::Down => "Down axis",
            Self::Lambda => "Measured lambda",
            Self::Aim => "Lambda aim",
            Self::Trim => "Closed-loop trim",
            Self::Coolant => "Coolant temp",
            Self::FuelCut => "Fuel cut state",
        }
    }

    pub fn required(self) -> bool {
        matches!(self, Self::Across | Self::Down | Self::Lambda)
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Across => "The log channel that matches the table's across axis.",
            Self::Down => "The log channel that matches the table's down axis.",
            Self::Lambda => "What the lambda sensor read.",
            Self::Aim => "What the ECU was aiming for. With none, the fixed aim is used.",
            Self::Trim => {
                "Fuel the ECU was already adding or removing. A ratio (1.00 is none) or a percent."
            }
            Self::Coolant => "Samples below the minimum temperature are left out.",
            Self::FuelCut => {
                "Readings are left out whenever this is not 0, and for a short time after."
            }
        }
    }

    /// Every channel name the review looks for, as lower-case words, so a
    /// live connection can keep those channels from the start.
    pub fn usual_channels() -> Vec<Vec<String>> {
        let axes: [&[&str]; 2] = [&["engine", "speed"], &["inlet", "manifold", "pressure"]];
        Self::ALL
            .iter()
            .flat_map(|role| role.words().iter().copied())
            .chain(axes)
            .map(|words| words.iter().map(|word| (*word).to_owned()).collect())
            .collect()
    }

    fn words(self) -> &'static [&'static [&'static str]] {
        match self {
            Self::Across | Self::Down => &[],
            // The ECU's own normalised lambda is preferred when it is logged.
            Self::Lambda => &[
                &["exhaust", "lambda", "normalised"],
                &["exhaust", "lambda", "normalized"],
                &["exhaust", "lambda"],
                &["lambda"],
                &["afr"],
            ],
            Self::Aim => &[
                &["fuel", "mixture", "aim"],
                &["lambda", "aim"],
                &["target", "lambda"],
            ],
            Self::Trim => &[
                &["fuel", "closed", "loop", "trim"],
                &["closed", "loop", "trim"],
                // rusEFI's short-term trim, and the same thing spelt out.
                &["stft", "bank", "1"],
                &["short", "term", "fuel", "trim"],
            ],
            Self::Coolant => &[&["coolant", "temperature"], &["coolant", "temp"]],
            Self::FuelCut => &[&["fuel", "cut", "state"]],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Lambda readings outside this range are left out (sensor off, overrun).
    pub lambda_low: f64,
    pub lambda_high: f64,
    /// Aim used when no aim channel is chosen.
    pub fixed_aim: f64,
    /// A cell needs this many samples before it gets a suggestion.
    pub minimum_samples: usize,
    pub coolant_minimum: f64,
    /// The engine must already have been in the cell this long.
    pub settle_seconds: f64,
    pub use_trim: bool,
    /// Readings are left out for this long after a fuel cut ends, while
    /// the exhaust and the sensor catch up.
    pub after_cut_seconds: f64,
    /// How long ago the engine did what the lambda sensor is reading now.
    /// Each reading is counted against the cell, aim and trim of that
    /// earlier moment. Zero counts it against the moment it was read.
    pub lambda_delay_seconds: f64,
    /// When set, the delay above is what it is at this engine speed, and
    /// it shortens or lengthens in step with engine speed either side.
    pub delay_at_rpm: Option<f64>,
    /// Share each reading between the cells around the engine's place, by
    /// how close it was to each, as the ECU itself blends between them.
    /// Off, a reading counts wholly for the nearest cell.
    pub share_between_cells: bool,
    /// What the table's numbers are, which decides how a correction is
    /// applied to them.
    pub holds: Holds,
    /// Cells whose value in the ECU was changed while this data was being
    /// gathered, by `[across index, down index]`, with the moment from
    /// which their readings count again. What was read before is of the
    /// old value and is left out.
    pub since: BTreeMap<[u64; 2], f64>,
    /// Count a reading only while the ECU says closed loop is running,
    /// where it says. That leaves out a warm-up, and the moments the ECU
    /// itself takes as a transient. Off for a plain review; the auto tune
    /// turns it on.
    pub closed_loop_only: bool,
    /// Leave readings out for this long after the throttle moved quickly.
    /// Zero leaves none out.
    pub after_throttle_seconds: f64,
    /// How far the throttle has to go, in its own percent, within
    /// [`THROTTLE_WITHIN`] seconds to count as having moved.
    pub throttle_moved: f64,
}

/// The time over which the throttle's movement is measured.
pub const THROTTLE_WITHIN: f64 = 0.3;

/// What a table's numbers are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Holds {
    /// An amount of fuel or a multiplier on it, such as an efficiency
    /// table: 5 % more fuel is the value times 1.05.
    #[default]
    Amount,
    /// A trim in percent where 0 is no change, such as a warm-up
    /// compensation: 5 % more fuel on a value of 20 is 26, not 21.
    PercentTrim,
}

impl Holds {
    pub const ALL: [Self; 2] = [Self::Amount, Self::PercentTrim];

    pub fn label(self) -> &'static str {
        match self {
            Self::Amount => "an amount or a multiplier",
            Self::PercentTrim => "a percentage trim, where 0 is no change",
        }
    }

    /// A table value as the factor it puts on the fuel.
    pub fn factor(self, value: f64) -> f64 {
        match self {
            Self::Amount => value,
            Self::PercentTrim => 1.0 + value / 100.0,
        }
    }

    /// And a factor back as a table value.
    pub fn value(self, factor: f64) -> f64 {
        match self {
            Self::Amount => factor,
            Self::PercentTrim => (factor - 1.0) * 100.0,
        }
    }

    /// A first guess from the table itself: a table in percent whose name
    /// says compensation or trim, and whose values sit near nought, is
    /// taken for a trim. One whose values sit about 100, such as a
    /// MegaSquirt warm-up enrichment, is a multiplier written as a
    /// percentage, so it stays an amount. The tuner can say otherwise.
    pub fn guess(table: &Table) -> Self {
        // MoTeC's own unit for a trim says so outright.
        if table.summary.unit.to_lowercase().contains("%trim") {
            return Self::PercentTrim;
        }
        let name = format!("{} {}", table.summary.name, table.summary.id.as_str()).to_lowercase();
        let named = ["compensation", "trim", "correction", "enrich"]
            .iter()
            .any(|word| name.contains(word));
        let lowest = table
            .cells
            .iter()
            .filter_map(|cell| cell.text.trim().parse::<f64>().ok())
            .reduce(f64::min);
        let near_nought = lowest.is_some_and(|lowest| lowest < 50.0);
        if named && near_nought && table.summary.unit.contains('%') {
            Self::PercentTrim
        } else {
            Self::Amount
        }
    }
}

/// The delay never scales by more than this either way.
const DELAY_SCALE: (f64, f64) = (0.25, 4.0);

impl Settings {
    /// The lambda delay at an engine speed.
    pub fn delay(&self, rpm: Option<f64>) -> f64 {
        match (self.delay_at_rpm, rpm) {
            (Some(reference), Some(rpm)) if reference > 0.0 && rpm > 0.0 => {
                self.lambda_delay_seconds * (reference / rpm).clamp(DELAY_SCALE.0, DELAY_SCALE.1)
            }
            _ => self.lambda_delay_seconds,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lambda_low: 0.6,
            lambda_high: 1.4,
            fixed_aim: 1.0,
            minimum_samples: 5,
            coolant_minimum: 60.0,
            settle_seconds: 0.3,
            use_trim: true,
            after_cut_seconds: 1.0,
            lambda_delay_seconds: 0.0,
            delay_at_rpm: None,
            share_between_cells: false,
            holds: Holds::Amount,
            since: BTreeMap::new(),
            closed_loop_only: false,
            after_throttle_seconds: 0.0,
            throttle_moved: 3.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellResult {
    pub samples: usize,
    /// Average of measured / aim (times trim).
    pub ratio: f64,
    pub lambda: f64,
    pub aim: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    /// By `[across index, down index]`.
    pub cells: BTreeMap<[u64; 2], CellResult>,
    pub total: usize,
    pub used: usize,
    /// Why samples were left out, with how many.
    pub skipped: BTreeMap<&'static str, usize>,
    /// Why nothing could be worked out, when that is the case.
    pub problem: String,
}

/// Percent from its neighbours at which a changed cell counts as rough.
pub const ROUGH_AT: f64 = 4.0;
/// And the change must have put it at least this much further out.
pub const ROUGH_WORSE: f64 = 3.0;

/// What a cell would become.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub text: String,
    /// How strongly to colour the cell: percent of fuel, or the same
    /// strength for a timing change (see `KNOCK_FULL_DEGREES`).
    pub change_percent: f64,
    /// The change in the table's own terms, with its unit: percent of fuel
    /// for a fuel table, degrees for a timing table.
    pub amount: f64,
    pub unit: &'static str,
    pub samples: usize,
}

impl Suggestion {
    /// The change as it is written under the new value: `+3.2%`, `-1.5 deg`.
    pub fn label(&self) -> String {
        format!("{:+.1}{}", self.amount, self.unit)
    }
}

/// Degrees of timing at which a knock change is coloured at full strength.
pub const KNOCK_FULL_DEGREES: f64 = 5.0;
/// Knock control has to have pulled at least this much, in degrees, for a
/// cell to be given a change.
pub const KNOCK_LEAST: f64 = 0.1;
/// How much of the change beside a cell is carried into it.
pub const CARRY: f64 = 0.5;

/// Axis positions as numbers, when every label is one.
pub fn axis_values(table: &Table, role: AxisRole) -> Option<Vec<f64>> {
    let axis = table.axes.iter().find(|axis| axis.role == role)?;
    let values: Vec<f64> = axis
        .labels
        .iter()
        .map(|label| label.trim().parse::<f64>().ok())
        .collect::<Option<_>>()?;
    (values.len() > 1).then_some(values)
}

/// One side of a table for a review: `Ok(None)` when the table has a single
/// row or column that way, the points when they are all numbers, and `Err`
/// when there are several and they are not.
pub fn axis_for(table: &Table, role: AxisRole) -> Result<Option<Vec<f64>>, NotNumbers> {
    let along = match role {
        AxisRole::X => table.shape()[0],
        _ => table.shape()[1],
    };
    if along <= 1 {
        return Ok(None);
    }
    axis_values(table, role).map(Some).ok_or(NotNumbers)
}

/// An axis with several points that are not all numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotNumbers;

/// Where a value sits along an axis: the point at or before it, and how far
/// it is toward the next one, from 0 to 1. Off either end it is held at
/// the end.
fn between(axis: &[f64], value: f64) -> (usize, f64) {
    for (index, pair) in axis.windows(2).enumerate() {
        let (from, to) = (pair[0], pair[1]);
        if to != from && (value - from) * (value - to) <= 0.0 {
            return (index, (value - from) / (to - from));
        }
    }
    (nearest(axis, value), 0.0)
}

fn nearest(axis: &[f64], value: f64) -> usize {
    let mut best = (0, f64::INFINITY);
    for (index, position) in axis.iter().enumerate() {
        let distance = (position - value).abs();
        if distance < best.1 {
            best = (index, distance);
        }
    }
    best.0
}

/// MoTeC's normalised lambda already has the closed-loop trim taken out, so
/// the trim must not be counted a second time.
pub fn lambda_is_normalised(log: &LogView, bindings: &BTreeMap<Role, Option<usize>>) -> bool {
    bindings
        .get(&Role::Lambda)
        .copied()
        .flatten()
        .and_then(|index| log.channels.get(index))
        .is_some_and(|channel| {
            let name = channel.name.to_lowercase();
            name.contains("normalised") || name.contains("normalized")
        })
}

/// The engine speed channel, when the log has one in memory.
fn speed_trace(log: &LogView) -> Option<&Trace> {
    log.trace_of(log.find(&["engine", "speed"])?)
}

/// What the lambda delay looks like in a log, from its fuel cuts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredDelay {
    /// The middle value over the cuts that could be timed.
    pub seconds: f64,
    pub cuts: usize,
    /// The middle engine speed at those cuts, when known.
    pub rpm: Option<f64>,
}

/// Lambda has to read at least this to count as having seen a fuel cut.
const SEEN_CUT: f32 = 1.3;

/// Time the gap between each fuel cut starting and lambda going lean.
/// That gap is the delay between the engine and the sensor. `None` with
/// fewer than three cuts that can be timed.
pub fn measure_delay(
    log: &LogView,
    bindings: &BTreeMap<Role, Option<usize>>,
) -> Option<MeasuredDelay> {
    let trace = |role: Role| log.trace_of(bindings.get(&role).copied().flatten()?);
    let (lambda, cut) = (trace(Role::Lambda)?, trace(Role::FuelCut)?);
    let speed = speed_trace(log);
    let is_cut = |index: usize| cut.sample(index).is_some_and(|state| state != 0.0);
    let quiet = (1.0 / cut.step()).ceil() as usize;
    let mut gaps = Vec::new();
    let mut speeds = Vec::new();
    for index in quiet..cut.len() {
        // A cut that starts after a second without one.
        if !is_cut(index) || (index - quiet..index).any(is_cut) {
            continue;
        }
        let started = index as f64 * cut.step();
        // Lambda must be sensible when the cut starts, and go lean within
        // three seconds, for the gap to mean anything.
        if !lambda.value_at(started).is_some_and(|value| value < 1.15) {
            continue;
        }
        let first = (started / lambda.step()).ceil() as usize;
        let last = ((started + 3.0) / lambda.step()) as usize;
        let seen = (first..=last.min(lambda.len().saturating_sub(1))).find(|sample| {
            lambda
                .sample(*sample)
                .is_some_and(|value| value >= SEEN_CUT)
        });
        if let Some(seen) = seen {
            gaps.push(seen as f64 * lambda.step() - started);
            speeds.extend(
                speed
                    .and_then(|trace| trace.value_at(started))
                    .map(f64::from),
            );
        }
    }
    if gaps.len() < 3 {
        return None;
    }
    let middle = |values: &mut Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values.get(values.len() / 2).copied()
    };
    Some(MeasuredDelay {
        seconds: middle(&mut gaps)?,
        cuts: gaps.len(),
        rpm: middle(&mut speeds),
    })
}

/// The traces a review reads, however they were come by: an open log, or
/// a log kept earlier so that others can be counted with it.
#[derive(Clone, Copy, Default)]
pub struct Source<'a> {
    pub across: Option<&'a Trace>,
    pub down: Option<&'a Trace>,
    pub lambda: Option<&'a Trace>,
    pub aim: Option<&'a Trace>,
    pub trim: Option<&'a Trace>,
    /// The trim is a percentage, not a ratio.
    pub trim_percent: bool,
    /// The lambda already has the trim taken out.
    pub normalised: bool,
    pub coolant: Option<&'a Trace>,
    pub fuel_cut: Option<&'a Trace>,
    pub speed: Option<&'a Trace>,
    /// Coolant temperature is one of the table's axes, so cold readings
    /// are the point and are not left out.
    pub coolant_is_axis: bool,
    /// The throttle, for leaving out readings just after it moved.
    pub throttle: Option<&'a Trace>,
    /// The ECU's own word on whether closed loop is running, and the
    /// value that means it is.
    pub closed_loop: Option<(&'a Trace, f32)>,
}

/// The throttle's channel: its position, else the pedal.
pub fn throttle_channel(log: &LogView) -> Option<usize> {
    log.find(&["throttle", "position"])
        .or_else(|| log.find(&["throttle", "pedal"]))
        .or_else(|| log.find(&["tps"]))
}

/// The channel on which the ECU says whether closed-loop fuel control is
/// running, and the value that means it is: one named for closed loop and
/// enable, with a state called Enabled (or On, Active, Running). The
/// shortest such name, so the whole system's and not one bank's.
pub fn closed_loop_channel(log: &LogView) -> Option<(usize, f32)> {
    log.channels
        .iter()
        .enumerate()
        .filter_map(|(index, channel)| {
            let name = channel.name.to_lowercase();
            if !(name.contains("closed loop") && name.contains("enable")) {
                return None;
            }
            let running = channel.states.iter().find(|(_, state)| {
                ["enabled", "on", "active", "running"].contains(&state.to_lowercase().as_str())
            })?;
            Some((channel.name.len(), index, running.0))
        })
        .min()
        .map(|(_, index, running)| (index, running as f32))
}

/// The traces of an open log, as the tuner has them chosen.
pub fn source_of<'a>(log: &'a LogView, bindings: &BTreeMap<Role, Option<usize>>) -> Source<'a> {
    let bound = |role: Role| bindings.get(&role).copied().flatten();
    let trace = |role: Role| bound(role).and_then(|index| log.trace_of(index));
    let coolant = bound(Role::Coolant);
    Source {
        across: trace(Role::Across),
        down: trace(Role::Down),
        lambda: trace(Role::Lambda),
        aim: trace(Role::Aim),
        trim: trace(Role::Trim),
        trim_percent: bound(Role::Trim)
            .and_then(|index| log.channels.get(index))
            .is_some_and(|channel| channel.unit.contains('%')),
        normalised: lambda_is_normalised(log, bindings),
        coolant: trace(Role::Coolant),
        fuel_cut: trace(Role::FuelCut),
        speed: speed_trace(log),
        coolant_is_axis: coolant.is_some()
            && (coolant == bound(Role::Across) || coolant == bound(Role::Down)),
        throttle: throttle_channel(log).and_then(|index| log.trace_of(index)),
        closed_loop: closed_loop_channel(log)
            .and_then(|(index, running)| Some((log.trace_of(index)?, running))),
    }
}

/// The fuel correction for every cell the engine visited. An axis is `None`
/// when the table has a single row or column that way.
pub fn calculate(
    source: &Source,
    across: Option<&[f64]>,
    down: Option<&[f64]>,
    settings: &Settings,
) -> Outcome {
    let mut outcome = Outcome::default();
    let Some(lambda) = source.lambda else {
        outcome.problem = "Choose the log channel for measured lambda.".into();
        return outcome;
    };
    if (across.is_some() && source.across.is_none()) || (down.is_some() && source.down.is_none()) {
        outcome.problem = "Choose the log channel for each of the table's axes.".into();
        return outcome;
    }
    let aim = source.aim;
    let trim = source
        .trim
        .filter(|_| settings.use_trim && !source.normalised);
    let (coolant, fuel_cut) = (
        source.coolant.filter(|_| !source.coolant_is_axis),
        source.fuel_cut,
    );
    // Where the engine was along one axis: the point before it and how far
    // toward the next. A table with no axis that way is all one place.
    let along = |axis: Option<&[f64]>, trace: Option<&Trace>, seconds: f64| match (axis, trace) {
        (Some(axis), Some(trace)) => Some(between(axis, f64::from(trace.value_at(seconds)?))),
        _ => Some((0, 0.0)),
    };
    let place = |seconds: f64| {
        Some((
            along(across, source.across, seconds)?,
            along(down, source.down, seconds)?,
        ))
    };
    let closest = |(index, share): (usize, f64)| (index + usize::from(share > 0.5)) as u64;
    let cell_at = |seconds: f64| -> Option<[u64; 2]> {
        place(seconds).map(|(x, y)| [closest(x), closest(y)])
    };
    #[derive(Default)]
    struct Sum {
        weight: f64,
        ratio: f64,
        lambda: f64,
        aim: f64,
    }
    let mut sums: BTreeMap<[u64; 2], Sum> = BTreeMap::new();
    let skip = |outcome: &mut Outcome, reason: &'static str| {
        *outcome.skipped.entry(reason).or_default() += 1;
    };
    // Every moment fuel was cut, in order, for finding the last one before
    // any other moment.
    let cuts: Vec<f64> = fuel_cut
        .map(|cut| {
            (0..cut.len())
                .filter(|index| cut.sample(*index).is_some_and(|state| state != 0.0))
                .map(|index| index as f64 * cut.step())
                .collect()
        })
        .unwrap_or_default();
    // Every moment the throttle had just moved quickly, in order.
    let moves: Vec<f64> = source
        .throttle
        .filter(|_| settings.after_throttle_seconds > 0.0)
        .map(|throttle| {
            let back = ((THROTTLE_WITHIN / throttle.step()).round() as usize).max(1);
            (back..throttle.len())
                .filter(
                    |index| match (throttle.sample(*index), throttle.sample(*index - back)) {
                        (Some(now), Some(then)) => {
                            f64::from((now - then).abs()) > settings.throttle_moved
                        }
                        _ => false,
                    },
                )
                .map(|index| index as f64 * throttle.step())
                .collect()
        })
        .unwrap_or_default();
    let closed_loop = source.closed_loop.filter(|_| settings.closed_loop_only);
    for index in 0..lambda.len() {
        let read_at = index as f64 * lambda.step();
        // The sensor reads what the engine did a little earlier. Everything
        // below is looked up at that earlier moment.
        let rpm = source
            .speed
            .and_then(|trace| trace.value_at(read_at))
            .map(f64::from);
        let seconds = read_at - settings.delay(rpm);
        let last_cut = match cuts.partition_point(|cut| *cut <= seconds) {
            0 => f64::NEG_INFINITY,
            found => cuts[found - 1],
        };
        let Some(measured) = lambda.sample(index).map(f64::from) else {
            continue;
        };
        outcome.total += 1;
        let Some((x, y)) = place(seconds) else {
            skip(&mut outcome, "No engine speed or load at that moment");
            continue;
        };
        let cell = [closest(x), closest(y)];
        if fuel_cut.is_some_and(|trace| trace.value_at(seconds).is_some_and(|state| state != 0.0)) {
            skip(&mut outcome, "Fuel was cut");
            continue;
        }
        if seconds - last_cut <= settings.after_cut_seconds {
            skip(&mut outcome, "Just after a fuel cut");
            continue;
        }
        if coolant.is_some_and(|trace| {
            trace
                .value_at(seconds)
                .is_some_and(|value| f64::from(value) < settings.coolant_minimum)
        }) {
            skip(&mut outcome, "Engine not up to temperature");
            continue;
        }
        if closed_loop.is_some_and(|(trace, running)| {
            trace
                .value_at(seconds)
                .is_none_or(|state| (state - running).abs() > 0.01)
        }) {
            skip(&mut outcome, "Closed loop was not running");
            continue;
        }
        let last_move = match moves.partition_point(|moved| *moved <= seconds) {
            0 => f64::NEG_INFINITY,
            found => moves[found - 1],
        };
        if seconds - last_move <= settings.after_throttle_seconds {
            skip(&mut outcome, "Just after the throttle moved");
            continue;
        }
        if !(settings.lambda_low..=settings.lambda_high).contains(&measured) {
            skip(&mut outcome, "Lambda outside the accepted range");
            continue;
        }
        let aimed = match aim {
            Some(trace) => match trace.value_at(seconds).map(f64::from) {
                Some(value) if value > 0.2 => value,
                _ => {
                    skip(&mut outcome, "No lambda aim at that moment");
                    continue;
                }
            },
            None => settings.fixed_aim,
        };
        let trimmed = match trim {
            Some(trace) => match trace.value_at(seconds).map(f64::from) {
                Some(value) if source.trim_percent => 1.0 + value / 100.0,
                Some(value) => value,
                None => 1.0,
            },
            None => 1.0,
        };
        if !(trimmed.is_finite() && trimmed > 0.0 && aimed > 0.0) {
            skip(&mut outcome, "Closed-loop trim was not usable");
            continue;
        }
        if settings.settle_seconds > 0.0
            && [settings.settle_seconds, settings.settle_seconds / 2.0]
                .iter()
                .any(|back| cell_at(seconds - back) != Some(cell))
        {
            skip(&mut outcome, "Moving between cells");
            continue;
        }
        // The whole reading for the nearest cell, or a share of it for
        // each cell around the engine's place.
        let shares: Vec<([u64; 2], f64)> = if settings.share_between_cells {
            let ends = |(index, share): (usize, f64)| {
                [(index as u64, 1.0 - share), (index as u64 + 1, share)]
            };
            ends(x)
                .into_iter()
                .flat_map(|(column, wide)| {
                    ends(y)
                        .into_iter()
                        .map(move |(row, tall)| ([column, row], wide * tall))
                })
                .filter(|(_, weight)| *weight > 0.0)
                .collect()
        } else {
            vec![(cell, 1.0)]
        };
        let shares: Vec<_> = shares
            .into_iter()
            .filter(|(cell, _)| settings.since.get(cell).is_none_or(|from| seconds >= *from))
            .collect();
        if shares.is_empty() {
            skip(&mut outcome, "Before the last change sent to the ECU");
            continue;
        }
        for (cell, weight) in shares {
            let sum = sums.entry(cell).or_default();
            sum.weight += weight;
            sum.ratio += weight * measured / aimed * trimmed;
            sum.lambda += weight * measured;
            sum.aim += weight * aimed;
        }
        outcome.used += 1;
    }
    outcome.cells = sums
        .into_iter()
        .filter(|(_, sum)| sum.weight >= 0.5)
        .map(|(cell, sum)| {
            (
                cell,
                CellResult {
                    samples: sum.weight.round() as usize,
                    ratio: sum.ratio / sum.weight,
                    lambda: sum.lambda / sum.weight,
                    aim: sum.aim / sum.weight,
                },
            )
        })
        .collect();
    if outcome.total == 0 {
        outcome.problem = "The measured lambda channel has no readings.".into();
    }
    outcome
}

/// Two outcomes as one: every cell's readings counted together.
fn pooled(mut whole: Outcome, more: &Outcome) -> Outcome {
    for (cell, extra) in &more.cells {
        whole
            .cells
            .entry(*cell)
            .and_modify(|known| {
                let (a, b) = (known.samples as f64, extra.samples as f64);
                let blend = |one: f64, other: f64| (one * a + other * b) / (a + b).max(1.0);
                *known = CellResult {
                    samples: known.samples + extra.samples,
                    ratio: blend(known.ratio, extra.ratio),
                    lambda: blend(known.lambda, extra.lambda),
                    aim: blend(known.aim, extra.aim),
                };
            })
            .or_insert(*extra);
    }
    whole.total += more.total;
    whole.used += more.used;
    for (reason, count) in &more.skipped {
        *whole.skipped.entry(reason).or_default() += count;
    }
    if !whole.cells.is_empty() {
        whole.problem.clear();
    }
    whole
}

/// One log's readings, kept so that later logs are counted with it. Only
/// the channels the review reads are held, not the whole log.
pub struct Kept {
    pub name: String,
    pub seconds: f64,
    traces: BTreeMap<Role, Trace>,
    speed: Option<Trace>,
    trim_percent: bool,
    normalised: bool,
    coolant_is_axis: bool,
    /// The most knock control was pulling, moment by moment.
    pull: Option<Trace>,
}

impl Kept {
    fn source(&self) -> Source<'_> {
        let trace = |role: Role| self.traces.get(&role);
        Source {
            across: trace(Role::Across),
            down: trace(Role::Down),
            lambda: trace(Role::Lambda),
            aim: trace(Role::Aim),
            trim: trace(Role::Trim),
            trim_percent: self.trim_percent,
            normalised: self.normalised,
            coolant: trace(Role::Coolant),
            fuel_cut: trace(Role::FuelCut),
            speed: self.speed.as_ref(),
            coolant_is_axis: self.coolant_is_axis,
            // A kept log is reviewed as it always was.
            throttle: None,
            closed_loop: None,
        }
    }
}

/// The channels knock control reports what it is pulling on: names with
/// "knock" and either "trim" or "retard".
pub fn knock_channels(log: &LogView) -> Vec<usize> {
    (0..log.channels.len())
        .filter(|index| is_knock_pull(&log.channels[*index].name))
        .collect()
}

/// Whether a channel of this name is timing that knock control is taking
/// out right now. A setting of knock control that an ECU also sends as a
/// channel is not: a real M130 sends `Knock Trim Limit` (8 degrees, always)
/// and `Knock Trim Gain` (100) beside each cylinder's `Trim Knock`.
pub fn is_knock_pull(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("knock")
        && (name.contains("trim") || name.contains("retard"))
        && ![
            "limit",
            "gain",
            "maximum",
            "minimum",
            "threshold",
            "rate",
            "window",
            "aim",
            "mode",
        ]
        .iter()
        .any(|setting| name.contains(setting))
}

/// The most any cylinder's knock control is pulling at each moment, as a
/// plain number of degrees whichever way the ECU signs it. `None` when the
/// log has no such channels.
pub fn knock_pull(log: &mut LogView) -> Option<Trace> {
    let family = knock_channels(log);
    for index in &family {
        log.ensure(*index);
    }
    let traces: Vec<&Trace> = family
        .iter()
        .filter_map(|index| log.trace_of(*index))
        .collect();
    let step = traces.iter().map(|trace| trace.step()).reduce(f64::min)?;
    let length = traces
        .iter()
        .map(|trace| (trace.len() as f64 * trace.step() / step).ceil() as usize)
        .max()?;
    let values = (0..length)
        .map(|index| {
            let seconds = index as f64 * step;
            traces
                .iter()
                .filter_map(|trace| trace.value_at(seconds))
                .map(f32::abs)
                .reduce(f32::max)
                .unwrap_or(f32::NAN)
        })
        .collect();
    Some(Trace::new(values, step))
}

/// Which figure a channel map shows for each cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Statistic {
    #[default]
    Average,
    Highest,
    Lowest,
    Readings,
}

impl Statistic {
    pub const ALL: [Self; 4] = [Self::Average, Self::Highest, Self::Lowest, Self::Readings];

    pub fn label(self) -> &'static str {
        match self {
            Self::Average => "Average",
            Self::Highest => "Highest",
            Self::Lowest => "Lowest",
            Self::Readings => "Number of readings",
        }
    }
}

/// What one channel read while the engine was in one cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spread {
    pub readings: usize,
    pub average: f64,
    pub low: f64,
    pub high: f64,
}

impl Spread {
    pub fn figure(&self, statistic: Statistic) -> f64 {
        match statistic {
            Statistic::Average => self.average,
            Statistic::Highest => self.high,
            Statistic::Lowest => self.low,
            Statistic::Readings => self.readings as f64,
        }
    }
}

/// Any one log channel laid over the table: knock, ignition timing, an
/// exhaust temperature, whatever the tuner wants to see by cell.
#[derive(Default)]
pub struct ChannelMap {
    pub on: bool,
    pub channel: Option<usize>,
    /// A second channel to take away from the first, such as its aim, so
    /// the table shows how far out the first was.
    pub against: Option<usize>,
    /// Show that difference as a percentage of the second channel.
    pub percent: bool,
    pub statistic: Statistic,
    /// By `[across index, down index]`.
    pub cells: BTreeMap<[u64; 2], Spread>,
    pub problem: String,
    worked_for: Option<String>,
}

impl ChannelMap {
    /// The lowest and highest figure shown, for the colour scale.
    pub fn range(&self) -> Option<(f64, f64)> {
        let figures = || self.cells.values().map(|cell| cell.figure(self.statistic));
        Some((figures().reduce(f64::min)?, figures().reduce(f64::max)?))
    }

    /// How far either side of nothing the colours run when a second
    /// channel is taken away: far enough for nine cells in ten. One wild
    /// cell, such as lambda in free air with the engine stopped, would
    /// otherwise leave every other cell the same colour.
    pub fn reach(&self) -> Option<f64> {
        let mut sizes: Vec<f64> = self
            .cells
            .values()
            .map(|cell| cell.figure(self.statistic).abs())
            .collect();
        sizes.sort_by(f64::total_cmp);
        let nine_in_ten = (sizes.len() * 9).div_ceil(10).max(1) - 1;
        let reach = *sizes.get(nine_in_ten)?;
        (reach > 0.0).then_some(reach).or(sizes.last().copied())
    }
}

/// Every reading of `channel`, gathered into the cell the engine was
/// nearest at that moment. Nothing is filtered: a knock during a
/// transient is still a knock. With `less`, each reading has that
/// channel's taken away first, or is given as a percentage over it.
pub fn spread(
    across: Option<&[f64]>,
    down: Option<&[f64]>,
    x: Option<&Trace>,
    y: Option<&Trace>,
    channel: &Trace,
    less: Option<(&Trace, bool)>,
) -> BTreeMap<[u64; 2], Spread> {
    let along = |axis: Option<&[f64]>, trace: Option<&Trace>, seconds: f64| match (axis, trace) {
        (Some(axis), Some(trace)) => {
            Some(nearest(axis, f64::from(trace.value_at(seconds)?)) as u64)
        }
        (Some(_), None) => None,
        (None, _) => Some(0),
    };
    let mut cells: BTreeMap<[u64; 2], Spread> = BTreeMap::new();
    for index in 0..channel.len() {
        let seconds = index as f64 * channel.step();
        let (Some(value), Some(column), Some(row)) = (
            channel.sample(index).map(f64::from),
            along(across, x, seconds),
            along(down, y, seconds),
        ) else {
            continue;
        };
        let value = match less {
            None => value,
            Some((other, percent)) => {
                let Some(other) = other.value_at(seconds).map(f64::from) else {
                    continue;
                };
                match percent {
                    false => value - other,
                    true if other != 0.0 => (value / other - 1.0) * 100.0,
                    true => continue,
                }
            }
        };
        if !value.is_finite() {
            continue;
        }
        let entry = cells.entry([column, row]).or_insert(Spread {
            readings: 0,
            average: 0.0,
            low: value,
            high: value,
        });
        entry.readings += 1;
        entry.average += value;
        entry.low = entry.low.min(value);
        entry.high = entry.high.max(value);
    }
    for cell in cells.values_mut() {
        cell.average /= cell.readings as f64;
    }
    cells
}

/// Two sets of cells as one.
fn pooled_spread(
    mut whole: BTreeMap<[u64; 2], Spread>,
    more: &BTreeMap<[u64; 2], Spread>,
) -> BTreeMap<[u64; 2], Spread> {
    for (cell, extra) in more {
        whole
            .entry(*cell)
            .and_modify(|known| {
                let (a, b) = (known.readings as f64, extra.readings as f64);
                *known = Spread {
                    readings: known.readings + extra.readings,
                    average: (known.average * a + extra.average * b) / (a + b).max(1.0),
                    low: known.low.min(extra.low),
                    high: known.high.max(extra.high),
                };
            })
            .or_insert(*extra);
    }
    whole
}

/// What knock control did, cell by cell, and what to take out of the
/// timing table for it.
#[derive(Default)]
pub struct Knock {
    pub on: bool,
    /// Take out the most knock control ever pulled in a cell, not the
    /// average of what it pulled there.
    pub biggest: bool,
    /// Degrees pulled, by `[across index, down index]`.
    pub cells: BTreeMap<[u64; 2], Spread>,
    /// The channels it was read from.
    pub channels: Vec<String>,
    pub problem: String,
    worked_for: Option<String>,
}

/// One cell's lambda error on the drive before a change and the one after.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeforeAfter {
    /// Percent the measured lambda was off its aim (with the closed-loop
    /// trim counted in): above nothing is lean, below is rich.
    pub before: f64,
    pub after: f64,
    pub readings: [usize; 2],
}

impl BeforeAfter {
    /// How many percentage points closer to the aim the cell came. Below
    /// nothing it moved away.
    pub fn closer(&self) -> f64 {
        self.before.abs() - self.after.abs()
    }
}

/// Counts as no change either way: under this many percentage points.
pub const MUCH_THE_SAME: f64 = 0.5;

/// Whether a change worked: the kept logs are the drive before it and the
/// open log is the drive after.
#[derive(Default)]
pub struct Compared {
    pub on: bool,
    /// By `[across index, down index]`: cells with enough readings on both
    /// drives.
    pub cells: BTreeMap<[u64; 2], BeforeAfter>,
    pub problem: String,
    /// Why the two sides are not measured the same way, when they are not.
    pub caution: String,
    worked_for: Option<String>,
}

impl Compared {
    /// Cells that came closer to the aim, moved away, and stayed put.
    pub fn tally(&self) -> [usize; 3] {
        let mut tally = [0; 3];
        for cell in self.cells.values() {
            let closer = cell.closer();
            let which = if closer >= MUCH_THE_SAME {
                0
            } else if closer <= -MUCH_THE_SAME {
                1
            } else {
                2
            };
            tally[which] += 1;
        }
        tally
    }

    /// The average size of the error over the cells both drives share,
    /// before and after, each cell counting once.
    pub fn average(&self) -> Option<[f64; 2]> {
        let count = self.cells.len();
        (count > 0).then(|| {
            let sum = |pick: fn(&BeforeAfter) -> f64| {
                self.cells
                    .values()
                    .map(|cell| pick(cell).abs())
                    .sum::<f64>()
                    / count as f64
            };
            [sum(|cell| cell.before), sum(|cell| cell.after)]
        })
    }
}

/// The review of one table against one log.
#[derive(Default)]
pub struct Review {
    pub bindings: BTreeMap<Role, Option<usize>>,
    pub settings: Settings,
    pub outcome: Outcome,
    /// Values the tuner typed or adjusted on the review grid, by
    /// `[across index, down index]`. They replace the log's suggestion.
    pub edits: BTreeMap<[u64; 2], String>,
    /// Set when the outcome was just worked out again, so the screen can
    /// bring the changed cells into view once.
    pub fresh: bool,
    /// Show how many readings are behind each cell, in place of its change.
    pub show_readings: bool,
    /// Show how many readings each cell has, in place of the changes.
    pub coverage: bool,
    /// Put the channel pickers and settings away, to give the table the
    /// room.
    pub hide_setup: bool,
    /// Set when the tuner turns to the knock review, so the screen can
    /// bring up the ignition timing table for it.
    pub wants_timing_table: bool,
    /// Set when the tuner leaves the knock review, so the screen can put
    /// back the table the timing table replaced.
    pub wants_table_back: bool,
    /// Any one channel laid over the table, in place of the fuel review.
    pub map: ChannelMap,
    /// Timing to take out where knock control pulled it, in place of the
    /// fuel review.
    pub knock: Knock,
    /// The open log set against the kept ones, cell by cell.
    pub compared: Compared,
    /// Logs kept so that the open one is counted along with them.
    pub pool: Vec<Kept>,
    /// The table the kept logs' axes were chosen for.
    pool_table: Option<String>,
    /// The table `settings.holds` was last guessed for.
    holds_for: Option<String>,
    /// The lambda delay last measured from the log's fuel cuts: `None`
    /// inside when there were too few cuts to tell.
    pub measured_delay: Option<Option<MeasuredDelay>>,
    /// The log and table the channels were last guessed for.
    guessed_for: Option<(String, String)>,
    /// What the outcome was last worked out from.
    worked_for: Option<String>,
    /// The same, leaving out how much live data had arrived.
    worked_from: Option<String>,
}

/// The first word of a unit, for telling kinds of unit apart: `kPa a` and
/// `kPa` are one kind, `kg` and `%` are not.
fn kind_of_unit(unit: &str) -> String {
    unit.split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

/// An axis and the channel found for it by name can be in different units:
/// an M1 timing table's `Engine Load` axis is a percentage, and the channel
/// of that exact name is a mass in kilograms, so every reading would land
/// in the table's lowest row. When one other channel carries all of the
/// axis's words in the fewest words and is in the axis's unit, that one is
/// the axis. When two are as short as each other there is no telling which
/// is meant, and the channel found by name stands. (For the M1 the plugin
/// names the channel outright, so this is for logs it has no say over.)
fn in_the_axis_unit(log: &LogView, axis: &Axis, wanted: &[&str], found: usize) -> usize {
    let unit = kind_of_unit(&axis.unit);
    let theirs = kind_of_unit(&log.channels[found].unit);
    if unit.is_empty() || theirs.is_empty() || unit == theirs {
        return found;
    }
    let mut fitting: Vec<(usize, usize)> = log
        .channels
        .iter()
        .enumerate()
        .filter(|(_, channel)| kind_of_unit(&channel.unit) == unit)
        .filter_map(|(index, channel)| {
            let name = channel.name.to_lowercase();
            let parts: Vec<&str> = name
                .split(|character: char| !character.is_alphanumeric())
                .filter(|part| !part.is_empty())
                .collect();
            wanted
                .iter()
                .all(|word| parts.contains(word))
                .then_some((parts.len(), index))
        })
        .collect();
    fitting.sort_unstable();
    match fitting.as_slice() {
        [(_, only)] => *only,
        [(fewest, first), (next, _), ..] if fewest < next => *first,
        _ => found,
    }
}

impl Review {
    /// Pick channels by name when the log or the table changes.
    pub fn guess(&mut self, log: &LogView, table: &Table) {
        // Live data keeps growing; it is still the same source.
        let source = match log.live_version {
            Some(_) => log.name.clone(),
            None => format!("{} {}", log.name, log.duration),
        };
        let now = (source, table.summary.id.as_str().to_owned());
        if self.guessed_for.as_ref() == Some(&now) {
            return;
        }
        // A different table: its numbers may mean something else, and logs
        // kept for the last one had their axes chosen for that table.
        if self.holds_for.as_ref() != Some(&now.1) {
            self.holds_for = Some(now.1.clone());
            self.settings.holds = Holds::guess(table);
        }
        if self.pool_table.as_ref() != Some(&now.1) {
            self.pool_table = Some(now.1.clone());
            self.pool.clear();
        }
        self.guessed_for = Some(now);
        self.edits.clear();
        let axis = |role: AxisRole| -> Option<usize> {
            let axis = table.axes.iter().find(|axis| axis.role == role)?;
            // The ECU's own files naming the channel beats matching by name.
            if let Some(named) = &axis.channel
                && let Some(found) = log
                    .channels
                    .iter()
                    .position(|channel| channel.name == *named)
            {
                return Some(found);
            }
            let name = &axis.name;
            let words: Vec<String> = name
                .to_lowercase()
                .split(|character: char| !character.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_owned)
                .collect();
            let wanted: Vec<&str> = words.iter().map(String::as_str).collect();
            let found = (!wanted.is_empty()).then(|| log.find(&wanted)).flatten()?;
            Some(in_the_axis_unit(log, axis, &wanted, found))
        };
        for role in Role::ALL {
            let found = match role {
                Role::Across => axis(AxisRole::X).or_else(|| log.find(&["engine", "speed"])),
                Role::Down => axis(AxisRole::Y),
                _ => role.words().iter().find_map(|words| log.find(words)),
            };
            self.bindings.insert(role, found);
        }
        self.measured_delay = None;
        // Knock is what a tuner most wants to see against an ignition table.
        self.map.channel = [&["knock"][..], &["ignition", "timing"]]
            .iter()
            .find_map(|words| log.find(words));
    }

    /// The table the channels and result here belong to, by its identity.
    pub fn table_id(&self) -> Option<&str> {
        self.guessed_for.as_ref().map(|(_, table)| table.as_str())
    }

    /// Time the lambda delay from the log's fuel cuts, for the tuner to
    /// take or leave.
    pub fn measure_delay(&mut self, log: &mut LogView) {
        for index in self.bindings.values().flatten() {
            log.ensure(*index);
        }
        if let Some(speed) = log.find(&["engine", "speed"]) {
            log.ensure(speed);
        }
        self.measured_delay = Some(measure_delay(log, &self.bindings));
    }

    /// Work the channel map out again if anything it depends on changed.
    pub fn refresh_map(&mut self, log: &mut LogView, table: &Table) {
        let axes = (axis_for(table, AxisRole::X), axis_for(table, AxisRole::Y));
        let (x, y) = (
            self.bindings.get(&Role::Across).copied().flatten(),
            self.bindings.get(&Role::Down).copied().flatten(),
        );
        let key = format!(
            "{:?} {x:?} {y:?} {:?} {:?} {} {axes:?} {:?}",
            self.guessed_for,
            self.map.channel,
            self.map.against,
            self.map.percent,
            log.live_version
        );
        if self.map.worked_for.as_ref() == Some(&key) {
            return;
        }
        self.map.worked_for = Some(key);
        self.map.cells.clear();
        self.map.problem.clear();
        let (Ok(across), Ok(down)) = axes else {
            self.map.problem =
                "This table's axes are not all numbers, so a channel cannot be laid over it."
                    .into();
            return;
        };
        let Some(channel) = self.map.channel else {
            self.map.problem = "Choose the channel to show.".into();
            return;
        };
        if (across.is_some() && x.is_none()) || (down.is_some() && y.is_none()) {
            self.map.problem = "Choose the log channel for each of the table's axes.".into();
            return;
        }
        for index in [x, y, Some(channel), self.map.against]
            .into_iter()
            .flatten()
        {
            log.ensure(index);
        }
        let trace = |index: Option<usize>| index.and_then(|index| log.trace_of(index));
        if let Some(channel) = trace(Some(channel)) {
            self.map.cells = spread(
                across.as_deref(),
                down.as_deref(),
                trace(x),
                trace(y),
                channel,
                trace(self.map.against).map(|other| (other, self.map.percent)),
            );
        }
        if self.map.cells.is_empty() {
            self.map.problem = "That channel has no readings alongside the table's axes.".into();
        }
    }

    /// Keep the open log's readings, so that the next log opened is
    /// counted along with it. Returns false when it was already kept.
    pub fn keep_log(&mut self, log: &mut LogView) -> bool {
        if self.pool.iter().any(|kept| kept.name == log.name) {
            return false;
        }
        for index in self.bindings.values().flatten() {
            log.ensure(*index);
        }
        if let Some(speed) = log.find(&["engine", "speed"]) {
            log.ensure(speed);
        }
        let pull = knock_pull(log);
        let source = source_of(log, &self.bindings);
        let traces = Role::ALL
            .into_iter()
            .filter_map(|role| {
                let index = self.bindings.get(&role).copied().flatten()?;
                Some((role, log.trace_of(index)?.clone()))
            })
            .collect();
        self.pool.push(Kept {
            name: log.name.clone(),
            seconds: log.duration,
            traces,
            speed: source.speed.cloned(),
            trim_percent: source.trim_percent,
            normalised: source.normalised,
            coolant_is_axis: source.coolant_is_axis,
            pull,
        });
        true
    }

    /// Whether the open log is one of the kept ones, and so is already
    /// counted.
    fn is_kept(&self, log: &LogView) -> bool {
        self.pool.iter().any(|kept| kept.name == log.name)
    }

    fn pool_key(&self) -> Vec<&str> {
        self.pool.iter().map(|kept| kept.name.as_str()).collect()
    }

    /// Work out again what knock control pulled in each cell, if anything
    /// it depends on changed.
    pub fn refresh_knock(&mut self, log: &mut LogView, table: &Table) {
        let axes = (axis_for(table, AxisRole::X), axis_for(table, AxisRole::Y));
        let (x, y) = (
            self.bindings.get(&Role::Across).copied().flatten(),
            self.bindings.get(&Role::Down).copied().flatten(),
        );
        let key = format!(
            "{:?} {x:?} {y:?} {axes:?} {:?} {:?}",
            self.guessed_for,
            log.live_version,
            self.pool_key()
        );
        if self.knock.worked_for.as_ref() == Some(&key) {
            return;
        }
        self.knock.worked_for = Some(key);
        self.knock.cells.clear();
        self.knock.problem.clear();
        self.knock.channels = knock_channels(log)
            .into_iter()
            .map(|index| log.channels[index].name.clone())
            .collect();
        let (Ok(across), Ok(down)) = axes else {
            self.knock.problem =
                "This table's axes are not all numbers, so it cannot be reviewed against a log."
                    .into();
            return;
        };
        if (across.is_some() && x.is_none()) || (down.is_some() && y.is_none()) {
            self.knock.problem = "Choose the log channel for each of the table's axes.".into();
            return;
        }
        for index in [x, y].into_iter().flatten() {
            log.ensure(index);
        }
        let own = knock_pull(log);
        let trace = |index: Option<usize>| index.and_then(|index| log.trace_of(index));
        let mut cells = BTreeMap::new();
        if let Some(pull) = own.as_ref().filter(|_| !self.is_kept(log)) {
            cells = spread(
                across.as_deref(),
                down.as_deref(),
                trace(x),
                trace(y),
                pull,
                None,
            );
        }
        for kept in &self.pool {
            if let Some(pull) = &kept.pull {
                let more = spread(
                    across.as_deref(),
                    down.as_deref(),
                    kept.traces.get(&Role::Across),
                    kept.traces.get(&Role::Down),
                    pull,
                    None,
                );
                cells = pooled_spread(cells, &more);
            }
        }
        self.knock.cells = cells;
        if own.is_none() && self.pool.iter().all(|kept| kept.pull.is_none()) {
            self.knock.problem =
                "This log has no channel for what knock control pulled: none is named with \"knock\" and \"trim\" or \"retard\"."
                    .into();
        }
    }

    /// The channels the settings call for beyond the ones chosen: the
    /// throttle and the ECU's word on closed loop, when readings are left
    /// out by them.
    pub fn also_reads(&self, log: &LogView) -> Vec<usize> {
        let throttle = throttle_channel(log).filter(|_| self.settings.after_throttle_seconds > 0.0);
        let closed_loop = closed_loop_channel(log)
            .filter(|_| self.settings.closed_loop_only)
            .map(|(index, _)| index);
        throttle.into_iter().chain(closed_loop).collect()
    }

    /// Work the outcome out again if anything it depends on changed.
    pub fn refresh(&mut self, log: &mut LogView, table: &Table) {
        let axes = (axis_for(table, AxisRole::X), axis_for(table, AxisRole::Y));
        let key = format!(
            "{:?} {:?} {:?} {axes:?} {:?}",
            self.guessed_for,
            self.bindings,
            self.settings,
            self.pool_key()
        );
        let full = format!("{key} {:?}", log.live_version);
        if self.worked_for.as_ref() == Some(&full) {
            return;
        }
        self.worked_for = Some(full);
        // More live data is not a new result to jump the view to.
        self.fresh = self.worked_from.as_ref() != Some(&key);
        self.worked_from = Some(key);
        let (Ok(across), Ok(down)) = axes else {
            self.outcome = Outcome {
                problem:
                    "This table's axes are not all numbers, so it cannot be reviewed against a log."
                        .into(),
                ..Outcome::default()
            };
            return;
        };
        if across.is_none() && down.is_none() {
            self.outcome = Outcome {
                problem:
                    "This is a single value, not a table, so there is nothing to review it against."
                        .into(),
                ..Outcome::default()
            };
            return;
        }
        for index in self.bindings.values().flatten() {
            log.ensure(*index);
        }
        // The lambda delay may go by engine speed, whatever the axes are.
        if let Some(speed) = log.find(&["engine", "speed"]) {
            log.ensure(speed);
        }
        for index in self.also_reads(log) {
            log.ensure(index);
        }
        let (across, down) = (across.as_deref(), down.as_deref());
        let mut outcome = match self.is_kept(log) {
            // Already counted among the kept logs.
            true => Outcome::default(),
            false => calculate(
                &source_of(log, &self.bindings),
                across,
                down,
                &self.settings,
            ),
        };
        for kept in &self.pool {
            let more = calculate(&kept.source(), across, down, &self.settings);
            outcome = pooled(outcome, &more);
        }
        self.outcome = outcome;
    }

    /// Work out again how each cell's error on the open log sets against
    /// the kept logs', if anything it depends on changed.
    pub fn refresh_compared(&mut self, log: &mut LogView, table: &Table) {
        let axes = (axis_for(table, AxisRole::X), axis_for(table, AxisRole::Y));
        let key = format!(
            "{:?} {:?} {:?} {axes:?} {:?} {:?}",
            self.guessed_for,
            self.bindings,
            self.settings,
            self.pool_key(),
            log.live_version
        );
        if self.compared.worked_for.as_ref() == Some(&key) {
            return;
        }
        self.compared.worked_for = Some(key);
        self.compared.cells.clear();
        self.compared.problem.clear();
        self.compared.caution.clear();
        let (Ok(across), Ok(down)) = axes else {
            self.compared.problem =
                "This table's axes are not all numbers, so it cannot be reviewed against a log."
                    .into();
            return;
        };
        if self.pool.is_empty() {
            self.compared.problem = "Open the log from before the change and press \"Keep this log as the drive before\". Then open the log from after it.".into();
            return;
        }
        if self.is_kept(log) {
            self.compared.problem = "This log is the one kept as the drive before. Open the log from after the change to set against it.".into();
            return;
        }
        self.compared.caution = self.uneven();
        for index in self.bindings.values().flatten() {
            log.ensure(*index);
        }
        if let Some(speed) = log.find(&["engine", "speed"]) {
            log.ensure(speed);
        }
        let (across, down) = (across.as_deref(), down.as_deref());
        let after = calculate(
            &source_of(log, &self.bindings),
            across,
            down,
            &self.settings,
        );
        if !after.problem.is_empty() {
            self.compared.problem = after.problem;
            return;
        }
        let mut before = Outcome::default();
        for kept in &self.pool {
            let more = calculate(&kept.source(), across, down, &self.settings);
            before = pooled(before, &more);
        }
        let needed = self.settings.minimum_samples.max(1);
        let error = |result: &CellResult| (result.ratio - 1.0) * 100.0;
        self.compared.cells = after
            .cells
            .iter()
            .filter_map(|(cell, now)| {
                let then = before.cells.get(cell)?;
                (then.samples >= needed && now.samples >= needed).then_some((
                    *cell,
                    BeforeAfter {
                        before: error(then),
                        after: error(now),
                        readings: [then.samples, now.samples],
                    },
                ))
            })
            .collect();
        if self.compared.cells.is_empty() {
            self.compared.problem = format!(
                "No cell has {needed} readings or more on both drives, so there is nothing to set side by side."
            );
        }
    }

    /// What the open log and the kept ones do not have in common that
    /// changes the sums: a closed-loop trim channel, or a fuel cut channel,
    /// on one side only. Empty when both sides are measured the same way.
    fn uneven(&self) -> String {
        let now = |role: Role| self.bindings.get(&role).is_some_and(Option::is_some);
        let then = |role: Role| self.pool.iter().all(|kept| kept.traces.contains_key(&role));
        let side = |has_now: bool| {
            if has_now {
                "the drive before has none"
            } else {
                "this log has none"
            }
        };
        let mut said = Vec::new();
        if self.settings.use_trim && now(Role::Trim) != then(Role::Trim) {
            said.push(format!(
                "One side has a closed-loop trim channel and {}, so the fuel the ECU was adding or taking away is counted on one side only.",
                side(now(Role::Trim))
            ));
        }
        if now(Role::FuelCut) != then(Role::FuelCut) {
            said.push(format!(
                "One side has a fuel cut channel and {}, so readings taken during a fuel cut are left out on one side only.",
                side(now(Role::FuelCut))
            ));
        }
        if said.is_empty() {
            return String::new();
        }
        format!(
            "The two drives are not measured the same way. {} Read this as a rough guide.",
            said.join(" ")
        )
    }

    /// How a correction is applied to this table's numbers. A timing
    /// table under knock review is always a plain amount.
    fn holds(&self) -> Holds {
        if self.knock.on {
            Holds::Amount
        } else {
            self.settings.holds
        }
    }

    /// The change from one value to another, as a suggestion carries it.
    fn change(&self, old: f64, new: f64) -> (f64, f64, &'static str) {
        if self.knock.on {
            let degrees = new - old;
            return (
                degrees * FULL_COLOUR_PERCENT / KNOCK_FULL_DEGREES,
                degrees,
                " deg",
            );
        }
        let holds = self.holds();
        let (before, after) = (holds.factor(old), holds.factor(new));
        let percent = if before != 0.0 {
            (after / before - 1.0) * 100.0
        } else {
            0.0
        };
        (percent, percent, "%")
    }

    /// What the log alone says the cell should become.
    fn log_suggestion(&self, table: &Table, site: Site) -> Option<Suggestion> {
        let cell = [site[0], site[1]];
        let old_text = table.cell(site)?.text.trim().to_owned();
        let old = old_text.parse::<f64>().ok()?;
        let decimals = old_text.split_once('.').map_or(0, |(_, part)| part.len());
        let needed = self.settings.minimum_samples.max(1);
        let (new, samples) = if self.knock.on {
            let pulled = self.knock.cells.get(&cell)?;
            let take = if self.knock.biggest {
                pulled.high
            } else {
                pulled.average
            };
            if pulled.readings < needed || take < KNOCK_LEAST {
                return None;
            }
            // Only ever less timing, never more.
            (old - take, pulled.readings)
        } else {
            let result = self.outcome.cells.get(&cell)?;
            if result.samples < needed {
                return None;
            }
            let holds = self.holds();
            (
                holds.value(holds.factor(old) * result.ratio),
                result.samples,
            )
        };
        let text = format!("{new:.decimals$}");
        let (change_percent, amount, unit) = self.change(old, new);
        (text != old_text).then_some(Suggestion {
            text,
            change_percent,
            amount,
            unit,
            samples,
        })
    }

    /// What the cell at a site would become: the tuner's own value when one
    /// was entered, else the log's suggestion. `None` when it stays as it is.
    pub fn suggestion(&self, table: &Table, site: Site) -> Option<Suggestion> {
        let Some(edit) = self.edits.get(&[site[0], site[1]]) else {
            return self.log_suggestion(table, site);
        };
        let old_text = table.cell(site)?.text.trim().to_owned();
        if *edit == old_text {
            return None;
        }
        let (change_percent, amount, unit) = match (edit.parse::<f64>(), old_text.parse::<f64>()) {
            (Ok(new), Ok(old)) => self.change(old, new),
            _ => (0.0, 0.0, if self.knock.on { " deg" } else { "%" }),
        };
        let cell = [site[0], site[1]];
        let samples = if self.knock.on {
            self.knock
                .cells
                .get(&cell)
                .map_or(0, |pulled| pulled.readings)
        } else {
            self.outcome
                .cells
                .get(&cell)
                .map_or(0, |result| result.samples)
        };
        Some(Suggestion {
            text: edit.clone(),
            change_percent,
            amount,
            unit,
            samples,
        })
    }

    pub fn is_edited(&self, site: Site) -> bool {
        self.edits.contains_key(&[site[0], site[1]])
    }

    /// The value the review grid shows at a site.
    pub fn shown(&self, table: &Table, site: Site) -> Option<String> {
        self.suggestion(table, site)
            .map(|suggestion| suggestion.text)
            .or_else(|| table.cell(site).map(|cell| cell.text.clone()))
    }

    /// Cells a change would leave sticking out from the cells around them,
    /// with how far out each would be, in percent. A cell counts when it
    /// would sit more than `ROUGH_AT` from the average of its neighbours
    /// and the change made that worse by more than `ROUGH_WORSE`.
    pub fn rough(&self, table: &Table, plane: u64) -> BTreeMap<[u64; 2], (f64, f64)> {
        let shape = table.shape();
        let number = |x: i64, y: i64, new: bool| -> Option<f64> {
            if x < 0 || y < 0 || x >= shape[0] as i64 || y >= shape[1] as i64 {
                return None;
            }
            let site = [x as u64, y as u64, plane];
            let text = if new {
                self.shown(table, site)?
            } else {
                table.cell(site)?.text.clone()
            };
            // Compared as what each does to the fuel, so that trims either
            // side of zero can be set against each other.
            Some(self.holds().factor(text.trim().parse().ok()?))
        };
        // How far a cell stands from the average of the cells beside it.
        let out_by = |x: i64, y: i64, new: bool| -> Option<f64> {
            let beside: Vec<f64> = [(-1, 0), (1, 0), (0, -1), (0, 1)]
                .iter()
                .filter_map(|(dx, dy)| number(x + dx, y + dy, new))
                .collect();
            let average = beside.iter().sum::<f64>() / beside.len() as f64;
            if beside.len() < 2 || average == 0.0 {
                return None;
            }
            Some((number(x, y, new)? / average - 1.0) * 100.0)
        };
        let mut rough = BTreeMap::new();
        for y in 0..shape[1] as i64 {
            for x in 0..shape[0] as i64 {
                if self
                    .suggestion(table, [x as u64, y as u64, plane])
                    .is_none()
                {
                    continue;
                }
                if let (Some(after), Some(before)) = (out_by(x, y, true), out_by(x, y, false))
                    && after.abs() > ROUGH_AT
                    && after.abs() > before.abs() + ROUGH_WORSE
                {
                    rough.insert([x as u64, y as u64], (after, before));
                }
            }
        }
        rough
    }

    /// Bring every rough cell halfway to the average of the cells beside
    /// it. The results become the tuner's own values, to keep or delete.
    /// Returns how many cells were changed.
    pub fn smooth_rough(&mut self, table: &Table, plane: u64) -> usize {
        let holds = self.holds();
        let shape = table.shape();
        let mut made = Vec::new();
        for cell in self.rough(table, plane).into_keys() {
            let site = [cell[0], cell[1], plane];
            let number = |site: Site| -> Option<f64> {
                Some(holds.factor(self.shown(table, site)?.trim().parse().ok()?))
            };
            let beside: Vec<f64> = [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)]
                .iter()
                .filter_map(|(dx, dy)| {
                    let (x, y) = (cell[0] as i64 + dx, cell[1] as i64 + dy);
                    (x >= 0 && y >= 0 && x < shape[0] as i64 && y < shape[1] as i64)
                        .then(|| number([x as u64, y as u64, plane]))
                        .flatten()
                })
                .collect();
            let (Some(own), Some(old_text)) = (
                number(site),
                table.cell(site).map(|cell| cell.text.trim().to_owned()),
            ) else {
                continue;
            };
            if beside.is_empty() {
                continue;
            }
            let around = beside.iter().sum::<f64>() / beside.len() as f64;
            let decimals = old_text.split_once('.').map_or(0, |(_, part)| part.len());
            let text = format!("{:.decimals$}", holds.value((own + around) / 2.0));
            made.push((cell, text));
        }
        let count = made.len();
        self.edits.extend(made);
        count
    }

    /// Carry changes into the cells beside them that have none of their
    /// own: each gets `CARRY` of the average change of the changed cells
    /// beside it, so a corrected patch does not end in a step. One cell
    /// out only. The results become the tuner's own values. Returns how
    /// many cells were given one.
    pub fn carry_out(&mut self, table: &Table, plane: u64) -> usize {
        let holds = self.holds();
        let shape = table.shape();
        let old = |site: Site| -> Option<f64> { table.cell(site)?.text.trim().parse().ok() };
        // How each changed cell moved: a ratio for fuel, degrees for timing.
        let moved = |site: Site| -> Option<f64> {
            let new: f64 = self.suggestion(table, site)?.text.trim().parse().ok()?;
            let before = old(site)?;
            Some(if self.knock.on {
                new - before
            } else {
                let from = holds.factor(before);
                (from != 0.0).then(|| holds.factor(new) / from)?
            })
        };
        let mut made = Vec::new();
        for y in 0..shape[1] as i64 {
            for x in 0..shape[0] as i64 {
                let site = [x as u64, y as u64, plane];
                if self.suggestion(table, site).is_some() || self.is_edited(site) {
                    continue;
                }
                let beside: Vec<f64> = [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)]
                    .iter()
                    .filter_map(|(dx, dy)| {
                        let (x, y) = (x + dx, y + dy);
                        (x >= 0 && y >= 0 && x < shape[0] as i64 && y < shape[1] as i64)
                            .then(|| moved([x as u64, y as u64, plane]))
                            .flatten()
                    })
                    .collect();
                let (Some(before), Some(cell)) = (old(site), table.cell(site)) else {
                    continue;
                };
                if beside.is_empty() || !cell.editable {
                    continue;
                }
                let around = beside.iter().sum::<f64>() / beside.len() as f64;
                let new = if self.knock.on {
                    before + CARRY * around
                } else {
                    holds.value(holds.factor(before) * (1.0 + CARRY * (around - 1.0)))
                };
                let old_text = cell.text.trim();
                let decimals = old_text.split_once('.').map_or(0, |(_, part)| part.len());
                let text = format!("{new:.decimals$}");
                if text != old_text {
                    made.push(([x as u64, y as u64], text));
                }
            }
        }
        let count = made.len();
        self.edits.extend(made);
        count
    }

    /// How many cells have enough readings for a suggestion, and how many
    /// more have some but not enough.
    pub fn covered(&self) -> (usize, usize) {
        let needed = self.settings.minimum_samples.max(1);
        let enough = |cell: &&CellResult| cell.samples >= needed;
        let cells = || self.outcome.cells.values();
        (
            cells().filter(enough).count(),
            cells()
                .filter(|cell| !enough(cell) && cell.samples > 0)
                .count(),
        )
    }

    /// Values to stage: every cell that would change, or only those for
    /// which `wanted` is true.
    pub fn values(
        &self,
        table: &Table,
        plane: u64,
        wanted: &dyn Fn(Site) -> bool,
    ) -> Vec<(Site, String)> {
        let shape = table.shape();
        let mut values = Vec::new();
        for y in 0..shape[1] as u64 {
            for x in 0..shape[0] as u64 {
                let site = [x, y, plane];
                if wanted(site)
                    && let Some(suggestion) = self.suggestion(table, site)
                {
                    values.push((site, suggestion.text));
                }
            }
        }
        values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_knock_setting_sent_as_a_channel_is_not_timing_pulled() {
        assert!(is_knock_pull("Ignition Cylinder 5 Trim Knock"));
        assert!(is_knock_pull("Knock Retard Cylinder 1"));
        assert!(!is_knock_pull("Knock Trim Limit"));
        assert!(!is_knock_pull("Knock Trim Gain"));
        assert!(!is_knock_pull("Knock Level Cylinder 1"));
    }

    #[test]
    fn an_axis_takes_the_channel_in_its_own_unit() {
        let field = |name: &str, unit: &str, value: f32| crate::mlg::Field {
            name: name.to_owned(),
            unit: unit.to_owned(),
            values: vec![value, value, value],
        };
        let made = |fields| {
            LogView::from_readings("drive".into(), &[0.0, 0.1, 0.2], fields, String::new()).unwrap()
        };
        let mut timing = table();
        timing.axes[1].name = "Engine Load".into();
        timing.axes[1].unit = "%".into();
        let log = made(vec![
            field("Engine Speed", "rpm", 2000.0),
            field("Engine Load", "kg", 0.0004),
            field("Engine Load Normalised", "%", 60.0),
            field("Engine Load Normalised Filtered Slowly", "%", 60.0),
        ]);
        let mut review = Review::default();
        review.guess(&log, &timing);
        let down = review.bindings[&Role::Down].unwrap();
        assert_eq!(log.channels[down].name, "Engine Load Normalised");
        // The ECU's own files naming the channel settles it outright.
        timing.axes[1].channel = Some("Engine Load Normalised Filtered Slowly".into());
        let mut review = Review::default();
        review.guess(&log, &timing);
        let down = review.bindings[&Role::Down].unwrap();
        assert_eq!(
            log.channels[down].name,
            "Engine Load Normalised Filtered Slowly"
        );
        timing.axes[1].channel = None;
        // Two as short as each other: no telling, so the name stands. The
        // same with nothing in the axis's unit, and with a unit that only
        // differs after its first word.
        let log = made(vec![
            field("Engine Speed", "rpm", 2000.0),
            field("Engine Load", "kg", 0.0004),
            field("Engine Load Average", "%", 20.0),
            field("Engine Load Normalised", "%", 60.0),
        ]);
        let mut review = Review::default();
        review.guess(&log, &timing);
        let down = review.bindings[&Role::Down].unwrap();
        assert_eq!(log.channels[down].name, "Engine Load");
        let log = made(vec![
            field("Engine Speed", "rpm", 2000.0),
            field("Engine Load", "kg", 0.0004),
        ]);
        let mut review = Review::default();
        review.guess(&log, &timing);
        let down = review.bindings[&Role::Down].unwrap();
        assert_eq!(log.channels[down].name, "Engine Load");
        let fuel = table();
        let log = made(vec![
            field("Engine Speed", "rpm", 2000.0),
            field("Inlet Manifold Pressure", "kPa a", 100.0),
            field("Inlet Manifold Pressure Estimate", "kPa", 100.0),
        ]);
        let mut review = Review::default();
        review.guess(&log, &fuel);
        let down = review.bindings[&Role::Down].unwrap();
        assert_eq!(log.channels[down].name, "Inlet Manifold Pressure");
    }
    use ecuworkbench_core::{
        ecu::{Axis, Cell, EditPolicy, TableId, TableSummary},
        log::can::{CanDocument, DbcDocument},
    };

    fn table() -> Table {
        let (speeds, loads) = (["1000", "2000", "3000"], ["50.0", "100.0"]);
        let cells = (0..2u64)
            .flat_map(|y| {
                (0..3u64).map(move |x| Cell {
                    site: [x, y, 0],
                    text: "80.0".into(),
                    native: None,
                    editable: true,
                })
            })
            .collect();
        Table {
            summary: TableSummary {
                single: false,
                id: TableId::new("ve"),
                name: "Engine Efficiency".into(),
                group: Vec::new(),
                unit: "%".into(),
                edit: EditPolicy::Editable,
            },
            axes: vec![
                Axis {
                    role: AxisRole::X,
                    name: "Engine Speed".into(),
                    unit: "rpm".into(),
                    labels: speeds.iter().map(|label| (*label).to_owned()).collect(),
                    channel: None,
                },
                Axis {
                    role: AxisRole::Y,
                    name: "Inlet Manifold Pressure".into(),
                    unit: "kPa".into(),
                    labels: loads.iter().map(|label| (*label).to_owned()).collect(),
                    channel: None,
                },
            ],
            cells,
            notes: Vec::new(),
        }
    }

    /// 10 Hz: speed, pressure, lambda, aim, fuel cut state in one message.
    fn log(rows: &[(u16, u8, u8, u8, u8, usize)]) -> LogView {
        log_named("drive.log", rows, "", &|_| (0, 0))
    }

    /// The same, under a name, with up to two more channels in the last
    /// two bytes: `extra` is their lines for the DBC, and `tail` gives the
    /// two bytes for each tenth of a second.
    fn log_named(
        name: &str,
        rows: &[(u16, u8, u8, u8, u8, usize)],
        extra: &str,
        tail: &dyn Fn(usize) -> (u8, u8),
    ) -> LogView {
        let dbc = DbcDocument::from_bytes(
            format!(
                "BO_ 1600 General: 8 ECU\n SG_ Engine_Speed : 7|16@0+ (1,0) [0|0] \"rpm\" X\n SG_ Inlet_Manifold_Pressure : 23|8@0+ (1,0) [0|0] \"kPa\" X\n SG_ Exhaust_Lambda : 31|8@0+ (0.01,0) [0|0] \"LA\" X\n SG_ Fuel_Mixture_Aim : 39|8@0+ (0.01,0) [0|0] \"LA\" X\n SG_ Fuel_Cut_State : 47|8@0+ (1,0) [0|0] \"\" X\n{extra}\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let mut text = String::new();
        let mut tenth = 0;
        for (speed, pressure, lambda, aim, cut, count) in rows {
            for _ in 0..*count {
                let (first, second) = tail(tenth);
                text.push_str(&format!(
                    "({}.{}00000) can0 640#{speed:04X}{pressure:02X}{lambda:02X}{aim:02X}{cut:02X}{first:02X}{second:02X}\n",
                    100 + tenth / 10,
                    tenth % 10
                ));
                tenth += 1;
            }
        }
        let can = CanDocument::from_bytes_with(text.as_bytes(), name, false, &|| false).unwrap();
        LogView::from_can(&can, &dbc, name.into()).unwrap()
    }

    /// A warm-up trim against coolant temperature: one row, in percent.
    fn warm_up_table() -> Table {
        let mut table = table();
        table.summary.id = TableId::new("warm-up");
        table.summary.name = "Coolant Temperature Fuel Volume Compensation".into();
        table.axes = vec![Axis {
            role: AxisRole::X,
            name: "Coolant Temperature".into(),
            unit: "C".into(),
            labels: ["0", "40", "80"].map(str::to_owned).to_vec(),
            channel: None,
        }];
        table.cells = ["20.0", "10.0", "0.0"]
            .iter()
            .enumerate()
            .map(|(x, text)| Cell {
                site: [x as u64, 0, 0],
                text: (*text).to_owned(),
                native: None,
                editable: true,
            })
            .collect();
        table
    }

    #[test]
    fn readings_outside_closed_loop_and_after_the_throttle_moved_can_be_left_out() {
        // Ten seconds at 10 Hz in one cell, 10 % lean throughout. Closed
        // loop comes on at 4 s. The throttle jumps 20 % at 6 s.
        let step = 0.1;
        let flat = |value: f32| Trace::new(vec![value; 100], step);
        let (speed, load, lambda) = (flat(2000.0), flat(100.0), flat(1.1));
        let running = Trace::new(
            (0..100)
                .map(|at| if at >= 40 { 1.0 } else { 0.0 })
                .collect(),
            step,
        );
        let throttle = Trace::new(
            (0..100)
                .map(|at| if at >= 60 { 30.0 } else { 10.0 })
                .collect(),
            step,
        );
        let source = Source {
            across: Some(&speed),
            down: Some(&load),
            lambda: Some(&lambda),
            throttle: Some(&throttle),
            closed_loop: Some((&running, 1.0)),
            ..Source::default()
        };
        let axes = ([1000.0, 2000.0, 3000.0], [50.0, 100.0]);
        let mut settings = Settings {
            settle_seconds: 0.0,
            ..Settings::default()
        };
        let work = |settings: &Settings| {
            let outcome = calculate(&source, Some(&axes.0), Some(&axes.1), settings);
            (outcome.cells[&[1, 1]].samples, outcome.skipped)
        };
        // A plain review counts them all.
        let (samples, skipped) = work(&settings);
        assert_eq!((samples, skipped.len()), (100, 0));
        settings.closed_loop_only = true;
        let (samples, skipped) = work(&settings);
        assert_eq!(samples, 60);
        assert_eq!(skipped["Closed loop was not running"], 40);
        // The jump is seen from 6.0 s until the look back of 0.3 s has
        // passed it, at 6.2 s; a second and a half after that is left out.
        settings.after_throttle_seconds = 1.5;
        let (samples, skipped) = work(&settings);
        assert_eq!(skipped["Just after the throttle moved"], 18);
        assert_eq!(samples, 42);
        // An ECU that does not say is not held to it.
        let silent = Source {
            closed_loop: None,
            throttle: None,
            ..source
        };
        let outcome = calculate(&silent, Some(&axes.0), Some(&axes.1), &settings);
        assert_eq!(outcome.cells[&[1, 1]].samples, 100);
    }

    #[test]
    fn kept_logs_are_counted_with_the_open_one() {
        let table = table();
        let mut first = log_named("one.log", &[(2040, 96, 110, 100, 0, 10)], "", &|_| (0, 0));
        let mut second = log_named("two.log", &[(2040, 96, 90, 100, 0, 20)], "", &|_| (0, 0));
        let mut review = Review::default();
        review.settings.settle_seconds = 0.0;
        review.guess(&first, &table);
        review.refresh(&mut first, &table);
        let alone = review.outcome.cells[&[1, 1]];
        assert_eq!(alone.samples, 10);
        assert!(review.keep_log(&mut first));
        assert!(!review.keep_log(&mut first), "not kept twice");
        review.refresh(&mut first, &table);
        assert_eq!(
            review.outcome.cells[&[1, 1]],
            alone,
            "the open log is one of the kept ones, so it is counted once"
        );
        // Another log for the same table is counted along with the kept one.
        review.guess(&second, &table);
        review.refresh(&mut second, &table);
        let both = review.outcome.cells[&[1, 1]];
        assert_eq!(both.samples, 30);
        assert!(
            (both.ratio - (10.0 * 1.1 + 20.0 * 0.9) / 30.0).abs() < 1e-6,
            "{both:?}"
        );
        assert_eq!((review.outcome.total, review.outcome.used), (30, 30));
        // A different table: its axes may be other channels, so they go.
        let mut other = self::table();
        other.summary.id = TableId::new("other");
        review.guess(&second, &other);
        assert!(review.pool.is_empty());
    }

    #[test]
    fn a_drive_after_a_change_is_set_against_the_one_before() {
        let table = table();
        // Before: 10 % lean at 2,000 rpm, 5 % rich at 3,000. After: 2 % lean
        // and 9 % rich. A third cell is only visited afterwards.
        let mut before = log_named(
            "before.log",
            &[(2040, 96, 110, 100, 0, 10), (3000, 96, 95, 100, 0, 10)],
            "",
            &|_| (0, 0),
        );
        let mut after = log_named(
            "after.log",
            &[
                (2040, 96, 102, 100, 0, 10),
                (3000, 96, 91, 100, 0, 10),
                (1000, 50, 120, 100, 0, 10),
            ],
            "",
            &|_| (0, 0),
        );
        let mut review = Review::default();
        review.settings.settle_seconds = 0.0;
        review.guess(&before, &table);
        review.refresh_compared(&mut before, &table);
        assert!(review.compared.problem.contains("Keep this log as"));
        review.keep_log(&mut before);
        review.refresh_compared(&mut before, &table);
        assert!(review.compared.problem.contains("drive before"));
        review.guess(&after, &table);
        review.refresh_compared(&mut after, &table);
        assert!(
            review.compared.problem.is_empty(),
            "{}",
            review.compared.problem
        );
        assert_eq!(
            review.compared.cells.len(),
            2,
            "only cells both drives visited"
        );
        let better = review.compared.cells[&[1, 1]];
        assert!((better.before - 10.0).abs() < 1e-4 && (better.after - 2.0).abs() < 1e-4);
        assert!((better.closer() - 8.0).abs() < 1e-4);
        let worse = review.compared.cells[&[2, 1]];
        assert!((worse.before + 5.0).abs() < 1e-4 && (worse.after + 9.0).abs() < 1e-4);
        assert_eq!(review.compared.tally(), [1, 1, 0]);
        let [was, is] = review.compared.average().unwrap();
        assert!((was - 7.5).abs() < 1e-4 && (is - 5.5).abs() < 1e-4);
        assert_eq!(
            review.compared.caution, "",
            "both logs have the same channels"
        );

        // A log with no fuel cut channel, as a MoTeC logger file may be,
        // against a kept one that has it: say so.
        review.bindings.insert(Role::FuelCut, None);
        review.refresh_compared(&mut after, &table);
        assert!(
            review
                .compared
                .caution
                .contains("fuel cut channel and this log has none"),
            "{}",
            review.compared.caution
        );
        assert!(!review.compared.caution.contains("closed-loop"));

        // A kept drive with a closed-loop trim channel against a log
        // without one. With the trim left out of the sums it does not matter.
        let mut trimmed = log_named(
            "trimmed.log",
            &[(2040, 96, 110, 100, 0, 10)],
            " SG_ Fuel_Closed_Loop_Control_Bank_1_Trim : 55|8@0+ (1,-100) [0|0] \"%\" X",
            &|_| (100, 0),
        );
        let mut review = Review::default();
        review.settings.settle_seconds = 0.0;
        review.guess(&trimmed, &table);
        assert!(review.bindings[&Role::Trim].is_some());
        review.keep_log(&mut trimmed);
        review.guess(&after, &table);
        review.refresh_compared(&mut after, &table);
        assert!(
            review
                .compared
                .caution
                .contains("closed-loop trim channel and this log has none"),
            "{}",
            review.compared.caution
        );
        review.settings.use_trim = false;
        review.refresh_compared(&mut after, &table);
        assert_eq!(review.compared.caution, "");
    }

    #[test]
    fn a_reading_between_cells_can_be_shared_among_them() {
        let table = table();
        // Three quarters of the way from 1,000 to 2,000 rpm, on a row.
        let mut log = log(&[(1750, 100, 110, 100, 0, 20)]);
        let mut review = Review::default();
        review.settings.settle_seconds = 0.0;
        review.guess(&log, &table);
        review.refresh(&mut log, &table);
        assert_eq!(review.outcome.cells.len(), 1, "all to the nearest cell");
        assert_eq!(review.outcome.cells[&[1, 1]].samples, 20);
        review.settings.share_between_cells = true;
        review.refresh(&mut log, &table);
        let (near, far) = (review.outcome.cells[&[1, 1]], review.outcome.cells[&[0, 1]]);
        assert_eq!((near.samples, far.samples), (15, 5));
        assert!((near.ratio - 1.1).abs() < 1e-6 && (far.ratio - 1.1).abs() < 1e-6);
        assert_eq!(review.outcome.cells.len(), 2, "nothing for the other row");
        assert_eq!(review.outcome.used, 20, "each reading is still one reading");
        assert_eq!(between(&[1000.0, 2000.0, 3000.0], 500.0), (0, 0.0));
        assert_eq!(between(&[1000.0, 2000.0, 3000.0], 9000.0), (2, 0.0));
        assert_eq!(between(&[3000.0, 2000.0, 1000.0], 2250.0), (0, 0.75));
    }

    #[test]
    fn a_one_axis_trim_table_is_reviewed_as_a_trim() {
        let table = warm_up_table();
        // Cold, and 5 % lean of the aim.
        let mut log = log_named(
            "cold.log",
            &[(1500, 40, 105, 100, 0, 20)],
            " SG_ Coolant_Temperature : 55|8@0+ (1,0) [0|0] \"C\" X\n",
            &|_| (38, 0),
        );
        let mut review = Review::default();
        review.settings.settle_seconds = 0.0;
        review.guess(&log, &table);
        assert_eq!(
            review.settings.holds,
            Holds::PercentTrim,
            "from its name and unit"
        );
        assert_eq!(review.bindings[&Role::Down], None);
        review.refresh(&mut log, &table);
        assert_eq!(review.outcome.problem, "");
        // Coolant is the axis, so cold readings are not left out.
        assert_eq!(review.outcome.cells[&[1, 0]].samples, 20);
        let suggestion = review.suggestion(&table, [1, 0, 0]).unwrap();
        assert_eq!(suggestion.text, "15.5", "10 % more fuel, and 5 % on top");
        assert_eq!(suggestion.label(), "+5.0%");
        // Told the table is an amount, the number itself is scaled.
        review.settings.holds = Holds::Amount;
        assert_eq!(review.suggestion(&table, [1, 0, 0]).unwrap().text, "10.5");
        assert_eq!(Holds::guess(&self::table()), Holds::Amount);
        // The same name on values about 100 is a multiplier written as a
        // percentage, as a MegaSquirt warm-up enrichment is.
        let mut about_100 = warm_up_table();
        for (cell, text) in about_100.cells.iter_mut().zip(["180", "140", "100"]) {
            cell.text = text.to_owned();
        }
        assert_eq!(Holds::guess(&about_100), Holds::Amount);
        // Unless the unit itself says it is a trim, as MoTeC's does: a
        // cranking compensation can be well over 100.
        about_100.summary.unit = "%Trim".into();
        assert_eq!(Holds::guess(&about_100), Holds::PercentTrim);
    }

    /// Two cylinders' knock trims, in tenths of a degree, signed as the
    /// MoTeC signs them: negative is timing taken out.
    const KNOCK: &str = " SG_ Ignition_Cyl_1_Trim_Knock : 55|8@0+ (-0.1,0) [0|0] \"deg\" X\n SG_ Ignition_Cyl_2_Trim_Knock : 63|8@0+ (-0.1,0) [0|0] \"deg\" X\n";

    #[test]
    fn timing_that_knock_control_pulled_is_taken_out_and_never_added() {
        let table = table();
        // For the first second cylinder 1 is pulled 1.0 and cylinder 2 2.0.
        let mut log = log_named("knock.log", &[(2040, 96, 90, 90, 0, 20)], KNOCK, &|tenth| {
            if tenth < 10 { (10, 20) } else { (0, 0) }
        });
        let mut review = Review::default();
        review.guess(&log, &table);
        review.knock.on = true;
        review.refresh_knock(&mut log, &table);
        assert_eq!(review.knock.problem, "");
        assert_eq!(review.knock.channels.len(), 2);
        let pulled = review.knock.cells[&[1, 1]];
        assert_eq!(pulled.readings, 20);
        assert!((pulled.average - 1.0).abs() < 1e-6, "{pulled:?}");
        assert!(
            (pulled.high - 2.0).abs() < 1e-6,
            "the worse cylinder counts"
        );
        let suggestion = review.suggestion(&table, [1, 1, 0]).unwrap();
        assert_eq!(suggestion.text, "79.0");
        assert_eq!(suggestion.label(), "-1.0 deg");
        review.knock.biggest = true;
        assert_eq!(review.suggestion(&table, [1, 1, 0]).unwrap().text, "78.0");
        assert!(
            review.suggestion(&table, [0, 0, 0]).is_none(),
            "untouched cells stay"
        );
        // Half of it is carried into the three cells beside it.
        review.knock.biggest = false;
        assert_eq!(review.carry_out(&table, 0), 3);
        assert_eq!(review.edits[&[0, 1]], "79.5");
        assert_eq!(review.edits[&[1, 0]], "79.5");
        assert!(!review.edits.contains_key(&[0, 0]), "one cell out only");

        // Kept, it is counted with the next log, which has no knock at all.
        let mut quiet = log_named("quiet.log", &[(2040, 96, 90, 90, 0, 20)], KNOCK, &|_| {
            (0, 0)
        });
        assert!(review.keep_log(&mut log));
        review.guess(&quiet, &table);
        review.refresh_knock(&mut quiet, &table);
        let pulled = review.knock.cells[&[1, 1]];
        assert_eq!(pulled.readings, 40);
        assert!((pulled.average - 0.5).abs() < 1e-6 && (pulled.high - 2.0).abs() < 1e-6);

        // A log with no such channel says so.
        let mut plain = self::log(&[(2040, 96, 90, 90, 0, 20)]);
        let mut review = Review::default();
        review.guess(&plain, &table);
        review.knock.on = true;
        review.refresh_knock(&mut plain, &table);
        assert!(
            review.knock.problem.contains("knock control"),
            "{}",
            review.knock.problem
        );
    }

    #[test]
    fn a_rough_cell_is_smoothed_and_its_change_carried_out() {
        let table = table();
        // One cell 10 % lean with nothing around it.
        let mut log = log(&[(2040, 96, 110, 100, 0, 20)]);
        let mut review = Review::default();
        review.guess(&log, &table);
        review.refresh(&mut log, &table);
        assert_eq!(review.suggestion(&table, [1, 1, 0]).unwrap().text, "88.0");
        assert_eq!(review.smooth_rough(&table, 0), 1);
        assert_eq!(
            review.edits[&[1, 1]],
            "84.0",
            "halfway to the cells beside it"
        );
        assert_eq!(review.carry_out(&table, 0), 3);
        assert_eq!(review.edits[&[0, 1]], "82.0", "half of its 5 %");
        // Asked again, it goes one cell further, at half strength again.
        assert_eq!(review.carry_out(&table, 0), 2);
        assert_eq!(review.edits[&[0, 0]], "81.0");
    }

    #[test]
    fn a_channel_can_be_shown_as_how_far_it_was_from_another() {
        let table = table();
        let mut log = log(&[(2040, 96, 110, 100, 0, 10)]);
        let mut review = Review::default();
        review.guess(&log, &table);
        review.map.channel = log.find(&["exhaust", "lambda"]);
        review.map.against = log.find(&["fuel", "mixture", "aim"]);
        review.refresh_map(&mut log, &table);
        let cell = review.map.cells[&[1, 1]];
        assert!((cell.average - 0.1).abs() < 1e-5, "{cell:?}");
        review.map.percent = true;
        review.refresh_map(&mut log, &table);
        let cell = review.map.cells[&[1, 1]];
        assert!((cell.average - 10.0).abs() < 1e-4, "{cell:?}");
        // The colours reach as far as nine cells in ten, so one wild cell
        // does not leave the rest one colour.
        review.map.cells = (0..20)
            .map(|index| {
                let figure = if index == 19 {
                    183.0
                } else {
                    f64::from(index) - 9.0
                };
                let cell = Spread {
                    readings: 1,
                    average: figure,
                    low: figure,
                    high: figure,
                };
                ([index as u64, 0], cell)
            })
            .collect();
        assert_eq!(review.map.reach(), Some(9.0));
        assert_eq!(review.map.range(), Some((-9.0, 183.0)));
        // A one-axis table takes a channel too.
        let warm = warm_up_table();
        let mut review = Review::default();
        review.guess(&log, &warm);
        review
            .bindings
            .insert(Role::Across, log.find(&["engine", "speed"]));
        review.map.channel = log.find(&["exhaust", "lambda"]);
        review.refresh_map(&mut log, &warm);
        assert_eq!(review.map.problem, "");
        assert_eq!(review.map.cells[&[2, 0]].readings, 10);
    }

    #[test]
    fn a_lean_cell_goes_up_a_rich_cell_goes_down_and_the_rest_stay() {
        let table = table();
        // 2 s lean near 2000 rpm / 100 kPa, 2 s rich near 3000 / 50, 2 s on aim at 1000 / 50.
        let mut log = log(&[
            (2040, 96, 110, 100, 0, 20),
            (2900, 55, 81, 90, 0, 20),
            (1000, 50, 100, 100, 0, 20),
        ]);
        let mut review = Review::default();
        review.guess(&log, &table);
        assert!(
            review
                .bindings
                .values()
                .filter(|bound| bound.is_some())
                .count()
                >= 5
        );
        review.refresh(&mut log, &table);
        assert_eq!(review.outcome.problem, "");

        let lean = review.suggestion(&table, [1, 1, 0]).unwrap();
        assert_eq!(lean.text, "88.0");
        assert!((lean.change_percent - 10.0).abs() < 1e-3);
        let rich = review.suggestion(&table, [2, 0, 0]).unwrap();
        assert_eq!(rich.text, "72.0");
        assert!((rich.change_percent + 10.0).abs() < 1e-3);
        assert_eq!(
            review.suggestion(&table, [0, 0, 0]),
            None,
            "on aim: no change"
        );
        assert_eq!(review.suggestion(&table, [0, 1, 0]), None, "never visited");
        // The first samples in each cell wait for the engine to settle there.
        assert!(lean.samples < 20 && lean.samples >= 15, "{}", lean.samples);
        assert_eq!(review.values(&table, 0, &|_| true).len(), 2);
        assert_eq!(
            review.values(&table, 0, &|site| site == [1, 1, 0]),
            [([1, 1, 0], "88.0".to_owned())]
        );
        // The tuner's own value replaces the suggestion; the tune value removes it.
        review.edits.insert([1, 1], "84.0".into());
        let edited = review.suggestion(&table, [1, 1, 0]).unwrap();
        assert_eq!(edited.text, "84.0");
        assert!((edited.change_percent - 5.0).abs() < 1e-9);
        review.edits.insert([2, 0], "80.0".into());
        assert_eq!(review.suggestion(&table, [2, 0, 0]), None);
        review.edits.insert([0, 1], "70.0".into());
        assert_eq!(review.values(&table, 0, &|_| true).len(), 2);
        assert_eq!(review.shown(&table, [0, 1, 0]).as_deref(), Some("70.0"));
    }

    #[test]
    fn a_lambda_delay_counts_each_reading_against_the_earlier_cell() {
        let table = table();
        // One second in a lean-reading cell, then one in a rich-reading
        // one; but the sensor is half a second behind the engine, so the
        // engine really changed cells half a second before lambda did.
        let mut log = log(&[
            (2040, 96, 110, 100, 0, 15),
            (2900, 55, 110, 90, 0, 5),
            (2900, 55, 81, 90, 0, 15),
        ]);
        let mut review = Review::default();
        review.settings.settle_seconds = 0.0;
        review.guess(&log, &table);
        review.refresh(&mut log, &table);
        // Without a delay the five late readings land in the wrong cell.
        let wrong = review.outcome.cells[&[2, 0]];
        assert_eq!(wrong.samples, 20);
        assert!(wrong.ratio > 0.9, "{wrong:?}");
        // (0.45 s, so no reading sits exactly on the change of cell.)
        review.settings.lambda_delay_seconds = 0.45;
        review.refresh(&mut log, &table);
        let (first, second) = (review.outcome.cells[&[1, 1]], review.outcome.cells[&[2, 0]]);
        assert_eq!(first.samples, 15, "{:?}", review.outcome.cells);
        assert!((first.ratio - 1.1).abs() < 1e-6, "{first:?}");
        assert!((second.ratio - 0.9).abs() < 1e-6, "{second:?}");

        // Going by engine speed: the delay is as set at 2,900 rpm and
        // longer below it.
        review.settings.lambda_delay_seconds = 0.5;
        review.settings.delay_at_rpm = Some(2900.0);
        assert!((review.settings.delay(Some(2900.0)) - 0.5).abs() < 1e-9);
        assert!((review.settings.delay(Some(1450.0)) - 1.0).abs() < 1e-9);
        assert!(
            (review.settings.delay(Some(100.0)) - 2.0).abs() < 1e-9,
            "capped"
        );
        assert!((review.settings.delay(None) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn the_lambda_delay_is_timed_from_fuel_cuts() {
        let table = table();
        // Four cuts. Each time lambda goes lean 0.4 s after the cut starts.
        let mut rows = Vec::new();
        for _ in 0..4 {
            rows.push((3000, 80, 90, 90, 0, 20));
            rows.push((3000, 20, 90, 90, 1, 4));
            rows.push((3000, 20, 200, 90, 1, 10));
        }
        let mut log = log(&rows);
        let mut review = Review::default();
        review.guess(&log, &table);
        review.measure_delay(&mut log);
        let measured = review.measured_delay.unwrap().unwrap();
        assert_eq!(measured.cuts, 4);
        assert!((measured.seconds - 0.4).abs() < 1e-6, "{measured:?}");
        assert_eq!(measured.rpm, Some(3000.0));

        // Too few cuts says so, and not a number.
        let mut short = self::log(&rows[..3]);
        review.guess(&short, &table);
        review.measure_delay(&mut short);
        assert_eq!(review.measured_delay, Some(None));
    }

    #[test]
    fn a_change_that_leaves_a_cell_sticking_out_is_pointed_at() {
        let table = table();
        // One cell reads 10 % lean; every cell around it has no readings.
        let mut log = log(&[(2040, 96, 110, 100, 0, 20), (2900, 55, 90, 90, 0, 6)]);
        let mut review = Review::default();
        review.guess(&log, &table);
        review.refresh(&mut log, &table);
        let rough = review.rough(&table, 0);
        assert_eq!(rough.len(), 1, "{rough:?}");
        let (after, before) = rough[&[1, 1]];
        assert!(
            (after - 10.0).abs() < 0.01 && before.abs() < 1e-9,
            "{after} {before}"
        );
        assert_eq!(
            review.covered(),
            (1, 1),
            "one cell has enough, one has a few"
        );
        // The tuner flattening it clears the mark.
        review.edits.insert([1, 1], "81.0".into());
        assert!(review.rough(&table, 0).is_empty());
    }

    #[test]
    fn any_channel_can_be_laid_over_the_table() {
        let table = table();
        let mut log = log(&[
            (2040, 96, 110, 100, 0, 10),
            (2040, 96, 120, 100, 0, 10),
            (2900, 55, 81, 90, 0, 20),
        ]);
        let mut review = Review::default();
        review.guess(&log, &table);
        assert_eq!(review.map.channel, None, "no knock or timing in this log");
        review.refresh_map(&mut log, &table);
        assert!(
            review.map.problem.contains("Choose"),
            "{}",
            review.map.problem
        );
        review.map.channel = log.find(&["exhaust", "lambda"]);
        review.refresh_map(&mut log, &table);
        assert_eq!(review.map.problem, "");
        assert_eq!(review.map.cells.len(), 2);
        let cell = review.map.cells[&[1, 1]];
        assert_eq!(cell.readings, 20);
        assert!((cell.average - 1.15).abs() < 1e-6, "{cell:?}");
        assert!((cell.low - 1.1).abs() < 1e-6 && (cell.high - 1.2).abs() < 1e-6);
        review.map.statistic = Statistic::Highest;
        let (low, high) = review.map.range().unwrap();
        assert!((low - 0.81).abs() < 1e-6 && (high - 1.2).abs() < 1e-6);
    }

    #[test]
    fn fuel_cut_wild_lambda_and_thin_cells_are_left_out() {
        let table = table();
        let mut log = log(&[
            (2000, 100, 110, 100, 2, 20),
            (3000, 50, 250, 100, 0, 20),
            (1000, 50, 110, 100, 0, 6),
        ]);
        let mut review = Review::default();
        review.guess(&log, &table);
        review.refresh(&mut log, &table);
        assert_eq!(review.outcome.skipped["Fuel was cut"], 20);
        // The second after the cut is left out too, whatever lambda read.
        assert_eq!(review.outcome.skipped["Just after a fuel cut"], 10);
        assert_eq!(
            review.outcome.skipped["Lambda outside the accepted range"],
            10
        );
        review.settings.after_cut_seconds = 0.0;
        review.refresh(&mut log, &table);
        assert!(!review.outcome.skipped.contains_key("Just after a fuel cut"));
        assert_eq!(
            review.outcome.skipped["Lambda outside the accepted range"],
            20
        );
        assert_eq!(
            review.suggestion(&table, [0, 0, 0]),
            None,
            "too few settled samples"
        );
        review.settings.minimum_samples = 2;
        review.refresh(&mut log, &table);
        assert_eq!(review.suggestion(&table, [0, 0, 0]).unwrap().text, "88.0");
        // Without an aim channel the fixed aim is used.
        review.bindings.insert(Role::Aim, None);
        review.settings.fixed_aim = 1.1;
        review.refresh(&mut log, &table);
        assert_eq!(review.suggestion(&table, [0, 0, 0]), None);
    }
}
