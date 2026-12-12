//! What a drive says about three things a tuner sets after the main fuel
//! table: the fuel added when the throttle is opened quickly, starting and
//! idling, and how evenly the cylinders run by their exhaust temperatures.

use crate::logs::LogView;

/// The log is read this often.
const EVERY: f64 = 0.05;

const THROTTLE: [&[&str]; 4] = [
    &["throttle", "pedal"],
    &["accelerator"],
    &["throttle", "position"],
    &["throttle"],
];
const LAMBDA: [&[&str]; 4] = [
    &["exhaust", "lambda", "normalised"],
    &["exhaust", "lambda", "normalized"],
    &["exhaust", "lambda"],
    &["lambda"],
];
const AIM: [&[&str]; 3] = [
    &["fuel", "mixture", "aim"],
    &["lambda", "aim"],
    &["target", "lambda"],
];
const COOLANT: [&[&str]; 2] = [&["coolant", "temperature"], &["coolant", "temp"]];
const ROAD_SPEED: [&[&str]; 3] = [
    &["vehicle", "speed"],
    &["ground", "speed"],
    &["wheel", "speed"],
];

fn pick(log: &LogView, lists: &[&[&str]]) -> Option<usize> {
    lists.iter().find_map(|words| log.find(words))
}

/// A channel read on the common clock: not-a-number where it has nothing.
fn read(log: &mut LogView, index: Option<usize>, count: usize) -> Option<Vec<f32>> {
    let trace = log.ensure(index?)?;
    Some(
        (0..count)
            .map(|sample| {
                trace
                    .value_at(sample as f64 * EVERY)
                    .filter(|value| value.is_finite())
                    .unwrap_or(f32::NAN)
            })
            .collect(),
    )
}

fn count_of(log: &LogView) -> usize {
    (log.duration / EVERY) as usize + 1
}

/// One quick opening of the throttle and what lambda did just after.
#[derive(Debug, Clone, PartialEq)]
pub struct Stab {
    /// When the throttle started to open, in seconds.
    pub at: f64,
    /// The throttle before and after, in its own unit.
    pub throttle: (f32, f32),
    /// Engine speed as it started.
    pub speed: f32,
    /// The furthest lambda went lean and rich in the time after, as
    /// percent, both from nothing up.
    pub lean: f32,
    pub rich: f32,
    /// How long after the start it was at its leanest.
    pub lean_after: f64,
    /// Measured against the ECU's aim. Otherwise against what lambda read
    /// just before the throttle moved.
    pub against_aim: bool,
    /// Fuel was cut just before, so the lean reading is the cut's, not the
    /// throttle's.
    pub from_cut: bool,
}

impl Stab {
    pub fn words(&self, unit: &str) -> String {
        let mut words = format!(
            "{:.0} to {:.0} {unit} at {:.0} rpm: ",
            self.throttle.0,
            self.throttle.1,
            (f64::from(self.speed) / 10.0).round() * 10.0
        );
        words.push_str(&match (self.lean >= 1.0, self.rich >= 1.0) {
            (true, true) => format!(
                "{:.0} % lean after {:.1} s, then {:.0} % rich",
                self.lean, self.lean_after, self.rich
            ),
            (true, false) => format!("{:.0} % lean after {:.1} s", self.lean, self.lean_after),
            (false, true) => format!("{:.0} % rich", self.rich),
            (false, false) => "lambda stayed within 1 %".to_owned(),
        });
        if self.from_cut {
            words.push_str(" (coming off a fuel cut)");
        }
        words
    }
}

/// The throttle has to open this far, within this long, to count. In
/// percent; for a throttle in another unit, this share of the most it
/// reaches.
const STAB_RISE: f32 = 20.0;
const STAB_WITHIN: f64 = 0.5;
/// Lambda this many times its aim before a stab is taken as fuel being cut.
const OVERRUN: f32 = 1.3;
/// Lambda is watched for this long after the throttle stops opening.
const STAB_WATCH: f64 = 1.5;

/// Every quick opening of the throttle with the engine running, and the
/// throttle's unit.
pub fn find_stabs(log: &mut LogView) -> Result<(Vec<Stab>, String), String> {
    let throttle = pick(log, &THROTTLE)
        .ok_or("This log has no throttle or pedal channel, so throttle stabs cannot be found.")?;
    let lambda = pick(log, &LAMBDA)
        .ok_or("This log has no lambda channel, so there is nothing to see after a stab.")?;
    let unit = log.channels[throttle].unit.clone();
    let count = count_of(log);
    let throttles = read(log, Some(throttle), count).unwrap_or_default();
    let lambdas = read(log, Some(lambda), count).unwrap_or_default();
    let (aim, speed, cut) = (
        pick(log, &AIM),
        log.find(&["engine", "speed"]),
        log.find(&["fuel", "cut", "state"]),
    );
    let aims = read(log, aim, count);
    let speeds = read(log, speed, count);
    let cuts = read(log, cut, count);
    let most = throttles.iter().copied().fold(f32::NAN, f32::max);
    let rise = if unit.contains('%') || unit.is_empty() {
        STAB_RISE
    } else {
        most * STAB_RISE / 100.0
    };
    let within = (STAB_WITHIN / EVERY) as usize;
    let watch = (STAB_WATCH / EVERY) as usize;
    let mut stabs = Vec::new();
    let mut sample = 0;
    while sample + within < throttles.len() {
        // A missing reading compares false, so it never starts a stab.
        if throttles[sample + within] - throttles[sample] < rise || throttles[sample].is_nan() {
            sample += 1;
            continue;
        }
        let mut start = sample;
        let mut end = sample + within;
        while start + 1 < end && throttles[start + 1] <= throttles[start] + rise * 0.05 {
            start += 1;
        }
        while end + 1 < throttles.len() && throttles[end + 1] > throttles[end] {
            end += 1;
        }
        let speed = speeds.as_ref().map_or(f32::NAN, |speeds| speeds[start]);
        sample = end + watch;
        // Pressing the pedal with the engine stopped is not a stab.
        if speeds.is_some() && (speed.is_nan() || speed < 300.0) {
            continue;
        }
        let before = start.saturating_sub(within);
        let settled: Vec<f32> = lambdas[before..start]
            .iter()
            .copied()
            .filter(|value| *value > 0.0)
            .collect();
        let baseline = settled.iter().sum::<f32>() / settled.len().max(1) as f32;
        let last = (end + watch).min(lambdas.len() - 1);
        let (mut lean, mut rich, mut lean_at) = (0.0f32, 0.0f32, start);
        let mut seen = false;
        for moment in start..=last {
            let reference = match &aims {
                Some(aims) => aims[moment],
                None => baseline,
            };
            let measured = lambdas[moment];
            if !(measured > 0.0 && reference > 0.0) {
                continue;
            }
            seen = true;
            let error = (measured / reference - 1.0) * 100.0;
            if error > lean {
                (lean, lean_at) = (error, moment);
            }
            rich = rich.max(-error);
        }
        if !seen {
            continue;
        }
        // With no fuel cut channel to go by, lambda already far lean of its
        // aim before the throttle moved says the same thing.
        let lean_before = aims
            .as_ref()
            .is_some_and(|aims| aims[start] > 0.0 && baseline / aims[start] > OVERRUN);
        let from_cut = lean_before
            || cuts.as_ref().is_some_and(|cuts| {
                cuts[start.saturating_sub(2 * within)..=start]
                    .iter()
                    .any(|cut| *cut != 0.0 && cut.is_finite())
            });
        stabs.push(Stab {
            at: start as f64 * EVERY,
            throttle: (throttles[start], throttles[end]),
            speed,
            lean,
            rich,
            lean_after: (lean_at - start) as f64 * EVERY,
            against_aim: aims.is_some(),
            from_cut,
        });
    }
    Ok((stabs, unit))
}

/// One start of the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    /// When it was running by itself, in seconds.
    pub at: f64,
    /// How long the starter turned it first. `None` when the log did not
    /// catch the cranking.
    pub cranking: Option<f64>,
    pub coolant: Option<f32>,
    /// The highest engine speed in the first five seconds.
    pub flare: f32,
    /// Over the first thirty seconds, against the aim: the average error
    /// and the furthest lean and rich, in percent.
    pub lambda: Option<(f32, f32, f32)>,
}

impl Start {
    pub fn words(&self) -> String {
        let mut words = match self.cranking {
            Some(seconds) => format!("Cranked {seconds:.1} s"),
            None => "Cranking not caught".to_owned(),
        };
        if let Some(coolant) = self.coolant {
            words.push_str(&format!(" at {coolant:.0} C coolant"));
        }
        words.push_str(&format!(", flared to {:.0} rpm", self.flare));
        if let Some((average, lean, rich)) = self.lambda {
            let side = if average >= 0.0 { "lean" } else { "rich" };
            words.push_str(&format!(
                ". First 30 s: {:.0} % {side} of the aim on average, as far as {lean:.0} % lean and {rich:.0} % rich",
                average.abs()
            ));
        }
        words
    }
}

/// Idling within one band of coolant temperature.
#[derive(Debug, Clone, PartialEq)]
pub struct IdleBand {
    /// The band's lower edge in the coolant's unit. `None` when the log
    /// has no coolant temperature and all idling is counted as one.
    pub from: Option<f32>,
    pub seconds: f64,
    /// Average engine speed, and how far it wandered either side (one
    /// standard deviation).
    pub speed: f32,
    pub wander: f32,
    /// Average lambda error against the aim, in percent.
    pub lambda: Option<f32>,
}

/// Starts and idling found in a log.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StartIdle {
    pub starts: Vec<Start>,
    pub idle: Vec<IdleBand>,
}

/// Running by itself from this engine speed, held for half a second.
const RUNNING: f32 = 450.0;
/// The starter is turning it above this.
const TURNING: f32 = 20.0;
/// Idling is the throttle shut and engine speed inside this.
const IDLE_SPEEDS: (f32, f32) = (400.0, 1800.0);
/// Shut is this much throttle or less, in percent (or the same share of
/// the most a throttle in another unit reaches).
const SHUT: f32 = 3.0;
/// Width of an idle band, in the coolant's unit.
pub const BAND: f32 = 10.0;
/// Idling is not counted until this long after a start.
const IDLE_AFTER: f64 = 5.0;
/// And not until the throttle has been shut this long, so the revs
/// falling back are not counted as wandering.
const IDLE_SETTLE: f64 = 2.0;
/// Standing still is this much road speed or less.
const STANDING: f32 = 1.0;
/// A band with less idling than this is left out.
const IDLE_LEAST: f64 = 3.0;
/// Lambda this far from its aim is taken as a sensor not yet awake.
const SANE: (f32, f32) = (0.6, 1.5);

pub fn start_and_idle(log: &mut LogView) -> Result<StartIdle, String> {
    let speed = log
        .find(&["engine", "speed"])
        .ok_or("This log has no engine speed channel, so starts and idling cannot be found.")?;
    let count = count_of(log);
    let speeds = read(log, Some(speed), count).unwrap_or_default();
    let throttle = pick(log, &THROTTLE);
    let throttle_unit = throttle.map(|index| log.channels[index].unit.clone());
    let throttles = read(log, throttle, count);
    let (coolant, lambda, aim, road) = (
        pick(log, &COOLANT),
        pick(log, &LAMBDA),
        pick(log, &AIM),
        pick(log, &ROAD_SPEED),
    );
    let coolants = read(log, coolant, count);
    let lambdas = read(log, lambda, count);
    let aims = read(log, aim, count);
    let roads = read(log, road, count);
    let error_at = |moment: usize| -> Option<f32> {
        let ratio = lambdas.as_ref()?[moment] / aims.as_ref()?[moment];
        (ratio > SANE.0 && ratio < SANE.1).then_some((ratio - 1.0) * 100.0)
    };
    let hold = (0.5 / EVERY) as usize;
    let mut found = StartIdle::default();
    // Where the engine was last at rest, and where the starter took hold.
    let mut running = speeds.first().is_some_and(|speed| *speed >= RUNNING);
    let mut cranking_from: Option<usize> = None;
    // A log can open with no readings at all for a while. An engine found
    // running when they begin was not started then: only one that has been
    // seen stopped, or turning on the starter, can be said to start.
    let mut seen_stopped = false;
    let mut started_at: Vec<usize> = Vec::new();
    for moment in 0..speeds.len() {
        let now = speeds[moment];
        if running {
            if now.is_nan() || now < TURNING {
                running = false;
                cranking_from = None;
            }
            continue;
        }
        if now.is_nan() {
            cranking_from = None;
            continue;
        }
        if now <= TURNING {
            seen_stopped = true;
            cranking_from = None;
            continue;
        }
        if now < RUNNING {
            cranking_from.get_or_insert(moment);
            continue;
        }
        let held = speeds[moment..(moment + hold).min(speeds.len())]
            .iter()
            .all(|speed| *speed >= RUNNING);
        if !held {
            cranking_from.get_or_insert(moment);
            continue;
        }
        running = true;
        if !seen_stopped && cranking_from.is_none() {
            continue;
        }
        started_at.push(moment);
        let until = |seconds: f64| (moment + (seconds / EVERY) as usize).min(speeds.len());
        let flare = speeds[moment..until(5.0)]
            .iter()
            .copied()
            .fold(now, f32::max);
        let errors: Vec<f32> = (moment..until(30.0)).filter_map(error_at).collect();
        let lambda = (!errors.is_empty()).then(|| {
            (
                errors.iter().sum::<f32>() / errors.len() as f32,
                errors.iter().copied().fold(0.0, f32::max),
                errors
                    .iter()
                    .map(|error| -error)
                    .fold(0.0, f32::max)
                    .max(0.0)
                    + 0.0,
            )
        });
        found.starts.push(Start {
            at: moment as f64 * EVERY,
            cranking: cranking_from
                .take()
                .map(|from| (moment - from) as f64 * EVERY),
            coolant: coolants
                .as_ref()
                .map(|coolants| coolants[moment])
                .filter(|coolant| coolant.is_finite()),
            flare,
            lambda,
        });
    }
    // Idling, band by band.
    let shut = match (&throttles, throttle_unit.as_deref()) {
        (Some(_), Some(unit)) if unit.contains('%') || unit.is_empty() => SHUT,
        (Some(throttles), _) => throttles.iter().copied().fold(f32::NAN, f32::max) * SHUT / 100.0,
        (None, _) => 0.0,
    };
    let wait = (IDLE_AFTER / EVERY) as usize;
    #[derive(Default)]
    struct Sum {
        count: usize,
        speed: f64,
        squares: f64,
        error: f64,
        errors: usize,
    }
    let mut bands: std::collections::BTreeMap<Option<i32>, Sum> = Default::default();
    let settle = (IDLE_SETTLE / EVERY) as usize;
    let mut shut_for = 0usize;
    for moment in 0..speeds.len() {
        let now = speeds[moment];
        let closed = throttles
            .as_ref()
            .is_none_or(|throttles| throttles[moment] <= shut);
        shut_for = if closed { shut_for + 1 } else { 0 };
        let idling = now >= IDLE_SPEEDS.0
            && now <= IDLE_SPEEDS.1
            && shut_for > settle
            && roads
                .as_ref()
                .is_none_or(|roads| roads[moment].is_nan() || roads[moment] <= STANDING)
            && !started_at
                .iter()
                .any(|start| moment >= *start && moment < start + wait);
        if !idling {
            continue;
        }
        let band = match &coolants {
            Some(coolants) if coolants[moment].is_finite() => {
                Some((coolants[moment] / BAND).floor() as i32)
            }
            Some(_) => continue,
            None => None,
        };
        let sum = bands.entry(band).or_default();
        sum.count += 1;
        sum.speed += f64::from(now);
        sum.squares += f64::from(now) * f64::from(now);
        if let Some(error) = error_at(moment) {
            sum.error += f64::from(error);
            sum.errors += 1;
        }
    }
    found.idle = bands
        .into_iter()
        .filter(|(_, sum)| sum.count as f64 * EVERY >= IDLE_LEAST)
        .map(|(band, sum)| {
            let mean = sum.speed / sum.count as f64;
            IdleBand {
                from: band.map(|band| band as f32 * BAND),
                seconds: sum.count as f64 * EVERY,
                speed: mean as f32,
                wander: (sum.squares / sum.count as f64 - mean * mean)
                    .max(0.0)
                    .sqrt() as f32,
                lambda: (sum.errors > 0).then(|| (sum.error / sum.errors as f64) as f32),
            }
        })
        .collect();
    Ok(found)
}

/// One cylinder's exhaust temperature over a stretch, and the fuel trim
/// that would pull it toward the rest.
#[derive(Debug, Clone, PartialEq)]
pub struct Cylinder {
    pub label: String,
    pub average: f32,
    /// Hotter than the average of all of them by this much (colder below
    /// nothing).
    pub from_mean: f32,
    /// Percent of fuel: more for a hot cylinder, less for a cold one.
    pub trim: f32,
}

/// The cylinders side by side over the time that was shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Balance {
    pub title: String,
    pub unit: String,
    pub window: (f64, f64),
    pub cylinders: Vec<Cylinder>,
}

/// Degrees of exhaust temperature taken as worth one percent of fuel,
/// until the tuner sets his own. A round number chosen in a chat.
pub const DEGREES_PER_PERCENT: f32 = 20.0;
/// No trim bigger than this is suggested.
pub const MOST_TRIM: f32 = 5.0;

/// Each cylinder's exhaust temperature over a stretch, and a trim for
/// each. It takes a hotter cylinder as a leaner one, which holds on the
/// rich side of peak temperature: under load, not at a lean cruise.
pub fn balance(
    log: &mut LogView,
    window: (f64, f64),
    degrees_per_percent: f32,
) -> Result<Balance, String> {
    let family = crate::logtools::families(log)
        .into_iter()
        .find(|family| {
            // Not the lambda sensors' own temperatures, which are named
            // much the same.
            let title = family.title.to_lowercase();
            ((title.contains("exhaust") && title.contains("temp")) || title.contains("egt"))
                && !title.contains("lambda")
                && !title.contains("sensor")
        })
        .ok_or("This log has no exhaust temperatures that differ only in a number (one per cylinder), so there is nothing to balance.")?;
    let bars = crate::logtools::bars(log, &family, window);
    // A sensor that reads the same all through the stretch is not fitted,
    // or not connected.
    let bars: Vec<_> = bars.into_iter().filter(|bar| bar.high > bar.low).collect();
    if bars.len() < 2 {
        return Err(format!(
            "Fewer than two of the {} channels change in the time shown, so they look not fitted and there is nothing to balance.",
            family.title
        ));
    }
    let mean = bars.iter().map(|bar| bar.average).sum::<f32>() / bars.len() as f32;
    let per = degrees_per_percent.max(1.0);
    Ok(Balance {
        title: family.title,
        unit: family.unit,
        window,
        cylinders: bars
            .into_iter()
            .map(|bar| {
                let from_mean = bar.average - mean;
                Cylinder {
                    label: bar.label,
                    average: bar.average,
                    from_mean,
                    trim: (from_mean / per).clamp(-MOST_TRIM, MOST_TRIM),
                }
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up drive at 20 Hz: (seconds, engine speed, throttle, lambda,
    /// coolant) held from each moment to the next.
    fn drive(steps: &[(f64, f32, f32, f32, f32)], length: f64) -> LogView {
        let count = (length / EVERY) as usize;
        let mut columns: [Vec<f32>; 4] = Default::default();
        for sample in 0..count {
            let seconds = sample as f64 * EVERY;
            let step = steps
                .iter()
                .rev()
                .find(|step| step.0 <= seconds)
                .unwrap_or(&steps[0]);
            for (column, value) in columns.iter_mut().zip([step.1, step.2, step.3, step.4]) {
                column.push(value);
            }
        }
        let [speed, throttle, lambda, coolant] = columns;
        let aim = vec![1.0; count];
        LogView::of_readings(
            "made-up",
            EVERY,
            vec![
                ("Engine Speed", "rpm", speed),
                ("Throttle Position", "%", throttle),
                ("Exhaust Lambda", "LA", lambda),
                ("Fuel Mixture Aim", "LA", aim),
                ("Coolant Temperature", "C", coolant),
            ],
        )
    }

    #[test]
    fn a_quick_throttle_opening_is_found_with_how_far_lambda_swung() {
        // Steady, then the throttle goes from 10 to 70 % at 5 s; lambda
        // goes 12 % lean 0.3 s later, then 4 % rich. A slow opening at
        // 12 s is not a stab, nor is the pedal pressed with the engine off.
        let mut steps = vec![
            (0.0, 2000.0, 10.0, 1.0, 85.0),
            (5.0, 2000.0, 70.0, 1.0, 85.0),
            (5.3, 2200.0, 70.0, 1.12, 85.0),
            (5.6, 2400.0, 70.0, 0.96, 85.0),
            (6.0, 2600.0, 70.0, 1.0, 85.0),
            (9.0, 2000.0, 10.0, 1.0, 85.0),
        ];
        for step in 0..40 {
            steps.push((
                12.0 + f64::from(step) * 0.2,
                2000.0,
                10.0 + step as f32,
                1.0,
                85.0,
            ));
        }
        steps.push((22.0, 0.0, 0.0, 1.0, 85.0));
        steps.push((24.0, 0.0, 80.0, 1.0, 85.0));
        let mut log = drive(&steps, 26.0);
        let (stabs, unit) = find_stabs(&mut log).unwrap();
        assert_eq!(unit, "%");
        assert_eq!(stabs.len(), 1, "{stabs:?}");
        let stab = &stabs[0];
        assert!((stab.at - 4.95).abs() < 0.11, "{stab:?}");
        assert_eq!(stab.throttle, (10.0, 70.0));
        assert!((stab.lean - 12.0).abs() < 0.01 && (stab.rich - 4.0).abs() < 0.01);
        assert!((stab.lean_after - 0.3).abs() < 0.11);
        assert!(stab.against_aim && !stab.from_cut);
        assert!(stab.words("%").contains("12 % lean"), "{}", stab.words("%"));
    }

    #[test]
    fn a_start_is_timed_and_idling_is_summed_by_coolant_temperature() {
        // At rest, cranked at 200 rpm for 1.5 s from 2 s, fires and flares
        // to 1,500, then idles at 1,100 rpm cold and 800 rpm warm, 8 %
        // rich cold. A drive in between is not idling.
        let mut log = drive(
            &[
                (0.0, 0.0, 0.0, 1.0, 22.0),
                (2.0, 200.0, 0.0, 1.0, 22.0),
                (3.5, 1500.0, 0.0, 0.92, 22.0),
                (4.5, 1100.0, 0.0, 0.92, 25.0),
                (40.0, 3000.0, 40.0, 1.0, 60.0),
                (60.0, 800.0, 0.0, 1.0, 85.0),
            ],
            80.0,
        );
        let found = start_and_idle(&mut log).unwrap();
        assert_eq!(found.starts.len(), 1);
        let start = &found.starts[0];
        assert!((start.at - 3.5).abs() < 0.06, "{start:?}");
        assert!((start.cranking.unwrap() - 1.5).abs() < 0.06);
        assert_eq!(start.coolant, Some(22.0));
        assert_eq!(start.flare, 1500.0);
        let (average, lean, rich) = start.lambda.unwrap();
        assert!((average + 8.0).abs() < 0.01 && lean == 0.0 && (rich - 8.0).abs() < 0.01);
        assert_eq!(found.idle.len(), 2, "{:?}", found.idle);
        let (cold, warm) = (&found.idle[0], &found.idle[1]);
        assert_eq!((cold.from, warm.from), (Some(20.0), Some(80.0)));
        assert!((cold.speed - 1100.0).abs() < 1.0 && cold.wander < 1.0);
        assert!((cold.lambda.unwrap() + 8.0).abs() < 0.01);
        assert!((warm.speed - 800.0).abs() < 1.0 && (warm.seconds - 18.0).abs() < 0.1);
        assert!(start.words().starts_with("Cranked 1.5 s at 22 C coolant"));
        // A recording that has no readings at first and then finds the
        // engine running holds no start.
        let mut late = drive(
            &[
                (0.0, f32::NAN, 0.0, 1.0, 84.0),
                (20.0, 2500.0, 30.0, 1.0, 84.0),
            ],
            25.0,
        );
        assert!(start_and_idle(&mut late).unwrap().starts.is_empty());
    }

    #[test]
    fn a_hot_cylinder_is_given_fuel_and_a_cold_one_has_it_taken() {
        // Each wobbles a degree either side, as a fitted sensor does.
        let flat = |value: f32| -> Vec<f32> {
            (0..200)
                .map(|sample| value + [1.0, -1.0][sample % 2])
                .collect()
        };
        let mut log = LogView::of_readings(
            "made-up",
            EVERY,
            vec![
                ("Exhaust Temperature Cylinder 1", "C", flat(700.0)),
                ("Exhaust Temperature Cylinder 2", "C", flat(740.0)),
                ("Exhaust Temperature Cylinder 3", "C", flat(660.0)),
                ("Exhaust Temperature Cylinder 4", "C", flat(900.0)),
            ],
        );
        let found = balance(&mut log, (0.0, 10.0), 20.0).unwrap();
        let trims: Vec<f32> = found
            .cylinders
            .iter()
            .map(|cylinder| cylinder.trim)
            .collect();
        // The average is 750: 50 under, 10 under, 90 under, 150 over.
        assert_eq!(trims, [-2.5, -0.5, -4.5, 5.0], "the last is held to 5 %");
        assert_eq!(found.cylinders[3].from_mean, 150.0);
        let mut bare =
            LogView::of_readings("bare", EVERY, vec![("Engine Speed", "rpm", flat(1.0))]);
        assert!(balance(&mut bare, (0.0, 10.0), 20.0).is_err());
        // The lambda sensors' own temperatures are not exhaust temperatures.
        let mut sensors = LogView::of_readings(
            "sensors",
            EVERY,
            vec![
                (
                    "Exhaust Lambda Cylinder 1 Internal Temperature",
                    "C",
                    flat(700.0),
                ),
                (
                    "Exhaust Lambda Cylinder 2 Internal Temperature",
                    "C",
                    flat(740.0),
                ),
            ],
        );
        let problem = balance(&mut sensors, (0.0, 10.0), 20.0).unwrap_err();
        assert!(problem.contains("no exhaust temperatures"), "{problem}");
        // Sensors that never move are not fitted: nothing is suggested.
        let stuck = vec![6553.5; 200];
        let mut unfitted = LogView::of_readings(
            "unfitted",
            EVERY,
            vec![
                ("Exhaust Temperature Bank 1", "C", stuck.clone()),
                ("Exhaust Temperature Bank 2", "C", stuck),
            ],
        );
        let problem = balance(&mut unfitted, (0.0, 10.0), 20.0).unwrap_err();
        assert!(problem.contains("not fitted"), "{problem}");
    }
}
