//! Things the Logs screen works out from a log: its pulls, a rough power
//! estimate, the same reading in several places side by side, and a
//! stretch saved as a spreadsheet. Saved graph layouts live here too.

use std::path::Path;

use crate::logs::{LogView, climbs};

/// One full-throttle climb through the engine's speed.
#[derive(Debug, Clone, PartialEq)]
pub struct Pull {
    /// When it starts and tops out, in seconds.
    pub from: f64,
    pub to: f64,
    /// Engine speed at the start and at the top.
    pub speed: (f32, f32),
    /// The highest pressure reached, with its channel's name and unit.
    pub peak: Option<(String, f32, String)>,
    /// The gear it was in, when the log says.
    pub gear: Option<i32>,
    /// Whether a throttle channel showed it was wide open. Without one a
    /// pull is only a long, quick climb.
    pub wide_open: bool,
}

impl Pull {
    pub fn seconds(&self) -> f64 {
        self.to - self.from
    }

    /// One line for the list.
    pub fn words(&self) -> String {
        let round = |speed: f32| (f64::from(speed) / 10.0).round() * 10.0;
        let mut words = format!(
            "{} to {} rpm in {:.1} s",
            round(self.speed.0),
            round(self.speed.1),
            self.seconds()
        );
        if let Some((name, value, unit)) = &self.peak {
            words.push_str(&format!(", {name} up to {value:.0} {unit}"));
        }
        if let Some(gear) = self.gear {
            words.push_str(&format!(", gear {gear}"));
        }
        words
    }
}

/// The log is read this often when looking for pulls.
const PULL_EVERY: f64 = 0.05;
/// A pull gains at least this much engine speed, and lasts this long.
const PULL_GAIN: f32 = 1000.0;
const PULL_SECONDS: f64 = 1.0;
/// With no throttle channel a pull has to gain this much, this quickly.
const BLIND_GAIN: f32 = 2000.0;
const BLIND_RATE: f32 = 250.0;
/// A throttle in percent counts as wide open from here up. One in any
/// other unit does at this share of the most it reaches in the log.
const WIDE_PERCENT: f32 = 85.0;
const WIDE_SHARE: f32 = 0.85;
/// A lift this short does not end a pull.
const LIFT_SECONDS: f64 = 0.3;

/// Every pull in the log: stretches with the throttle wide open where
/// engine speed climbs, split at each gear change. Without a throttle
/// channel, every long quick climb.
pub fn find_pulls(log: &mut LogView) -> Result<Vec<Pull>, String> {
    let speed = log
        .find(&["engine", "speed"])
        .ok_or("This log has no engine speed channel, so pulls cannot be found.")?;
    // What the driver asked for comes first: with a throttle the ECU
    // moves, the blade can be short of wide open with the pedal flat.
    let throttle = [
        &["throttle", "pedal"][..],
        &["accelerator"],
        &["throttle", "position"],
        &["throttle"],
    ]
    .iter()
    .find_map(|words| log.find(words));
    let pressure = [
        &["boost", "pressure"][..],
        &["inlet", "manifold", "pressure"],
        &["manifold", "pressure"],
    ]
    .iter()
    .find_map(|words| log.find(words));
    let gear = log
        .channels
        .iter()
        .position(|channel| channel.name.eq_ignore_ascii_case("gear"));
    for index in [Some(speed), throttle, pressure, gear]
        .into_iter()
        .flatten()
    {
        log.ensure(index);
    }
    let count = (log.duration / PULL_EVERY) as usize + 1;
    let read = |index: Option<usize>| -> Vec<f32> {
        let trace = index.and_then(|index| log.trace_of(index));
        (0..count)
            .map(|sample| {
                trace
                    .and_then(|trace| trace.value_at(sample as f64 * PULL_EVERY))
                    .filter(|value| value.is_finite())
                    .unwrap_or(f32::NAN)
            })
            .collect()
    };
    let speeds = read(Some(speed));
    let throttles = read(throttle);
    let most = throttles.iter().copied().fold(f32::NAN, f32::max);
    let wide = throttle.is_some();
    let open_from = match throttle.map(|index| log.channels[index].unit.as_str()) {
        Some(unit) if unit.contains('%') || unit.is_empty() => WIDE_PERCENT,
        _ => most * WIDE_SHARE,
    };
    // Stretches to look for climbs in: with the throttle open, or all of it.
    let mut stretches: Vec<(usize, usize)> = Vec::new();
    if wide {
        let lift = (LIFT_SECONDS / PULL_EVERY) as usize;
        let mut open: Option<(usize, usize)> = None;
        for (sample, value) in throttles.iter().enumerate() {
            if *value >= open_from {
                open = Some((open.map_or(sample, |(from, _)| from), sample));
            } else if let Some((from, last)) = open
                && sample - last > lift
            {
                stretches.push((from, last));
                open = None;
            }
        }
        stretches.extend(open);
    } else {
        stretches.push((0, count.saturating_sub(1)));
    }
    let pressures = read(pressure);
    let gears = read(gear);
    let mut pulls = Vec::new();
    for (from, to) in stretches {
        // A reading that is missing cannot be part of a climb.
        let window: Vec<f32> = speeds[from..=to]
            .iter()
            .map(|speed| if speed.is_nan() { 0.0 } else { *speed })
            .collect();
        for (low, high) in climbs(&window) {
            let (low, high) = (from + low, from + high);
            let gain = speeds[high] - speeds[low];
            let seconds = (high - low) as f64 * PULL_EVERY;
            let enough = if wide {
                gain >= PULL_GAIN && seconds >= PULL_SECONDS
            } else {
                gain >= BLIND_GAIN && seconds >= PULL_SECONDS && gain / seconds as f32 >= BLIND_RATE
            };
            if !enough {
                continue;
            }
            let peak = pressure.and_then(|index| {
                let highest = pressures[low..=high]
                    .iter()
                    .copied()
                    .filter(|value| value.is_finite())
                    .reduce(f32::max)?;
                let channel = &log.channels[index];
                Some((channel.name.clone(), highest, channel.unit.clone()))
            });
            let gear = Some(gears[(low + high) / 2])
                .filter(|gear| gear.is_finite() && *gear >= 1.0 && gear.fract() == 0.0)
                .map(|gear| gear as i32);
            pulls.push(Pull {
                from: low as f64 * PULL_EVERY,
                to: high as f64 * PULL_EVERY,
                speed: (speeds[low], speeds[high]),
                peak,
                gear,
                wide_open: wide,
            });
        }
    }
    Ok(pulls)
}

/// A named set of graphs: which channels, top to bottom, and how tall.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub name: String,
    pub channels: Vec<(String, f32)>,
}

impl Layout {
    /// What a log is showing now.
    pub fn of(log: &LogView, name: &str) -> Self {
        Self {
            name: name.trim().to_owned(),
            channels: log
                .shown
                .iter()
                .map(|index| (log.channels[*index].name.clone(), log.height(*index)))
                .collect(),
        }
    }

    /// Show these graphs in a log, in order. Returns the names of the
    /// channels the log does not have.
    pub fn apply(&self, log: &mut LogView) -> Vec<String> {
        let names: Vec<String> = log.channels.iter().map(|c| c.name.clone()).collect();
        for index in log.shown.clone() {
            log.toggle(index);
        }
        let mut missing = Vec::new();
        for (name, height) in &self.channels {
            match crate::watch::channel_named(&names, name) {
                Some(index) => {
                    if !log.is_shown(index) {
                        log.toggle(index);
                    }
                    log.resize(index, *height);
                }
                None => missing.push(name.clone()),
            }
        }
        missing
    }
}

/// One layout to a line: its name, then each channel as `height:name`,
/// with tabs between.
pub fn save_layouts(file: &Path, layouts: &[Layout]) -> std::io::Result<()> {
    let clean = |text: &str| text.replace(['\t', '\n', '\r'], " ");
    let text: String = layouts
        .iter()
        .map(|layout| {
            let channels: String = layout
                .channels
                .iter()
                .map(|(name, height)| format!("\t{height:.0}:{}", clean(name)))
                .collect();
            format!("{}{channels}\n", clean(&layout.name))
        })
        .collect();
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(file, text)
}

pub fn load_layouts(file: &Path) -> Vec<Layout> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let name = parts.next()?.trim();
            let channels: Vec<(String, f32)> = parts
                .filter_map(|part| {
                    let (height, name) = part.split_once(':')?;
                    Some((name.to_owned(), height.trim().parse().ok()?))
                })
                .collect();
            (!name.is_empty()).then(|| Layout {
                name: name.to_owned(),
                channels,
            })
        })
        .collect()
}

/// Where the car's speed comes from for the power estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpeedFrom {
    /// The log's own vehicle speed channel.
    Channel,
    /// Engine speed, at this many km/h for each 1,000 rpm in the gear used.
    PerThousand(f64),
}

/// What the power estimate needs to know about the car.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PowerSettings {
    /// With the driver and fuel, in kilograms.
    pub mass: f64,
    /// Drag coefficient times frontal area, in square metres. Nought
    /// leaves the air out.
    pub drag_area: f64,
    /// Rolling resistance as a share of the car's weight.
    pub rolling: f64,
    pub speed_from: SpeedFrom,
}

impl Default for PowerSettings {
    fn default() -> Self {
        Self {
            mass: 1500.0,
            drag_area: 0.7,
            rolling: 0.015,
            speed_from: SpeedFrom::Channel,
        }
    }
}

impl PowerSettings {
    /// One line: mass, drag area, rolling share, and the km/h for each
    /// 1,000 rpm (nought to use the speed channel).
    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        let per_thousand = match self.speed_from {
            SpeedFrom::Channel => 0.0,
            SpeedFrom::PerThousand(speed) => speed,
        };
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(
            file,
            format!(
                "{}\t{}\t{}\t{per_thousand}\n",
                self.mass, self.drag_area, self.rolling
            ),
        )
    }

    pub fn load(file: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(file).ok()?;
        let mut parts = text.trim().split('\t').map(|part| part.parse::<f64>().ok());
        let (mass, drag_area, rolling, per_thousand) = (
            parts.next()??,
            parts.next()??,
            parts.next()??,
            parts.next()??,
        );
        Some(Self {
            mass,
            drag_area,
            rolling,
            speed_from: if per_thousand > 0.0 {
                SpeedFrom::PerThousand(per_thousand)
            } else {
                SpeedFrom::Channel
            },
        })
    }
}

pub const POWER_NAME: &str = "Estimated Wheel Power";
pub const TORQUE_NAME: &str = "Estimated Torque";
/// The estimate is worked out this often.
const POWER_EVERY: f64 = 0.05;
/// How far either side of a moment the gain in speed is measured over.
const SLOPE_SECONDS: f64 = 0.3;
const AIR_DENSITY: f64 = 1.2;
const GRAVITY: f64 = 9.806_65;

/// Metres a second for one of a speed channel's units.
fn metres_per_second(unit: &str) -> Option<f64> {
    match unit.trim().to_lowercase().replace(' ', "").as_str() {
        "km/h" | "kph" | "kmh" => Some(1.0 / 3.6),
        "mph" => Some(0.447_04),
        "m/s" => Some(1.0),
        _ => None,
    }
}

/// Power at the wheels from how fast the car gains speed, with drag and
/// rolling resistance added back, in kilowatts at each `POWER_EVERY`.
/// A moment without a speed either side of it has no figure.
pub fn wheel_power(speeds: &[f32], settings: &PowerSettings) -> Vec<f32> {
    let reach = (SLOPE_SECONDS / POWER_EVERY).round() as usize;
    (0..speeds.len())
        .map(|at| {
            let (from, to) = (at.saturating_sub(reach), (at + reach).min(speeds.len() - 1));
            let window = &speeds[from..=to];
            let speed = f64::from(speeds[at]);
            if to - from < 2 || window.iter().any(|speed| !speed.is_finite()) {
                return f32::NAN;
            }
            // The slope of the straight line through the window: steadier
            // than one reading less another when the speed comes in steps.
            let count = window.len() as f64;
            let middle = (count - 1.0) / 2.0;
            let mean = window.iter().map(|speed| f64::from(*speed)).sum::<f64>() / count;
            let (mut over, mut under) = (0.0, 0.0);
            for (place, value) in window.iter().enumerate() {
                let along = place as f64 - middle;
                over += along * (f64::from(*value) - mean);
                under += along * along;
            }
            let gaining = over / under / POWER_EVERY;
            let rolling = if speed > 1.0 {
                settings.rolling * settings.mass * GRAVITY
            } else {
                0.0
            };
            let force = settings.mass * gaining
                + 0.5 * AIR_DENSITY * settings.drag_area * speed * speed
                + rolling;
            (force * speed / 1000.0) as f32
        })
        .collect()
}

/// Add the estimated power and torque to a log as two channels, or work
/// them out again with new settings. Returns the two channels' places.
pub fn add_power_estimate(
    log: &mut LogView,
    settings: &PowerSettings,
) -> Result<(usize, usize), String> {
    if settings.mass.is_nan() || settings.mass <= 0.0 {
        return Err("Enter the car's mass first.".to_owned());
    }
    let engine = log.find(&["engine", "speed"]);
    let (source, scale) = match settings.speed_from {
        SpeedFrom::Channel => {
            let index = log
                .find(&["vehicle", "speed"])
                .or_else(|| log.find(&["ground", "speed"]))
                .ok_or(
                    "This log has no vehicle speed channel. Choose \"From engine speed\" and give the km/h for each 1,000 rpm in the gear you pulled in.",
                )?;
            let unit = log.channels[index].unit.clone();
            let scale = metres_per_second(&unit).ok_or_else(|| {
                format!(
                    "{} is in \"{unit}\", which is not a speed unit this knows. Choose \"From engine speed\" instead.",
                    log.channels[index].name
                )
            })?;
            (index, scale)
        }
        SpeedFrom::PerThousand(per_thousand) => {
            if per_thousand.is_nan() || per_thousand <= 0.0 {
                return Err("Enter the km/h for each 1,000 rpm in the gear used.".to_owned());
            }
            let index = engine.ok_or("This log has no engine speed channel.")?;
            (index, per_thousand / 1000.0 / 3.6)
        }
    };
    for index in [Some(source), engine].into_iter().flatten() {
        log.ensure(index);
    }
    let count = (log.duration / POWER_EVERY) as usize + 1;
    let read = |index: usize, scale: f64| -> Vec<f32> {
        let trace = log.trace_of(index);
        (0..count)
            .map(|sample| {
                trace
                    .and_then(|trace| trace.value_at(sample as f64 * POWER_EVERY))
                    .filter(|value| value.is_finite())
                    .map_or(f32::NAN, |value| (f64::from(value) * scale) as f32)
            })
            .collect()
    };
    let power = wheel_power(&read(source, scale), settings);
    // Torque at the engine for that power: what it makes less what the
    // driveline loses on the way to the wheels.
    let torque: Vec<f32> = match engine {
        Some(engine) => read(engine, 1.0)
            .iter()
            .zip(&power)
            .map(|(speed, power)| {
                if *speed >= 500.0 {
                    power * 1000.0 / (speed * std::f32::consts::TAU / 60.0)
                } else {
                    f32::NAN
                }
            })
            .collect(),
        None => vec![f32::NAN; power.len()],
    };
    Ok((
        log.set_worked_out(POWER_NAME, "kW", power, POWER_EVERY),
        log.set_worked_out(TORQUE_NAME, "Nm", torque, POWER_EVERY),
    ))
}

/// Channels that are the same thing in several places: each cylinder's
/// knock level, each bank's lambda.
#[derive(Debug, Clone, PartialEq)]
pub struct Family {
    /// What they share, such as "Ignition Cylinder Knock Level".
    pub title: String,
    pub unit: String,
    /// Each member's own number and its channel, lowest number first.
    pub members: Vec<(String, usize)>,
}

/// The figure a bar stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Figure {
    #[default]
    Average,
    Highest,
    Lowest,
}

impl Figure {
    pub const ALL: [Self; 3] = [Self::Average, Self::Highest, Self::Lowest];

    pub fn label(self) -> &'static str {
        match self {
            Self::Average => "Average",
            Self::Highest => "Highest",
            Self::Lowest => "Lowest",
        }
    }
}

/// The side-by-side view's choices.
#[derive(Debug, Clone, Default)]
pub struct SideBySide {
    pub open: bool,
    /// The chosen family, by its title.
    pub family: Option<String>,
    pub figure: Figure,
}

/// One member's readings over a stretch of time.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub label: String,
    pub channel: usize,
    pub average: f32,
    pub low: f32,
    pub high: f32,
}

impl Bar {
    pub fn figure(&self, figure: Figure) -> f32 {
        match figure {
            Figure::Average => self.average,
            Figure::Highest => self.high,
            Figure::Lowest => self.low,
        }
    }
}

/// Every set of two or more channels whose names differ only in a number,
/// those counted by cylinder first.
pub fn families(log: &LogView) -> Vec<Family> {
    let mut sets: std::collections::BTreeMap<String, Vec<(u32, usize)>> = Default::default();
    for (index, channel) in log.channels.iter().enumerate() {
        // The first number in the name is the member's own.
        let Some(start) = channel.name.find(|c: char| c.is_ascii_digit()) else {
            continue;
        };
        let digits: String = channel.name[start..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let Ok(number) = digits.parse::<u32>() else {
            continue;
        };
        let rest = &channel.name[start + digits.len()..];
        let shared = format!("{}{}", &channel.name[..start], rest.trim_start());
        let shared = shared.split_whitespace().collect::<Vec<_>>().join(" ");
        sets.entry(format!("{shared}\t{}", channel.unit))
            .or_default()
            .push((number, index));
    }
    let mut found: Vec<Family> = sets
        .into_iter()
        .filter(|(_, members)| members.len() >= 2)
        .map(|(key, mut members)| {
            members.sort();
            let (title, unit) = key.split_once('\t').unwrap_or((&key, ""));
            Family {
                title: title.to_owned(),
                unit: unit.to_owned(),
                members: members
                    .into_iter()
                    .map(|(number, index)| (number.to_string(), index))
                    .collect(),
            }
        })
        .collect();
    let by_cylinder = |family: &Family| family.title.to_lowercase().contains("cyl");
    found.sort_by_key(|family| (!by_cylinder(family), family.title.to_lowercase()));
    found
}

/// Each member of a family over a stretch of time. A member that never
/// changes anywhere in the log is taken as not fitted and left out, unless
/// that would leave none.
pub fn bars(log: &mut LogView, family: &Family, window: (f64, f64)) -> Vec<Bar> {
    let mut all = Vec::new();
    let mut fitted = Vec::new();
    for (label, index) in &family.members {
        let Some(trace) = log.ensure(*index) else {
            continue;
        };
        let changes = trace.high > trace.low;
        let (from, to) = (
            (window.0 / trace.step()).max(0.0) as usize,
            ((window.1 / trace.step()).ceil() as usize).min(trace.len()),
        );
        let (mut sum, mut count) = (0.0f64, 0usize);
        let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
        for value in (from..to).filter_map(|sample| trace.sample(sample)) {
            if !value.is_finite() {
                continue;
            }
            sum += f64::from(value);
            count += 1;
            low = low.min(value);
            high = high.max(value);
        }
        if count == 0 {
            continue;
        }
        let bar = Bar {
            label: label.clone(),
            channel: *index,
            average: (sum / count as f64) as f32,
            low,
            high,
        };
        if changes {
            fitted.push(bar.clone());
        }
        all.push(bar);
    }
    if fitted.is_empty() { all } else { fitted }
}

/// Most rows a saved stretch holds.
const CSV_ROWS: usize = 200_000;

/// A stretch of some channels as a spreadsheet: time down the side on the
/// finest clock among them, one channel to a column, a blank where a
/// channel has no reading. Returns the text and how many rows it holds.
pub fn stretch_csv(log: &mut LogView, channels: &[usize], window: (f64, f64)) -> (String, usize) {
    for index in channels {
        log.ensure(*index);
    }
    let traces: Vec<(usize, &crate::logs::Trace)> = channels
        .iter()
        .filter_map(|index| Some((*index, log.trace_of(*index)?)))
        .collect();
    let (from, to) = window;
    let finest = traces
        .iter()
        .map(|(_, trace)| trace.step())
        .fold(f64::INFINITY, f64::min);
    let step = if finest.is_finite() { finest } else { 0.1 }
        .max((to - from) / CSV_ROWS as f64)
        .max(1e-4);
    let quoted = |text: &str| {
        if text.contains([',', '"', '\n']) {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text.to_owned()
        }
    };
    let mut text = String::from("Time [s]");
    for (index, _) in &traces {
        let channel = &log.channels[*index];
        let heading = if channel.unit.is_empty() {
            channel.name.clone()
        } else {
            format!("{} [{}]", channel.name, channel.unit)
        };
        text.push(',');
        text.push_str(&quoted(&heading));
    }
    text.push_str("\r\n");
    let rows = ((to - from) / step).floor() as usize + 1;
    for row in 0..rows {
        let seconds = from + row as f64 * step;
        text.push_str(&format!("{seconds:.3}"));
        for (_, trace) in &traces {
            text.push(',');
            if let Some(value) = trace.value_at(seconds).filter(|value| value.is_finite()) {
                text.push_str(&value.to_string());
            }
        }
        text.push_str("\r\n");
    }
    (text, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Readings every 0.05 s from a rule for each moment.
    fn every(seconds: f64, rule: &dyn Fn(f64) -> f32) -> Vec<f32> {
        (0..(seconds / 0.05).round() as usize)
            .map(|sample| rule(sample as f64 * 0.05))
            .collect()
    }

    /// Two pulls back to back with a gear change between, then a short
    /// stab of throttle that goes nowhere.
    fn driven() -> LogView {
        let speed = |t: f64| -> f32 {
            match t {
                t if t < 2.0 => 2000.0,
                t if t < 5.0 => 2000.0 + (t - 2.0) as f32 * 1333.0,
                t if t < 8.0 => 4000.0 + (t - 5.0) as f32 * 833.0,
                t if t < 12.0 => 2500.0,
                t if t < 12.5 => 2500.0 + (t - 12.0) as f32 * 600.0,
                _ => 2000.0,
            }
        };
        let throttle = |t: f64| -> f32 {
            if (2.0..8.0).contains(&t) || (12.0..12.5).contains(&t) {
                98.0
            } else {
                5.0
            }
        };
        LogView::of_readings(
            "drive.log",
            0.05,
            vec![
                ("Engine Speed", "rpm", every(15.0, &speed)),
                ("Throttle Position", "%", every(15.0, &throttle)),
                (
                    "Inlet Manifold Pressure",
                    "kPa",
                    every(15.0, &|t| {
                        if (2.0..8.0).contains(&t) {
                            180.0 + t as f32
                        } else {
                            40.0
                        }
                    }),
                ),
                (
                    "Gear",
                    "",
                    every(15.0, &|t| if t < 5.0 { 2.0 } else { 3.0 }),
                ),
            ],
        )
    }

    #[test]
    fn pulls_are_wide_open_climbs_split_at_each_gear_change() {
        let mut log = driven();
        let pulls = find_pulls(&mut log).unwrap();
        assert_eq!(pulls.len(), 2, "{pulls:#?}");
        let (first, second) = (&pulls[0], &pulls[1]);
        assert!((first.from - 2.0).abs() < 0.11 && (first.to - 4.95).abs() < 0.11);
        assert!((first.speed.0 - 2000.0).abs() < 100.0 && first.speed.1 > 5800.0);
        assert_eq!((first.gear, second.gear), (Some(2), Some(3)));
        assert!((second.from - 5.0).abs() < 0.11 && (second.to - 7.95).abs() < 0.11);
        let (name, peak, unit) = second.peak.clone().unwrap();
        assert_eq!(
            (name.as_str(), unit.as_str()),
            ("Inlet Manifold Pressure", "kPa")
        );
        assert!((peak - 187.95).abs() < 0.1);
        assert!(first.wide_open);
        assert!(first.words().starts_with("2000 to 59"), "{}", first.words());
        assert!(first.words().ends_with(", gear 2"), "{}", first.words());

        // With no throttle channel only a long, quick climb counts.
        let speeds = log.find(&["engine", "speed"]).unwrap();
        let readings: Vec<f32> = {
            let trace = log.ensure(speeds).unwrap();
            (0..trace.len())
                .filter_map(|sample| trace.sample(sample))
                .collect()
        };
        let mut blind =
            LogView::of_readings("blind.log", 0.05, vec![("Engine Speed", "rpm", readings)]);
        let pulls = find_pulls(&mut blind).unwrap();
        assert_eq!(pulls.len(), 2);
        assert!(!pulls[0].wide_open);
        assert_eq!(pulls[0].peak, None);

        // And a log with no engine speed says why there are none.
        let mut none =
            LogView::of_readings("none.log", 0.05, vec![("Throttle", "%", vec![0.0; 40])]);
        assert!(find_pulls(&mut none).is_err());
    }

    #[test]
    fn power_is_mass_times_gain_in_speed_times_speed_with_drag_added_back() {
        // Gaining 2 m/s every second from 10 m/s, at a steady 3,000 rpm.
        let mut log = LogView::of_readings(
            "pull.log",
            0.05,
            vec![
                (
                    "Vehicle Speed",
                    "km/h",
                    every(10.0, &|t| (10.0 + 2.0 * t as f32) * 3.6),
                ),
                ("Engine Speed", "rpm", every(10.0, &|_| 3000.0)),
            ],
        );
        let mut car = PowerSettings {
            mass: 1000.0,
            drag_area: 0.0,
            rolling: 0.0,
            speed_from: SpeedFrom::Channel,
        };
        let (power, torque) = add_power_estimate(&mut log, &car).unwrap();
        let at = |log: &LogView, channel: usize, seconds: f64| {
            log.trace_of(channel).unwrap().value_at(seconds).unwrap()
        };
        // At 5 s it is doing 20 m/s: 1000 kg x 2 m/s/s x 20 m/s = 40 kW.
        assert!(
            (at(&log, power, 5.0) - 40.0).abs() < 0.05,
            "{}",
            at(&log, power, 5.0)
        );
        // 40 kW at 3,000 rpm is 127.3 Nm.
        assert!((at(&log, torque, 5.0) - 127.32).abs() < 0.2);
        assert_eq!(log.channels[power].unit, "kW");

        // Drag and rolling resistance are added back: at 20 m/s that is
        // 0.5 x 1.2 x 0.7 x 20^3 = 3.36 kW and 0.015 x 1000 x 9.80665 x 20
        // = 2.94 kW. The same two channels are worked out again.
        car.drag_area = 0.7;
        car.rolling = 0.015;
        assert_eq!(add_power_estimate(&mut log, &car).unwrap(), (power, torque));
        assert!(
            (at(&log, power, 5.0) - 46.30).abs() < 0.05,
            "{}",
            at(&log, power, 5.0)
        );
        assert_eq!(log.channels.len(), 4);

        // From engine speed: 24 km/h for each 1,000 rpm at a steady 3,000
        // is a steady 72 km/h, so only drag and rolling are left.
        car.speed_from = SpeedFrom::PerThousand(24.0);
        add_power_estimate(&mut log, &car).unwrap();
        assert!(
            (at(&log, power, 5.0) - 6.30).abs() < 0.05,
            "{}",
            at(&log, power, 5.0)
        );

        // A log without a speed to go on says what to do instead.
        let mut bare = LogView::of_readings(
            "bare.log",
            0.05,
            vec![("Engine Speed", "rpm", vec![3000.0; 40])],
        );
        car.speed_from = SpeedFrom::Channel;
        let problem = add_power_estimate(&mut bare, &car).unwrap_err();
        assert!(problem.contains("no vehicle speed"), "{problem}");
        car.mass = 0.0;
        assert!(add_power_estimate(&mut log, &car).is_err());
    }

    #[test]
    fn the_same_reading_in_several_places_is_set_side_by_side() {
        let mut log = LogView::of_readings(
            "egt.log",
            0.05,
            vec![
                (
                    "Exhaust Temp Cyl 2",
                    "C",
                    every(4.0, &|t| 800.0 + t as f32 * 10.0),
                ),
                (
                    "Exhaust Temp Cyl 1",
                    "C",
                    every(4.0, &|t| 700.0 + t as f32 * 10.0),
                ),
                // Never moves: not fitted.
                ("Exhaust Temp Cyl 3", "C", every(4.0, &|_| 6553.5)),
                ("Lambda Bank 1", "LA", every(4.0, &|_| 0.9)),
                ("Lambda Bank 2", "LA", every(4.0, &|_| 0.9)),
                ("Engine Speed", "rpm", every(4.0, &|_| 3000.0)),
            ],
        );
        let found = families(&log);
        let titles: Vec<&str> = found.iter().map(|family| family.title.as_str()).collect();
        assert_eq!(
            titles,
            ["Exhaust Temp Cyl", "Lambda Bank"],
            "by cylinder first"
        );
        let labels: Vec<&str> = found[0]
            .members
            .iter()
            .map(|(label, _)| label.as_str())
            .collect();
        assert_eq!(labels, ["1", "2", "3"], "in number order");
        let shown = bars(&mut log, &found[0], (1.0, 3.0));
        assert_eq!(shown.len(), 2, "the one that never moves is left out");
        assert_eq!(shown[0].label, "1");
        assert!((shown[0].average - 719.75).abs() < 0.1, "{:?}", shown[0]);
        assert!((shown[0].low - 710.0).abs() < 0.1 && (shown[0].high - 729.5).abs() < 0.1);
        assert!((shown[1].figure(Figure::Highest) - 829.5).abs() < 0.1);
        // When none of them moves they are all shown, not none.
        assert_eq!(bars(&mut log, &found[1], (0.0, 4.0)).len(), 2);
    }

    #[test]
    fn a_stretch_is_saved_as_rows_of_time_and_a_column_for_each_channel() {
        let mut log = LogView::of_readings(
            "stretch.log",
            0.5,
            vec![
                ("Engine Speed", "rpm", vec![1000.0, 1100.0, 1200.0, 1300.0]),
                ("Boost, gauge", "kPa", vec![1.5, f32::NAN, 2.5, 3.0]),
            ],
        );
        let (text, rows) = stretch_csv(&mut log, &[0, 1], (0.5, 1.5));
        assert_eq!(rows, 3);
        assert_eq!(
            text,
            "Time [s],Engine Speed [rpm],\"Boost, gauge [kPa]\"\r\n0.500,1100,\r\n1.000,1200,2.5\r\n1.500,1300,3\r\n"
        );
    }

    #[test]
    fn a_layout_is_saved_by_name_and_shown_again_in_another_log() {
        let folder = std::env::temp_dir().join(format!("unitune-layouts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let file = folder.join("settings").join("layouts.txt");
        let channels = || {
            vec![
                ("Engine Speed", "rpm", vec![1.0, 2.0]),
                ("Exhaust Lambda", "LA", vec![1.0, 2.0]),
                ("Coolant Temperature", "C", vec![1.0, 2.0]),
            ]
        };
        let mut log = LogView::of_readings("one.log", 0.1, channels());
        log.toggle(2);
        log.toggle(0);
        log.resize(0, 200.0);
        let layout = Layout::of(&log, "  Warm up ");
        assert_eq!(layout.name, "Warm up");
        save_layouts(&file, std::slice::from_ref(&layout)).unwrap();
        assert_eq!(load_layouts(&file), std::slice::from_ref(&layout));
        assert_eq!(load_layouts(&folder.join("missing.txt")), []);

        // Another log has two of the three channels, in another order.
        let mut other = LogView::of_readings(
            "two.log",
            0.1,
            vec![
                ("Exhaust Lambda", "LA", vec![1.0, 2.0]),
                ("Engine Speed", "rpm", vec![1.0, 2.0]),
            ],
        );
        other.toggle(0);
        let missing = layout.apply(&mut other);
        assert_eq!(missing, ["Coolant Temperature"]);
        assert_eq!(other.shown, [1], "only what the layout names, in its order");
        assert_eq!(other.height(1), 200.0);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
