//! Log viewing state with no GUI dependency.
//!
//! A log is shown as stacked graphs on one shared time axis. Each channel
//! keeps its recorded samples and a min/max pyramid, so a day-long log draws
//! as quickly as a short one and no value is invented between samples.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use ecuworkbench_core::log::{
    LogDocument, NumericValue, SourceValidity,
    can::{CanDocument, CanMessageKey, DbcDocument},
    load_motec_log_with,
};

const BLOCK: usize = 16;
pub const DEFAULT_HEIGHT: f32 = 110.0;
pub const MIN_HEIGHT: f32 = 60.0;
pub const MAX_HEIGHT: f32 = 600.0;
/// Shortest span the view zooms to, in seconds.
pub const MIN_SPAN: f64 = 0.5;

/// Channels a tuner checks first, by the words in their names.
const OVERVIEW: [&[&str]; 12] = [
    &["engine", "speed"],
    &["rpm"],
    &["inlet", "manifold", "pressure"],
    &["manifold", "pressure"],
    &["exhaust", "lambda"],
    &["target", "lambda"],
    &["inlet", "air", "temperature"],
    &["coolant", "temperature"],
    &["fuel", "pressure"],
    &["knock", "level"],
    &["exhaust", "temperature"],
    &["warning", "source"],
];

/// What other ECUs' logs call a channel the app asks for by its full
/// name. Tried in order, and only when the full name finds nothing.
const OTHER_NAMES: [(&[&str], &[&[&str]]); 13] = [
    (&["engine", "speed"], &[&["rpm"]]),
    (
        &["inlet", "manifold", "pressure"],
        &[&["manifold", "pressure"], &["map"]],
    ),
    (&["manifold", "pressure"], &[&["map"]]),
    (&["throttle", "position"], &[&["tps"]]),
    (
        &["throttle", "pedal"],
        &[&["accelerator", "pedal"], &["pedal", "position"]],
    ),
    (
        &["coolant", "temperature"],
        &[&["coolant", "temp"], &["clt"]],
    ),
    (&["coolant", "temp"], &[&["clt"]]),
    (
        &["inlet", "air", "temperature"],
        &[
            &["air", "temperature"],
            &["air", "temp"],
            &["iat"],
            &["mat"],
        ],
    ),
    (
        &["exhaust", "lambda"],
        &[&["lambda"], &["wideband", "o2", "overall"], &["wideband"]],
    ),
    (
        &["fuel", "mixture", "aim"],
        &[&["lambda", "target"], &["target", "lambda"]],
    ),
    (&["lambda", "aim"], &[&["lambda", "target"]]),
    (
        &["battery", "voltage"],
        &[&["battery", "v"], &["vbatt"], &["battery"]],
    ),
    (&["vehicle", "speed"], &[&["wheel", "speed"]]),
];

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelInfo {
    pub name: String,
    pub unit: String,
    /// What each value means, for a channel that holds one of a few named
    /// states. Empty for a plain number, and for logs that do not say.
    pub states: Vec<(i64, String)>,
}

impl ChannelInfo {
    /// What a reading of this channel is called, when its values have names.
    pub fn state(&self, value: f32) -> Option<&str> {
        let whole = value.round();
        if !value.is_finite() || (value - whole).abs() > 1e-3 {
            return None;
        }
        self.states
            .iter()
            .find(|(listed, _)| *listed == whole as i64)
            .map(|(_, name)| name.as_str())
    }
}

/// One channel's recorded samples. Missing and invalid samples are NaN.
#[derive(Clone)]
pub struct Trace {
    seconds_per_sample: f64,
    values: Vec<f32>,
    /// `levels[n]` holds min/max over blocks of `BLOCK^(n+1)` samples.
    levels: Vec<Vec<(f32, f32)>>,
    pub low: f32,
    pub high: f32,
    /// The range the graph is drawn over: where the channel normally sits,
    /// so a few saturated samples cannot flatten everything else.
    pub scale: (f32, f32),
}

fn merge(a: Option<(f32, f32)>, b: (f32, f32)) -> Option<(f32, f32)> {
    if b.0.is_nan() {
        return a;
    }
    Some(match a {
        Some(a) => (a.0.min(b.0), a.1.max(b.1)),
        None => b,
    })
}

/// The 2nd to 98th percentile with some headroom, when that is much narrower
/// than the full range. Otherwise the full range.
fn typical(values: &[f32], low: f32, high: f32) -> (f32, f32) {
    let step = (values.len() / 20_000).max(1);
    let mut sample: Vec<f32> = values
        .iter()
        .step_by(step)
        .copied()
        .filter(|value| !value.is_nan())
        .collect();
    if sample.len() < 50 || high <= low {
        return (low, high);
    }
    sample.sort_by(f32::total_cmp);
    let at = |fraction: f32| sample[((sample.len() - 1) as f32 * fraction) as usize];
    let (from, to) = (at(0.02), at(0.98));
    let margin = (to - from) * 0.25;
    let (from, to) = ((from - margin).max(low), (to + margin).min(high));
    if to > from && (to - from) < (high - low) * 0.5 {
        (from, to)
    } else {
        (low, high)
    }
}

impl Trace {
    pub(crate) fn new(values: Vec<f32>, seconds_per_sample: f64) -> Self {
        let mut levels: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut current: Vec<(f32, f32)> = values.iter().map(|value| (*value, *value)).collect();
        while current.len() > BLOCK {
            let next: Vec<(f32, f32)> = current
                .chunks(BLOCK)
                .map(|chunk| {
                    chunk
                        .iter()
                        .fold(None, |total, item| merge(total, *item))
                        .unwrap_or((f32::NAN, f32::NAN))
                })
                .collect();
            levels.push(next.clone());
            current = next;
        }
        let whole = current.iter().fold(None, |total, item| merge(total, *item));
        let (low, high) = whole.unwrap_or((0.0, 1.0));
        let scale = typical(&values, low, high);
        Self {
            seconds_per_sample,
            values,
            levels,
            low,
            high,
            scale,
        }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn duration(&self) -> f64 {
        self.values.len() as f64 * self.seconds_per_sample
    }

    /// Seconds between samples.
    pub fn step(&self) -> f64 {
        self.seconds_per_sample
    }

    /// The sample at an index, when it is valid.
    pub fn sample(&self, index: usize) -> Option<f32> {
        self.values
            .get(index)
            .copied()
            .filter(|value| !value.is_nan())
    }

    fn index_at(&self, seconds: f64) -> usize {
        ((seconds / self.seconds_per_sample).max(0.0) as usize).min(self.values.len())
    }

    /// The recorded sample at or just before a time, when it is valid.
    pub fn value_at(&self, seconds: f64) -> Option<f32> {
        if seconds < 0.0 {
            return None;
        }
        let index = (seconds / self.seconds_per_sample) as usize;
        self.values
            .get(index)
            .copied()
            .filter(|value| !value.is_nan())
    }

    /// Lowest and highest valid sample in `[from, to)` sample indices.
    fn range(&self, mut from: usize, to: usize) -> Option<(f32, f32)> {
        let mut total = None;
        while from < to {
            // Take the largest aligned block that fits.
            let mut size = 1;
            let mut level = 0;
            while level < self.levels.len()
                && from.is_multiple_of(size * BLOCK)
                && from + size * BLOCK <= to
            {
                size *= BLOCK;
                level += 1;
            }
            let item = if level == 0 {
                (self.values[from], self.values[from])
            } else {
                self.levels[level - 1][from / size]
            };
            total = merge(total, item);
            from += size;
        }
        total
    }

    /// Min/max per pixel column across a time window. A column with no valid
    /// sample is `None`, which is drawn as a gap.
    pub fn envelope(&self, from: f64, to: f64, columns: usize) -> Vec<Option<(f32, f32)>> {
        let step = (to - from) / columns.max(1) as f64;
        (0..columns)
            .map(|column| {
                let start = from + step * column as f64;
                let (a, b) = (self.index_at(start), self.index_at(start + step));
                // When zoomed in past one sample per column, hold the sample.
                let b = if b == a && start >= 0.0 { a + 1 } else { b };
                self.range(a, b.min(self.values.len()))
            })
            .collect()
    }

    /// Stretches of valid data as `(start, end)` seconds.
    fn stretches(&self) -> Vec<(f64, f64)> {
        let mut found = Vec::new();
        let mut start = None;
        for (index, value) in self.values.iter().enumerate() {
            match (start, value.is_nan()) {
                (None, false) => start = Some(index),
                (Some(first), true) => {
                    found.push((first, index));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(first) = start {
            found.push((first, self.values.len()));
        }
        found
            .into_iter()
            .map(|(a, b)| {
                (
                    a as f64 * self.seconds_per_sample,
                    b as f64 * self.seconds_per_sample,
                )
            })
            .collect()
    }
}

pub struct LogView {
    pub name: String,
    pub duration: f64,
    pub channels: Vec<ChannelInfo>,
    /// Shown channel indices, top to bottom.
    pub shown: Vec<usize>,
    pub heights: BTreeMap<usize, f32>,
    /// Visible time window in seconds.
    pub view: (f64, f64),
    pub cursor: Option<f64>,
    /// Moments marked while recording: when, and the note.
    pub markers: Vec<(f64, String)>,
    pub query: String,
    /// Stretches of running data, used to step from one drive to the next.
    pub drives: Vec<(f64, f64)>,
    /// Anything worth knowing about how the file was read.
    pub note: String,
    /// Why what the file shows should not be trusted, when there is doubt.
    pub warning: Option<String>,
    /// The DBC that translated a CAN log.
    pub dbc: Option<String>,
    document: Option<LogDocument>,
    /// Channels worked out from others: the channel's index, its formula,
    /// and the channels the formula reads.
    calculated: Vec<(usize, crate::watch::Formula, Vec<Option<usize>>)>,
    /// One channel plotted against another, in place of the time graphs.
    pub scatter: Scatter,
    /// Lay the kept run over the time shown, against engine speed, in
    /// place of the time graphs.
    pub compare_runs: bool,
    /// The health check's lines, once it has been asked for.
    pub health: Option<Vec<crate::health::Finding>>,
    /// The pulls found in this log, once they have been asked for.
    pub pulls: Option<Vec<crate::logtools::Pull>>,
    /// Quick throttle openings and what lambda did after, with the
    /// throttle's unit, once they have been asked for.
    pub stabs: Option<(Vec<crate::drive::Stab>, String)>,
    /// Starts and idling, once they have been asked for.
    pub start_idle: Option<crate::drive::StartIdle>,
    /// The cylinders' exhaust temperatures side by side, once asked for.
    pub balance: Option<crate::drive::Balance>,
    /// Degrees of exhaust temperature taken as one percent of fuel.
    pub balance_per: f32,
    /// Channels that are the same thing in several places, as bars side by
    /// side, in place of the time graphs.
    pub side: crate::logtools::SideBySide,
    /// The power estimate's settings are open.
    pub power_open: bool,
    /// A Haltech log; channels are read on demand.
    haltech: Option<ecuworkbench_core::haltech_log::HlgDocument>,
    /// Set for data still arriving from a live connection: a number that
    /// changes whenever there is more of it.
    pub live_version: Option<u64>,
    /// A recording made from a live connection; channels are laid out on
    /// demand.
    capture: Option<ecuworkbench_core::ecu::live::Capture>,
    traces: BTreeMap<usize, Trace>,
}

impl LogView {
    /// Take over what the tuner had set up on an earlier look at the same
    /// growing data: the graphs, their heights and the rest. The time
    /// shown moves on with the newest reading when it was at the end
    /// before, and stays where it was scrolled back to otherwise.
    pub fn carry_on_from(&mut self, earlier: &LogView) {
        let known = |index: &usize| *index < self.channels.len();
        self.shown = earlier.shown.iter().copied().filter(known).collect();
        self.heights = earlier.heights.clone();
        self.query = earlier.query.clone();
        self.scatter = earlier.scatter.clone();
        self.compare_runs = earlier.compare_runs;
        self.side = earlier.side.clone();
        self.power_open = earlier.power_open;
        self.balance_per = earlier.balance_per;
        let width = (earlier.view.1 - earlier.view.0).max(1.0);
        let at_the_end = earlier.view.1 >= earlier.duration - 0.75;
        if at_the_end {
            self.view = ((self.duration - width).max(0.0), self.duration.max(width));
            self.cursor = None;
        } else {
            self.view = earlier.view;
            self.cursor = earlier.cursor;
        }
        for index in self.shown.clone() {
            self.ensure(index);
        }
    }

    /// Show the last `seconds` of it.
    pub fn show_the_last(&mut self, seconds: f64) {
        self.view = (
            (self.duration - seconds).max(0.0),
            self.duration.max(seconds),
        );
    }
}

/// A stretch of a log remembered against engine speed, to lay another
/// pull over: before and after a change, in this log or another.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// Where it came from, for the tuner: the log and the times.
    pub label: String,
    pub channels: Vec<RunChannel>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunChannel {
    pub name: String,
    pub unit: String,
    /// Engine speed and the reading over the pull, slowest first.
    pub points: Vec<(f32, f32)>,
}

impl Run {
    pub fn channel(&self, name: &str) -> Option<&RunChannel> {
        self.channels
            .iter()
            .find(|channel| channel.name.eq_ignore_ascii_case(name))
    }
}

/// Engine speed is gathered into steps this wide for a run.
pub const RUN_STEP: f32 = 50.0;
/// A dip in engine speed this big on the way up ends the climb.
const CLIMB_DIP: f32 = 200.0;

/// Every climb in a run of engine speeds, in order: where each starts and
/// where it tops out, as places in the list. A climb carries on through
/// small dips and ends at a drop of `CLIMB_DIP`, such as a gear change.
pub fn climbs(speeds: &[f32]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut next = 0;
    while next < speeds.len() {
        let (mut low, mut high) = (next, next);
        let mut at = next + 1;
        while at < speeds.len() && speeds[at] > speeds[high] - CLIMB_DIP {
            if speeds[at] > speeds[high] {
                high = at;
            } else if speeds[at] < speeds[low] {
                // Still on the way down to where the climb starts.
                (low, high) = (at, at);
            }
            at += 1;
        }
        if high > low {
            found.push((low, high));
        }
        next = at;
    }
    found
}

/// The biggest of those climbs: the first of them when two gain the same.
pub fn biggest_climb(speeds: &[f32]) -> Option<(usize, usize)> {
    let gain = |(low, high): (usize, usize)| speeds[high] - speeds[low];
    climbs(speeds)
        .into_iter()
        .reduce(|best, next| if gain(next) > gain(best) { next } else { best })
}

/// Readings averaged over each `RUN_STEP` of engine speed, slowest first,
/// so that there is one value for each speed.
pub fn in_steps(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut steps: std::collections::BTreeMap<i64, (f64, usize)> = Default::default();
    for (speed, value) in points {
        let step = steps.entry((speed / RUN_STEP).round() as i64).or_default();
        step.0 += f64::from(*value);
        step.1 += 1;
    }
    steps
        .into_iter()
        .map(|(step, (sum, count))| (step as f32 * RUN_STEP, (sum / count as f64) as f32))
        .collect()
}

/// Most points kept for one channel of a run.
const RUN_POINTS: usize = 3000;

/// The channels of a scatter plot.
#[derive(Default, Clone)]
pub struct Scatter {
    pub open: bool,
    pub x: Option<usize>,
    pub y: Option<usize>,
    /// Colours each point by a third channel when chosen.
    pub colour: Option<usize>,
    guessed: bool,
}

/// One moment on a scatter plot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub seconds: f64,
    pub x: f32,
    pub y: f32,
    pub colour: Option<f32>,
}

/// Most samples one CAN channel is laid out on.
const MAX_GRID: usize = 8_000_000;
/// A CAN value stands this long with no new frame before the graph shows a gap.
pub const HOLD_SECONDS: f64 = 0.5;

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// One MoTeC `.ld` log made into a `.unilog` beside it.
fn ld_to_unilog(
    path: &Path,
) -> Result<(std::path::PathBuf, ecuworkbench_core::ecu::motec_m1::FromLd), String> {
    let log =
        load_motec_log_with(path, &|| false, &mut |_, _| {}).map_err(|error| error.to_string())?;
    if log.format() != ecuworkbench_core::log::LogFormat::NativeM1Ld {
        return Err("this is not a MoTeC .ld log".to_owned());
    }
    let (out, file) = new_file_beside(path)?;
    match ecuworkbench_core::ecu::motec_m1::ld_as_capture(
        &log,
        Box::new(std::io::BufWriter::new(file)),
    ) {
        Ok(made) => Ok((out, made)),
        Err(error) => {
            // Nothing half written is left behind.
            let _ = std::fs::remove_file(&out);
            Err(error.message)
        }
    }
}

/// `<name>.unilog` beside a log, or `<name> 2.unilog` and on when that is
/// taken. The file is made here, so nothing already there is written over.
fn new_file_beside(path: &Path) -> Result<(std::path::PathBuf, std::fs::File), String> {
    let ending = ecuworkbench_core::ecu::live::CAPTURE_EXTENSION;
    let stem = path.file_stem().map_or_else(
        || "log".to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let folder = path.parent().unwrap_or(Path::new("."));
    for number in 1..1000 {
        let out = folder.join(match number {
            1 => format!("{stem}.{ending}"),
            _ => format!("{stem} {number}.{ending}"),
        });
        match std::fs::File::create_new(&out) {
            Ok(file) => return Ok((out, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("cannot make {}: {error}", out.display())),
        }
    }
    Err(format!(
        "every name for a .unilog beside {} is taken",
        file_name(path)
    ))
}

/// CAN dumps are `.log`, optionally gzipped. MoTeC logs are `.ld` or `.csv`.
pub fn is_can_log(path: &Path) -> bool {
    let name = file_name(path).to_lowercase();
    [".log", ".log.gz", ".candump", ".candump.gz"]
        .iter()
        .any(|ending| name.ends_with(ending))
}

/// A log saved by Haltech's NSP software.
pub fn is_haltech_log(path: &Path) -> bool {
    file_name(path).to_lowercase().ends_with(".hlg")
}

/// The air-fuel ratio a MegaSquirt log's `AFR` is taken to be at lambda 1.
/// The fuel review divides the reading by its aim, so the figure drops out
/// there; it only sets what the lambda graph reads.
pub const MEGASQUIRT_STOICH: f32 = 14.7;

/// A MegaSquirt log gives the mixture as an air-fuel ratio and its
/// closed-loop correction as a percentage where 100 is no change. The log
/// tools work in lambda and in a trim where 0 is no change, so those
/// channels are added beside the log's own. Says what was added, if anything.
fn worked_out_for_megasquirt(fields: &mut Vec<crate::mlg::Field>) -> Option<String> {
    let squashed = |name: &str| {
        name.chars()
            .filter(|letter| letter.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    };
    let position = |fields: &[crate::mlg::Field], names: &[&str]| {
        names.iter().find_map(|wanted| {
            fields
                .iter()
                .position(|field| squashed(&field.name) == *wanted)
        })
    };
    let has = |fields: &[crate::mlg::Field], name: &str| position(fields, &[name]).is_some();
    let ratio = |fields: &[crate::mlg::Field], index: usize| {
        fields[index].unit.eq_ignore_ascii_case("afr") || fields[index].unit.is_empty()
    };
    let mut added = Vec::new();
    if !has(fields, "lambda")
        && !has(fields, "lambda1")
        && let Some(index) = position(fields, &["afr", "afr1"])
        && ratio(fields, index)
    {
        let values = fields[index]
            .values
            .iter()
            .map(|value| value / MEGASQUIRT_STOICH)
            .collect();
        fields.push(crate::mlg::Field {
            name: "Lambda".to_owned(),
            unit: "LA".to_owned(),
            values,
        });
        added.push("Lambda");
    }
    if !has(fields, "lambdatarget")
        && !has(fields, "lambda1target")
        && let Some(index) = position(fields, &["afr1target", "afrtarget1", "afrtarget"])
        && ratio(fields, index)
    {
        let values = fields[index]
            .values
            .iter()
            .map(|value| value / MEGASQUIRT_STOICH)
            .collect();
        fields.push(crate::mlg::Field {
            name: "Lambda Target".to_owned(),
            unit: "LA".to_owned(),
            values,
        });
        added.push("Lambda Target");
    }
    if !has(fields, "fuelclosedlooptrim")
        && let Some(index) = position(fields, &["egocor1", "egocor", "gego", "egocorrection"])
    {
        let values = fields[index]
            .values
            .iter()
            .map(|value| value - 100.0)
            .collect();
        fields.push(crate::mlg::Field {
            name: "Fuel Closed Loop Trim".to_owned(),
            unit: "%".to_owned(),
            values,
        });
        added.push("Fuel Closed Loop Trim");
    }
    // A fuel cut. MegaSquirt keeps it as the lowest bit of `Status3`: every
    // MS2/Extra and MS3 definition file labels that bit "Fuel cut". rusEFI
    // logs give a reason code, and a flag for a cut on deceleration, as its
    // live connection does. Speeduino logs have neither.
    if !has(fields, "fuelcutstate") {
        let cut: Option<Vec<f32>> = if let Some(index) = position(fields, &["status3"]) {
            Some(
                fields[index]
                    .values
                    .iter()
                    .map(|value| {
                        if !value.is_finite() {
                            f32::NAN
                        } else if (*value as i64) & 1 == 1 {
                            1.0
                        } else {
                            0.0
                        }
                    })
                    .collect(),
            )
        } else if let Some(code) = position(fields, &["fuelcutcode"]) {
            let on_the_overrun = position(fields, &["dfcoactive"]);
            Some(
                fields[code]
                    .values
                    .iter()
                    .enumerate()
                    .map(|(at, code)| {
                        let overrun = on_the_overrun
                            .and_then(|index| fields[index].values.get(at))
                            .is_some_and(|flag| *flag != 0.0 && flag.is_finite());
                        code + if overrun { 100.0 } else { 0.0 }
                    })
                    .collect(),
            )
        } else {
            None
        };
        if let Some(values) = cut {
            fields.push(crate::mlg::Field {
                name: "Fuel Cut State".to_owned(),
                unit: String::new(),
                values,
            });
            added.push("Fuel Cut State");
        }
    }
    if added.is_empty() {
        return None;
    }
    Some(format!("Added from the log's own: {}.", added.join(", ")))
}

/// A recording of the network cable between a PC and an ECU.
pub fn is_network_recording(path: &Path) -> bool {
    let name = file_name(path).to_lowercase();
    name.ends_with(".pcapng") || name.ends_with(".pcap")
}

/// What the owner is told when he picks a network recording with no tune
/// open that can translate it.
pub const NEEDS_ITS_TUNE: &str = "This is a recording of the network cable to an ECU. Open that \
     ECU's tune with its package first: the package says which channel each number is. Only a \
     MoTeC M1 recording (.pcapng) can be read so far.";

/// What the owner is told when he picks a Haltech `.hlgzip` log.
pub const LOCKED_HALTECH_LOG: &str = "This is a Haltech .hlgzip log, which Haltech locks so only \
     its own software can read it. Open it in NSP and save it as a CSV file, then open that here.";

/// A Haltech `.hlgzip` log: by its name, or by the four letters it starts with.
pub fn is_locked_haltech_log(path: &Path) -> bool {
    if file_name(path).to_lowercase().ends_with(".hlgzip") {
        return true;
    }
    let mut start = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut start))
        .is_ok()
        && &start == b"HEPS"
}

/// A MegaSquirt or rusEFI binary log.
pub fn is_mlg(path: &Path) -> bool {
    file_name(path).to_lowercase().ends_with(".mlg")
}

/// A recording made on the Live screen.
pub fn is_capture(path: &Path) -> bool {
    file_name(path).to_lowercase().ends_with(&format!(
        ".{}",
        ecuworkbench_core::ecu::live::CAPTURE_EXTENSION
    ))
}

/// The median time between one message's frames.
fn usual_interval(times: &[f64]) -> f64 {
    let mut gaps: Vec<f64> = times
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|gap| *gap > 0.0)
        .collect();
    if gaps.is_empty() {
        return 1.0;
    }
    let middle = gaps.len() / 2;
    let (_, median, _) = gaps.select_nth_unstable_by(middle, f64::total_cmp);
    median.max(0.001)
}

/// Lay values received at `times` on an even grid of `step` seconds.
fn grid(times: &[f64], values: &[f32], step: f64, duration: f64) -> Vec<f32> {
    let length = (duration / step).floor() as usize + 1;
    let mut slots = vec![f32::NAN; length];
    let mut filled = vec![false; length];
    for (time, value) in times.iter().zip(values) {
        let slot = ((time / step).round() as usize).min(length - 1);
        slots[slot] = *value;
        filled[slot] = true;
    }
    let hold = (HOLD_SECONDS.max(step * 5.0) / step).ceil() as usize;
    let mut last: Option<(usize, f32)> = None;
    for slot in 0..length {
        if filled[slot] {
            last = Some((slot, slots[slot]));
        } else if let Some((at, value)) = last
            && slot - at <= hold
        {
            slots[slot] = value;
        }
    }
    slots
}

pub(crate) fn words(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

impl LogView {
    pub fn open(path: &Path) -> Result<Self, String> {
        let document = load_motec_log_with(path, &|| false, &mut |_, _| {})
            .map_err(|error| error.to_string())?;
        Ok(Self::new(document, file_name(path)))
    }

    /// Open a CAN dump and translate it with a DBC.
    pub fn open_can(path: &Path, dbc_path: &Path) -> Result<Self, String> {
        let dbc_bytes = std::fs::read(dbc_path)
            .map_err(|error| format!("Cannot read {}: {error}", dbc_path.display()))?;
        let dbc = DbcDocument::from_bytes(&dbc_bytes).map_err(|error| error.to_string())?;
        let file = std::fs::File::open(path)
            .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        let mut reader = std::io::BufReader::new(file);
        let gzip = {
            use std::io::BufRead;
            reader
                .fill_buf()
                .map(|head| head.starts_with(&[0x1f, 0x8b]))
                .unwrap_or(false)
        };
        let name = file_name(path);
        let can = CanDocument::from_reader_with(reader, name.clone(), gzip, &|| false)
            .map_err(|error| error.to_string())?;
        let mut view = Self::from_can(&can, &dbc, name)?;
        view.dbc = Some(file_name(dbc_path));
        Ok(view)
    }

    /// Open a Haltech `.hlg` log.
    pub fn open_haltech(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        let name = file_name(path);
        let document = ecuworkbench_core::haltech_log::HlgDocument::from_bytes(&bytes, &name)?;
        let channels = document
            .channels()
            .iter()
            .map(|channel| ChannelInfo {
                name: channel.name.clone(),
                unit: channel.unit.clone(),
                states: Vec::new(),
            })
            .collect();
        let mut view = Self::empty(name, channels, None);
        view.duration = f64::from(
            document
                .end_tick_ms()
                .saturating_sub(document.start_tick_ms()),
        ) / 1000.0;
        view.note = format!("Haltech log recorded {}.", document.header().recorded_at);
        view.haltech = Some(document);
        Ok(view.finish())
    }

    /// Open a MegaSquirt or rusEFI binary log (`.mlg`).
    pub fn open_mlg(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        Self::from_mlg(crate::mlg::read(&bytes)?, file_name(path))
    }

    pub fn from_mlg(log: crate::mlg::Mlg, name: String) -> Result<Self, String> {
        let note = format!(
            "{} channels, {} readings of each{}{}.",
            log.fields.len(),
            log.seconds.len(),
            match log.damaged {
                0 => String::new(),
                1 => "; 1 damaged record left out".to_owned(),
                count => format!("; {count} damaged records left out"),
            },
            if log.cut_short {
                "; the file ends part way through, so the last moment is missing"
            } else {
                ""
            }
        );
        let mut fields = log.fields;
        let note = match worked_out_for_megasquirt(&mut fields) {
            Some(added) => format!("{note} {added}"),
            None => note,
        };
        let mut view = Self::from_readings(name, &log.seconds, fields, note)?;
        view.markers = log.markers;
        Ok(view)
    }

    /// Open a log exported from Haltech NSP as text.
    pub fn from_haltech_csv(bytes: &[u8], name: String) -> Result<Self, String> {
        let log = crate::haltech_csv::read(bytes)?;
        let note = format!(
            "Exported from Haltech NSP: {} channels, {} readings of each{}.",
            log.fields.len(),
            log.seconds.len(),
            match log.as_stored {
                0 => String::new(),
                1 => "; 1 channel is of a kind not known and is shown as stored".to_owned(),
                count =>
                    format!("; {count} channels are of kinds not known and are shown as stored"),
            }
        );
        Self::from_readings(name, &log.seconds, log.fields, note)
    }

    /// A log that arrives as readings of every channel at the same moments.
    pub(crate) fn from_readings(
        name: String,
        seconds: &[f64],
        fields: Vec<crate::mlg::Field>,
        note: String,
    ) -> Result<Self, String> {
        let duration = seconds.last().copied().unwrap_or(0.0);
        let step = usual_interval(seconds);
        if duration / step > MAX_GRID as f64 {
            return Err("This log is too long to lay out.".to_owned());
        }
        let mut view = Self::empty(name, Vec::new(), None);
        view.duration = duration;
        for field in fields {
            view.channels.push(ChannelInfo {
                name: field.name,
                unit: field.unit,
                states: Vec::new(),
            });
            let values = grid(seconds, &field.values, step, duration);
            view.traces
                .insert(view.channels.len() - 1, Trace::new(values, step));
        }
        view.note = note;
        Ok(view.finish())
    }

    /// Open a recording made on the Live screen.
    pub fn open_capture(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path)
            .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        let capture = ecuworkbench_core::ecu::live::Capture::read(std::io::BufReader::new(file))
            .map_err(|error| error.message)?;
        Self::from_capture(capture, file_name(path))
    }

    /// Make a `.unilog` beside each MoTeC `.ld` log, named and laid out as
    /// a recording from the Live screen, and open the last one made. A
    /// name already taken gets a number after it, so nothing is written
    /// over, and the `.ld` itself is only read. The note says what was made
    /// and the warning what could not be.
    pub fn from_ld_files(
        paths: &[std::path::PathBuf],
    ) -> (std::path::PathBuf, Result<Self, String>) {
        let mut made = Vec::new();
        let mut failed = Vec::new();
        for path in paths {
            match ld_to_unilog(path) {
                Ok((out, summary)) => made.push((out, summary, file_name(path))),
                Err(error) => failed.push(format!("{}: {error}", file_name(path))),
            }
        }
        let not_made = (!failed.is_empty()).then(|| format!("Not made: {}.", failed.join("; ")));
        let Some((out, summary, from)) = made.last() else {
            return (
                paths.first().cloned().unwrap_or_default(),
                Err(not_made.unwrap_or_else(|| "No .ld log was chosen.".to_owned())),
            );
        };
        let what = format!(
            "{} channels, {} with named states",
            summary.channels, summary.named
        );
        let result = Self::open_capture(out).map(|mut view| {
            view.note = match made.len() {
                1 => format!("Made from {from}, beside it: {what}."),
                count => format!(
                    "Made {count} .unilog files beside their .ld logs; this one is from {from}: {what}."
                ),
            };
            view.warning = not_made;
            view
        });
        (out.clone(), result)
    }

    /// Open a recording the open tune's plugin translates into a log.
    pub fn open_recording(
        path: &Path,
        read: &ecuworkbench_core::ecu::ReadRecording,
    ) -> Result<Self, String> {
        let file = std::fs::File::open(path)
            .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        let name = file_name(path);
        let found =
            read(&mut std::io::BufReader::new(file), &name).map_err(|error| error.message)?;
        let mut view = Self::from_capture(found.capture, name)?;
        view.note = found.remark;
        view.warning = found.warning;
        Ok(view)
    }

    pub fn from_capture(
        capture: ecuworkbench_core::ecu::live::Capture,
        name: String,
    ) -> Result<Self, String> {
        if capture.groups.is_empty() {
            return Err("This recording holds no data.".to_owned());
        }
        let channels = capture
            .channels
            .iter()
            .map(|channel| ChannelInfo {
                name: channel.name.clone(),
                unit: channel.unit.clone(),
                states: channel.states.clone(),
            })
            .collect();
        let mut view = Self::empty(name, channels, None);
        view.duration = capture.duration;
        view.note = format!(
            "{} channels recorded{}{}.",
            capture.channels.len(),
            match capture.markers.len() {
                0 => String::new(),
                1 => ", 1 marker".to_owned(),
                count => format!(", {count} markers"),
            },
            if capture.cut_short {
                "; the file ends part way through, so the last moment is missing"
            } else {
                ""
            }
        );
        view.markers = capture.markers.clone();
        view.markers.sort_by(|a, b| a.0.total_cmp(&b.0));
        view.capture = Some(capture);
        Ok(view.finish())
    }

    fn empty(name: String, channels: Vec<ChannelInfo>, document: Option<LogDocument>) -> Self {
        Self {
            name,
            duration: 0.0,
            channels,
            shown: Vec::new(),
            heights: BTreeMap::new(),
            view: (0.0, 1.0),
            cursor: None,
            query: String::new(),
            drives: Vec::new(),
            note: String::new(),
            warning: None,
            dbc: None,
            document,
            markers: Vec::new(),
            calculated: Vec::new(),
            scatter: Scatter::default(),
            health: None,
            pulls: None,
            stabs: None,
            start_idle: None,
            balance: None,
            balance_per: crate::drive::DEGREES_PER_PERCENT,
            side: crate::logtools::SideBySide::default(),
            power_open: false,
            compare_runs: false,
            haltech: None,
            live_version: None,
            capture: None,
            traces: BTreeMap::new(),
        }
    }

    fn finish(mut self) -> Self {
        self.show_overview();
        // Drives come from the first shown channel, which tracks engine running.
        self.drives = self
            .shown
            .first()
            .and_then(|index| self.traces.get(index))
            .map(Trace::stretches)
            .unwrap_or_default();
        self.fit_all();
        self
    }

    pub fn new(document: LogDocument, name: String) -> Self {
        let channels: Vec<ChannelInfo> = document
            .channels()
            .iter()
            .map(|channel| ChannelInfo {
                name: channel.name().to_owned(),
                unit: channel.unit().to_owned(),
                // An M1 `.ld` names its states in a table of its own.
                states: channel.states().to_vec(),
            })
            .collect();
        let mut view = Self::empty(name, channels, Some(document));
        view.duration = (0..view.channels.len())
            .filter_map(|index| view.seconds_per_sample(index).map(|step| (index, step)))
            .filter_map(|(index, step)| {
                let channel = view.document.as_ref()?.channels().get(index)?;
                Some(channel.sample_count() as f64 * step)
            })
            .fold(0.0, f64::max);
        view.finish()
    }

    /// Every DBC signal whose message appears in the dump becomes a channel.
    ///
    /// CAN values arrive when the ECU sends them, not on a fixed clock. Each
    /// message is laid on a grid at its own usual interval; a value stands
    /// until the next one arrives, and a silence longer than `HOLD_SECONDS`
    /// (or five intervals) is a gap.
    pub fn from_can(can: &CanDocument, dbc: &DbcDocument, name: String) -> Result<Self, String> {
        struct Gathered<'a> {
            message: &'a ecuworkbench_core::log::can::DbcMessage,
            times: Vec<f64>,
            columns: Vec<Vec<f32>>,
        }
        let mut gathered: BTreeMap<CanMessageKey, Gathered<'_>> = BTreeMap::new();
        let mut unknown: BTreeSet<CanMessageKey> = BTreeSet::new();
        let mut start = None;
        let mut duration = 0.0f64;
        for frame in can.frames_with().map_err(|error| error.to_string())? {
            let frame = frame.map_err(|error| error.to_string())?;
            let Ok(stamp) = frame.time.literal.parse::<f64>() else {
                continue;
            };
            let seconds = (stamp - *start.get_or_insert(stamp)).max(0.0);
            duration = duration.max(seconds);
            let key = CanMessageKey {
                frame_id: frame.frame_id,
                extended: frame.extended,
            };
            let Some(message) = dbc.messages().get(&key).filter(|m| m.supported()) else {
                unknown.insert(key);
                continue;
            };
            let entry = gathered.entry(key).or_insert_with(|| Gathered {
                message,
                times: Vec::new(),
                columns: vec![Vec::new(); message.signals.len()],
            });
            entry.times.push(seconds);
            for (column, signal) in entry.columns.iter_mut().zip(&message.signals) {
                column.push(
                    dbc.decode_number(&frame.payload, message, signal)
                        .map_or(f32::NAN, |value| value as f32),
                );
            }
        }
        if gathered.is_empty() {
            return Err(if unknown.is_empty() {
                "This file has no CAN frames this app can read.".to_owned()
            } else {
                "None of the CAN IDs in this log are in the chosen DBC.".to_owned()
            });
        }
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        for entry in gathered.values() {
            for signal in &entry.message.signals {
                *seen.entry(signal.name.as_str()).or_default() += 1;
            }
        }
        let mut channels = Vec::new();
        let mut traces = BTreeMap::new();
        for (key, entry) in &gathered {
            let step = usual_interval(&entry.times).max(duration / MAX_GRID as f64);
            for (signal, column) in entry.message.signals.iter().zip(&entry.columns) {
                let plain = signal.name.replace('_', " ");
                let name = if seen[signal.name.as_str()] > 1 {
                    format!("{plain} ({:#X})", key.frame_id)
                } else {
                    plain
                };
                traces.insert(
                    channels.len(),
                    Trace::new(grid(&entry.times, column, step, duration), step),
                );
                channels.push(ChannelInfo {
                    name,
                    unit: signal.unit.clone(),
                    states: Vec::new(),
                });
            }
        }
        let mut view = Self::empty(name, channels, None);
        view.duration = duration;
        view.traces = traces;
        let total = gathered.len() + unknown.len();
        view.note = match unknown.len() {
            0 => format!("All {total} CAN IDs translated."),
            others if others <= 6 => format!(
                "{} CAN IDs translated. Not in the DBC: {}.",
                gathered.len(),
                unknown
                    .iter()
                    .map(|key| format!("{:#X}", key.frame_id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            others => format!(
                "{} CAN IDs translated. {others} other IDs on the bus are not in the DBC.",
                gathered.len()
            ),
        };
        Ok(view.finish())
    }

    fn seconds_per_sample(&self, index: usize) -> Option<f64> {
        let document = self.document.as_ref()?;
        let channel = document.channels().get(index)?;
        if let Some(rate) = channel.sample_rate_hz().filter(|rate| *rate > 0) {
            return Some(1.0 / f64::from(rate));
        }
        // A file without native rates: use its recorded row times when they
        // are evenly spaced enough to share one step.
        let rows = document.row_count();
        let (first, last) = (
            document.row_seconds(0)?,
            document.row_seconds(rows.checked_sub(1)?)?,
        );
        (rows > 1 && last > first).then(|| (last - first) / (rows - 1) as f64)
    }

    fn trace(&mut self, index: usize) {
        if self.traces.contains_key(&index) {
            return;
        }
        let worked_out = self
            .calculated
            .iter()
            .find(|(channel, _, _)| *channel == index)
            .cloned();
        if let Some((_, formula, sources)) = worked_out {
            for source in sources.iter().flatten() {
                self.trace(*source);
            }
            // On the finest clock of the channels it reads.
            let step = sources
                .iter()
                .flatten()
                .filter_map(|source| self.traces.get(source))
                .map(Trace::step)
                .fold(f64::INFINITY, f64::min);
            let step =
                if step.is_finite() { step } else { 0.1 }.max(self.duration / MAX_GRID as f64);
            let count = (self.duration / step) as usize + 1;
            let values: Vec<f32> = (0..count)
                .map(|sample| {
                    let time = sample as f64 * step;
                    formula.work_out(&|place| {
                        sources[place]
                            .and_then(|source| self.traces.get(&source))
                            .and_then(|trace| trace.value_at(time))
                            .unwrap_or(f32::NAN)
                    })
                })
                .collect();
            self.traces.insert(index, Trace::new(values, step));
            return;
        }
        if let Some(document) = &self.haltech {
            let Some(channel) = document.channels().get(index) else {
                return;
            };
            let Ok(series) = document.selected_series(&[channel.id]) else {
                return;
            };
            let Some(series) = series.first() else {
                return;
            };
            let start = document.start_tick_ms();
            let times: Vec<f64> = series
                .observations
                .iter()
                .map(|seen| f64::from(seen.tick_ms.saturating_sub(start)) / 1000.0)
                .collect();
            let values: Vec<f32> = series
                .observations
                .iter()
                .map(|seen| match seen.value {
                    Some(value) => (value.numerator as f64 / f64::from(value.divisor)) as f32,
                    None => f32::NAN,
                })
                .collect();
            let step = usual_interval(&times).max(self.duration / MAX_GRID as f64);
            let trace = Trace::new(grid(&times, &values, step, self.duration), step);
            self.traces.insert(index, trace);
            return;
        }
        if let Some(capture) = &self.capture {
            let Some((group, column)) = capture.place(index) else {
                return;
            };
            let values: Vec<f32> = group
                .values
                .iter()
                .skip(column)
                .step_by(group.width)
                .copied()
                .collect();
            let rate = capture.channels[index].rate_hz;
            // A channel that came much slower than the ECU says it sends
            // it (a real M130's 10 Hz list was recorded once a second) is
            // laid out at the pace it came. At the pace it was meant to
            // come, each reading is held only so long and the rest of
            // every second has no value, which let cold readings past the
            // coolant check.
            let came = usual_interval(&group.seconds);
            let step = if rate > 0.0 && came <= HOLD_SECONDS / 2.0 {
                1.0 / rate
            } else {
                came
            }
            .max(self.duration / MAX_GRID as f64);
            let trace = Trace::new(grid(&group.seconds, &values, step, self.duration), step);
            self.traces.insert(index, trace);
            return;
        }
        let Some(step) = self.seconds_per_sample(index) else {
            return;
        };
        let Some(document) = &self.document else {
            return;
        };
        let channel = &document.channels()[index];
        let values = (0..channel.sample_count())
            .map(|sample| {
                let valid = channel.validity_at(sample) != Some(SourceValidity::NativeInvalid);
                match channel.numeric_at(sample) {
                    Some(NumericValue::Finite(value)) if valid => value as f32,
                    _ => f32::NAN,
                }
            })
            .collect();
        self.traces.insert(index, Trace::new(values, step));
    }

    pub fn trace_of(&self, index: usize) -> Option<&Trace> {
        self.traces.get(&index)
    }

    /// Show the channels a tuner checks first, when the log has them.
    /// The channel whose name is exactly these words, else the first whose
    /// name contains them all.
    ///
    /// MegaSquirt, rusEFI and Haltech logs call the same things by short
    /// names (`RPM`, `MAP`, `CLT`). When nothing answers to the full name,
    /// the short ones in `OTHER_NAMES` are tried.
    pub fn find(&self, wanted: &[&str]) -> Option<usize> {
        let named: Vec<Vec<String>> = self
            .channels
            .iter()
            .map(|channel| words(&channel.name))
            .collect();
        let look = |wanted: &[&str]| {
            named
                .iter()
                .position(|name| name.iter().map(String::as_str).eq(wanted.iter().copied()))
                .or_else(|| {
                    named.iter().position(|name| {
                        wanted
                            .iter()
                            .all(|word| name.iter().any(|part| part == word))
                    })
                })
        };
        look(wanted).or_else(|| {
            OTHER_NAMES
                .iter()
                .filter(|(full, _)| *full == wanted)
                .flat_map(|(_, others)| others.iter())
                .find_map(|other| match other {
                    // A short name has to be the whole name: `Lambda`, not
                    // `Target Lambda`.
                    [one] => named
                        .iter()
                        .position(|name| name.len() == 1 && name[0] == *one),
                    several => look(several),
                })
        })
    }

    /// Read a channel's samples if they are not in memory yet.
    pub fn ensure(&mut self, index: usize) -> Option<&Trace> {
        self.trace(index);
        self.traces.get(&index)
    }

    pub fn show_overview(&mut self) {
        let mut chosen = Vec::new();
        for wanted in OVERVIEW {
            // A looser name is not wanted once a channel already answers it.
            let answered = chosen.iter().any(|index: &usize| {
                let name = self.channels[*index].name.to_lowercase();
                wanted.iter().all(|word| name.contains(word))
            });
            if !answered && let Some(index) = self.find(wanted) {
                chosen.push(index);
            }
        }
        if chosen.is_empty() {
            chosen.extend(0..self.channels.len().min(4));
        }
        self.shown.clear();
        for index in chosen {
            self.toggle(index);
        }
    }

    pub fn is_shown(&self, index: usize) -> bool {
        self.shown.contains(&index)
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(position) = self.shown.iter().position(|shown| *shown == index) {
            self.shown.remove(position);
        } else if index < self.channels.len() {
            self.trace(index);
            if self.traces.contains_key(&index) {
                self.shown.push(index);
            }
        }
    }

    pub fn height(&self, index: usize) -> f32 {
        self.heights.get(&index).copied().unwrap_or(DEFAULT_HEIGHT)
    }

    pub fn resize(&mut self, index: usize, height: f32) {
        self.heights
            .insert(index, height.clamp(MIN_HEIGHT, MAX_HEIGHT));
    }

    pub fn fit_all(&mut self) {
        self.view = (0.0, self.duration.max(MIN_SPAN));
    }

    /// Show a stretch of the log with a little room either side, and put
    /// the cursor at its start.
    pub fn show_stretch(&mut self, from: f64, to: f64) {
        let pad = ((to - from) * 0.15).max(0.5);
        self.set_view(from - pad, to - from + pad * 2.0);
        self.cursor = Some(from);
    }

    /// Add a channel whose readings were worked out elsewhere, or put new
    /// readings in the one already here by that name. Returns its place.
    pub fn set_worked_out(&mut self, name: &str, unit: &str, values: Vec<f32>, step: f64) -> usize {
        let index = match self
            .channels
            .iter()
            .position(|channel| channel.name == name)
        {
            Some(index) => index,
            None => {
                self.channels.push(ChannelInfo {
                    name: name.to_owned(),
                    unit: unit.to_owned(),
                    states: Vec::new(),
                });
                self.channels.len() - 1
            }
        };
        self.channels[index].unit = unit.to_owned();
        self.traces.insert(index, Trace::new(values, step));
        index
    }

    fn set_view(&mut self, start: f64, span: f64) {
        let total = self.duration.max(MIN_SPAN);
        let span = span.clamp(MIN_SPAN.min(total), total);
        let start = start.clamp(0.0, total - span);
        self.view = (start, start + span);
    }

    /// Zoom by a factor about a time, keeping that time under the pointer.
    pub fn zoom_at(&mut self, seconds: f64, factor: f64) {
        let (from, to) = self.view;
        let span = to - from;
        let fraction = ((seconds - from) / span).clamp(0.0, 1.0);
        let total = self.duration.max(MIN_SPAN);
        let next = (span * factor).clamp(MIN_SPAN.min(total), total);
        self.set_view(seconds - fraction * next, next);
    }

    pub fn pan(&mut self, seconds: f64) {
        let (from, to) = self.view;
        self.set_view(from + seconds, to - from);
    }

    /// Centre the view on a time without changing the zoom.
    /// Move the cursor by a fraction of the visible span, bringing the view
    /// along when the cursor would leave it. With no cursor, start mid-view.
    /// Add channels worked out from this log's own. One already in the log
    /// by that name is left as it is, and one whose formula cannot be read
    /// or names no channel here is left out.
    /// The spread between exhaust temperatures, when two or more of them
    /// are fitted: one that never changes through the log is not.
    pub fn exhaust_spread(&mut self) -> Option<crate::watch::Calculated> {
        let names: Vec<String> = self.channels.iter().map(|c| c.name.clone()).collect();
        let family = crate::watch::numbered_family(&names, &["exhaust", "temp"], &|_| true);
        let fitted: Vec<usize> = family
            .into_iter()
            .filter(|index| {
                self.ensure(*index).is_some_and(|trace| {
                    let mut first = None;
                    (0..trace.len())
                        .filter_map(|sample| trace.sample(sample))
                        .any(|value| *first.get_or_insert(value) != value)
                })
            })
            .collect();
        let mut spread = crate::watch::exhaust_spread(&names, &|index| fitted.contains(&index))?;
        if let Some(unit) = fitted
            .first()
            .map(|index| self.channels[*index].unit.clone())
        {
            spread.unit = unit;
        }
        Some(spread)
    }

    pub fn add_calculated(&mut self, list: &[crate::watch::Calculated]) {
        let names: Vec<String> = self.channels.iter().map(|c| c.name.clone()).collect();
        for one in list {
            if crate::watch::channel_named(&names, &one.name).is_some() {
                continue;
            }
            let Ok(formula) = crate::watch::Formula::read(&one.formula) else {
                continue;
            };
            let sources: Vec<Option<usize>> = formula
                .channels
                .iter()
                .map(|name| crate::watch::channel_named(&names, name))
                .collect();
            if sources.iter().any(Option::is_none) {
                continue;
            }
            self.calculated
                .push((self.channels.len(), formula, sources));
            self.channels.push(ChannelInfo {
                name: one.name.clone(),
                unit: one.unit.clone(),
                states: Vec::new(),
            });
        }
    }

    /// Open or close the scatter plot, choosing likely channels the first time.
    pub fn toggle_scatter(&mut self) {
        self.scatter.open = !self.scatter.open;
        if self.scatter.open && !std::mem::replace(&mut self.scatter.guessed, true) {
            self.scatter.x = self.find(&["engine", "speed"]);
            self.scatter.y = [
                &["exhaust", "lambda"][..],
                &["lambda"],
                &["inlet", "manifold", "pressure"],
            ]
            .iter()
            .find_map(|words| self.find(words))
            .filter(|found| Some(*found) != self.scatter.x);
        }
    }

    /// The scatter plot's points over the visible stretch of time: at most
    /// `limit` of them, evenly spaced, leaving out moments where a channel
    /// has no reading.
    pub fn scatter_points(&mut self, limit: usize) -> Vec<Point> {
        let (Some(x), Some(y)) = (self.scatter.x, self.scatter.y) else {
            return Vec::new();
        };
        let colour = self.scatter.colour;
        for index in [Some(x), Some(y), colour].into_iter().flatten() {
            self.trace(index);
        }
        let (Some(x), Some(y)) = (self.traces.get(&x), self.traces.get(&y)) else {
            return Vec::new();
        };
        let colour = colour.and_then(|index| self.traces.get(&index));
        let (from, to) = self.view;
        let step = x
            .step()
            .min(y.step())
            .max((to - from) / limit.max(1) as f64)
            .max(1e-6);
        let count = ((to - from) / step) as usize;
        (0..=count)
            .filter_map(|index| {
                let seconds = from + index as f64 * step;
                let shade = match colour {
                    Some(trace) => Some(trace.value_at(seconds)?),
                    None => None,
                };
                Some(Point {
                    seconds,
                    x: x.value_at(seconds)?,
                    y: y.value_at(seconds)?,
                    colour: shade,
                })
            })
            .filter(|point| {
                point.x.is_finite()
                    && point.y.is_finite()
                    && point.colour.is_none_or(f32::is_finite)
            })
            .collect()
    }

    /// Look through the whole log for moments an alarm would have tripped
    /// and mark each. Returns how many were found, and the alarms whose
    /// channels this log does not have.
    pub fn check_alarms(&mut self, alarms: &[crate::watch::Alarm]) -> (usize, Vec<String>) {
        const EVERY: f64 = 0.05;
        const NOTE: &str = "Alarm check: ";
        self.markers.retain(|(_, note)| !note.starts_with(NOTE));
        let names: Vec<String> = self.channels.iter().map(|c| c.name.clone()).collect();
        let mut found = 0;
        let mut missing = Vec::new();
        for alarm in alarms.iter().filter(|alarm| alarm.enabled) {
            let used: Vec<Option<usize>> = std::iter::once(&alarm.limit)
                .chain(&alarm.only_when)
                .map(|limit| crate::watch::channel_named(&names, &limit.channel))
                .collect();
            if used.iter().any(Option::is_none) {
                missing.push(alarm.words());
                continue;
            }
            let used: Vec<usize> = used.into_iter().flatten().collect();
            for channel in &used {
                self.trace(*channel);
            }
            let armed = crate::watch::Armed::new(alarm, &names);
            let mut latest = vec![f32::NAN; names.len()];
            let mut was = false;
            let steps = (self.duration / EVERY) as usize;
            for step in 0..=steps {
                let time = step as f64 * EVERY;
                for channel in &used {
                    latest[*channel] = self
                        .traces
                        .get(channel)
                        .and_then(|trace| trace.value_at(time))
                        .unwrap_or(f32::NAN);
                }
                let now = armed.tripped(&latest);
                if let Some(value) = now
                    && !was
                {
                    let places = if value.abs() >= 100.0 { 0 } else { 2 };
                    self.markers
                        .push((time, format!("{NOTE}{} ({value:.places$})", alarm.words())));
                    found += 1;
                }
                was = now.is_some();
            }
        }
        self.markers.sort_by(|a, b| a.0.total_cmp(&b.0));
        (found, missing)
    }

    /// Put the cursor on the next marker, or the one before, and bring it
    /// into view. Returns the marker's note.
    pub fn step_marker(&mut self, forward: bool) -> Option<String> {
        let (from, to) = self.view;
        let now = self.cursor.unwrap_or(if forward { from } else { to });
        let (time, note) = if forward {
            self.markers.iter().find(|(time, _)| *time > now + 1e-6)
        } else {
            self.markers
                .iter()
                .rev()
                .find(|(time, _)| *time < now - 1e-6)
        }?
        .clone();
        self.cursor = Some(time);
        if !(from..=to).contains(&time) {
            self.pan(time - (from + to) / 2.0);
        }
        Some(note)
    }

    pub fn step_cursor(&mut self, fraction: f64) {
        let (from, to) = self.view;
        let span = to - from;
        let now = self
            .cursor
            .filter(|time| (from..=to).contains(time))
            .unwrap_or((from + to) / 2.0);
        let next = (now + span * fraction).clamp(0.0, self.duration);
        self.cursor = Some(next);
        if next < from {
            self.pan(next - from);
        } else if next > to {
            self.pan(next - to);
        }
    }

    /// The pull in the time shown: when its biggest climb in engine speed
    /// starts and tops out. Two pulls only line up on the way up, so the
    /// run-up before and the way back down after are left out. `None`
    /// without an engine speed channel or without any climb.
    pub fn pull_window(&mut self) -> Option<(f64, f64)> {
        let speed = self.find(&["engine", "speed"])?;
        self.trace(speed);
        let speed = self.traces.get(&speed)?;
        let (from, to) = self.view;
        let step = speed.step().max((to - from) / RUN_POINTS as f64).max(1e-6);
        let read: Vec<(f64, f32)> = (0..=((to - from) / step) as usize)
            .filter_map(|index| {
                let seconds = from + index as f64 * step;
                Some((seconds, speed.value_at(seconds).filter(|v| v.is_finite())?))
            })
            .collect();
        let speeds: Vec<f32> = read.iter().map(|(_, speed)| *speed).collect();
        let (low, high) = biggest_climb(&speeds)?;
        Some((read[low].0, read[high].0))
    }

    /// One channel over a pull, as one reading for each step of engine
    /// speed, slowest first.
    pub fn pull_points(&mut self, channel: usize, window: (f64, f64)) -> Vec<(f32, f32)> {
        let Some(speed) = self.find(&["engine", "speed"]) else {
            return Vec::new();
        };
        self.trace(speed);
        self.trace(channel);
        let (Some(speed), Some(trace)) = (self.traces.get(&speed), self.traces.get(&channel))
        else {
            return Vec::new();
        };
        let (from, to) = window;
        let step = trace.step().max((to - from) / RUN_POINTS as f64).max(1e-6);
        let read: Vec<(f32, f32)> = (0..=((to - from) / step) as usize)
            .filter_map(|index| {
                let seconds = from + index as f64 * step;
                Some((speed.value_at(seconds)?, trace.value_at(seconds)?))
            })
            // A calculated channel can have moments it cannot be worked out.
            .filter(|(speed, value)| speed.is_finite() && value.is_finite())
            .collect();
        in_steps(&read)
    }

    /// Remember the time shown, every channel that has readings in it,
    /// to compare another pull with.
    pub fn keep_run(&mut self) -> Result<Run, String> {
        let Some(speed) = self.find(&["engine", "speed"]) else {
            return Err(
                "A run is kept against engine speed, and this log has no engine speed channel."
                    .to_owned(),
            );
        };
        let Some(window) = self.pull_window() else {
            return Err(
                "Engine speed does not climb in the time shown, so there is no pull to keep."
                    .to_owned(),
            );
        };
        let mut channels = Vec::new();
        for index in 0..self.channels.len() {
            if index == speed {
                continue;
            }
            let points = self.pull_points(index, window);
            // A channel that never moves over the run says nothing.
            if points.windows(2).any(|pair| pair[0].1 != pair[1].1) {
                channels.push(RunChannel {
                    name: self.channels[index].name.clone(),
                    unit: self.channels[index].unit.clone(),
                    points,
                });
            }
        }
        if channels.is_empty() {
            return Err(
                "Nothing changes in the time shown, so there is no run to keep.".to_owned(),
            );
        }
        Ok(Run {
            label: format!(
                "{}, {} to {}",
                self.name,
                clock(window.0, true),
                clock(window.1, true)
            ),
            channels,
        })
    }

    /// Run the health check, or put its lines away again.
    pub fn toggle_health(&mut self) {
        self.health = match self.health.take() {
            Some(_) => None,
            None => Some(crate::health::check(self)),
        };
    }

    /// Put the cursor on a moment, bring it into view, and show a channel
    /// there if it is not already on screen.
    pub fn go_to(&mut self, seconds: f64, channel: Option<usize>) {
        self.cursor = Some(seconds);
        if seconds < self.view.0 || seconds > self.view.1 {
            self.centre_on(seconds);
        }
        if let Some(channel) = channel
            && !self.is_shown(channel)
        {
            self.toggle(channel);
        }
    }

    pub fn centre_on(&mut self, seconds: f64) {
        let span = self.view.1 - self.view.0;
        self.set_view(seconds - span / 2.0, span);
    }

    /// Jump to the next or previous drive, showing all of it.
    pub fn step_drive(&mut self, forward: bool) {
        let middle = (self.view.0 + self.view.1) / 2.0;
        let target = if forward {
            self.drives.iter().find(|drive| drive.0 > middle + 1e-9)
        } else {
            self.drives
                .iter()
                .rev()
                .find(|drive| drive.1 < middle - 1e-9)
        };
        if let Some((start, end)) = target.copied() {
            let pad = ((end - start) * 0.05).max(1.0);
            self.set_view(start - pad, end - start + pad * 2.0);
        }
    }

    /// Channels matching Find: the graphed ones first, then by name.
    pub fn visible_channels(&self) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let mut found: Vec<usize> = (0..self.channels.len())
            .filter(|index| {
                query.is_empty() || self.channels[*index].name.to_lowercase().contains(&query)
            })
            .collect();
        found.sort_by_key(|index| {
            let place = self.shown.iter().position(|shown| shown == index);
            (
                place.is_none(),
                place,
                self.channels[*index].name.to_lowercase(),
            )
        });
        found
    }
}

#[cfg(test)]
impl LogView {
    /// A log made of plain lists of readings, for tests: each channel's
    /// name, unit and readings, all `step` seconds apart.
    pub(crate) fn of_readings(
        name: &str,
        step: f64,
        channels: Vec<(&str, &str, Vec<f32>)>,
    ) -> Self {
        let mut view = Self::empty(name.to_owned(), Vec::new(), None);
        let longest = channels.iter().map(|(_, _, values)| values.len()).max();
        view.duration = longest.unwrap_or(0) as f64 * step;
        for (name, unit, values) in channels {
            view.set_worked_out(name, unit, values, step);
        }
        view.fit_all();
        view
    }
}

/// `h:mm:ss`, with tenths when `fine`.
pub fn clock(seconds: f64, fine: bool) -> String {
    let whole = seconds.max(0.0).floor();
    let (hours, minutes, secs) = (
        (whole / 3600.0) as u64,
        ((whole % 3600.0) / 60.0) as u64,
        (whole % 60.0) as u64,
    );
    let tenths = ((seconds.max(0.0) - whole) * 10.0) as u64;
    if fine {
        format!("{hours}:{minutes:02}:{secs:02}.{tenths}")
    } else {
        format!("{hours}:{minutes:02}:{secs:02}")
    }
}

#[cfg(test)]
#[path = "../../core/tests/support/synthetic_ld.rs"]
mod synthetic;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use synthetic::{ChannelSpec, build};

    #[test]
    fn a_recorded_channel_that_came_slower_than_its_rate_has_no_holes() {
        use ecuworkbench_core::ecu::live::{Capture, CaptureGroup, LiveChannel};
        let channel = |name: &str, rate_hz: f64| LiveChannel {
            name: name.to_owned(),
            unit: "C".to_owned(),
            rate_hz,
            states: Vec::new(),
        };
        // Said to come ten times a second; recorded once a second, as a
        // real M130's slower list was. The other came as said.
        let capture = Capture {
            source: "made up".to_owned(),
            channels: vec![channel("Coolant Temperature", 10.0), channel("Quick", 10.0)],
            groups: vec![
                CaptureGroup {
                    first: 0,
                    width: 1,
                    seconds: (0..20).map(f64::from).collect(),
                    values: (0..20).map(|at| 30.0 + at as f32).collect(),
                },
                CaptureGroup {
                    first: 1,
                    width: 1,
                    seconds: (0..200).map(|at| f64::from(at) / 10.0).collect(),
                    values: vec![1.0; 200],
                },
            ],
            markers: Vec::new(),
            duration: 19.9,
            cut_short: false,
        };
        let mut log = LogView::from_capture(capture, "made up".to_owned()).unwrap();
        let slow = log.ensure(0).unwrap().clone();
        for tenth in 0..190 {
            let seconds = f64::from(tenth) / 10.0;
            let value = slow.value_at(seconds);
            assert!(
                value.is_some_and(|value| (30.0..=50.0).contains(&value)),
                "no coolant temperature at {seconds} s: {value:?}"
            );
        }
        assert!((log.ensure(1).unwrap().step() - 0.1).abs() < 1e-9);
    }

    #[test]
    fn a_locked_haltech_log_is_known_by_its_name_or_its_first_letters() {
        let folder = std::env::temp_dir().join(format!("unitune-locked-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let named = folder.join("PCLog.hlgzip");
        let renamed = folder.join("PCLog.bin");
        let other = folder.join("other.bin");
        std::fs::write(&named, b"anything").unwrap();
        std::fs::write(&renamed, b"HEPS\0\x10\0\0\0rest").unwrap();
        std::fs::write(&other, b"%DataLog%").unwrap();
        assert!(is_locked_haltech_log(&named));
        assert!(is_locked_haltech_log(&renamed));
        assert!(!is_locked_haltech_log(&other));
        assert!(LOCKED_HALTECH_LOG.contains("CSV"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_megasquirt_log_gets_lambda_and_a_trim_the_tools_can_read() {
        let field = |name: &str, unit: &str, value: f32| crate::mlg::Field {
            name: name.to_owned(),
            unit: unit.to_owned(),
            values: vec![value; 3],
        };
        let mut fields = vec![
            field("RPM", "rpm", 3000.0),
            field("AFR", "AFR", 13.23),
            field("AFR 1 Target", "AFR", 14.7),
            field("EGO cor1", "%", 104.0),
        ];
        let said = worked_out_for_megasquirt(&mut fields).unwrap();
        assert!(said.contains("Lambda, Lambda Target, Fuel Closed Loop Trim"));
        let view =
            LogView::from_readings("ms".into(), &[0.0, 0.1, 0.2], fields, String::new()).unwrap();
        let value = |wanted: &[&str]| {
            let index = view.find(wanted).unwrap();
            (
                view.channels[index].name.clone(),
                view.trace_of(index).unwrap().values[0],
            )
        };
        let (name, lambda) = value(&["exhaust", "lambda"]);
        assert_eq!(name, "Lambda");
        assert!((lambda - 0.9).abs() < 1e-4);
        let (name, aim) = value(&["fuel", "mixture", "aim"]);
        assert_eq!(name, "Lambda Target");
        assert!((aim - 1.0).abs() < 1e-4);
        let (name, trim) = value(&["fuel", "closed", "loop", "trim"]);
        assert_eq!(name, "Fuel Closed Loop Trim");
        assert!((trim - 4.0).abs() < 1e-4);

        // A log that already speaks lambda is left as it is.
        let mut already = vec![field("Lambda", "", 0.9), field("AFR", "AFR", 13.2)];
        assert!(worked_out_for_megasquirt(&mut already).is_none());
        assert_eq!(already.len(), 2);
    }

    #[test]
    fn a_megasquirt_or_rusefi_log_says_when_fuel_was_cut() {
        let field = |name: &str, values: &[f32]| crate::mlg::Field {
            name: name.to_owned(),
            unit: String::new(),
            values: values.to_vec(),
        };
        let cut = |fields: &[crate::mlg::Field]| {
            fields
                .iter()
                .find(|field| field.name == "Fuel Cut State")
                .map(|field| field.values.clone())
        };
        // MegaSquirt: the lowest bit of Status3, whatever its other bits say.
        let mut megasquirt = vec![
            field("Lambda", &[1.0; 5]),
            field("Status3", &[0.0, 1.0, 2.0, 35.0, 34.0]),
        ];
        let said = worked_out_for_megasquirt(&mut megasquirt).unwrap();
        assert!(said.contains("Fuel Cut State"), "{said}");
        assert_eq!(cut(&megasquirt).unwrap(), [0.0, 1.0, 0.0, 1.0, 0.0]);
        // The review finds it by the name it looks for on any ECU.
        let view = LogView::from_readings(
            "ms".into(),
            &[0.0, 0.1, 0.2, 0.3, 0.4],
            megasquirt,
            String::new(),
        )
        .unwrap();
        let index = view.find(&["fuel", "cut", "state"]).unwrap();
        assert_eq!(view.channels[index].name, "Fuel Cut State");

        // rusEFI: its reason code, and 100 more for a cut on the overrun.
        let mut rusefi = vec![
            field("Lambda", &[1.0; 4]),
            field("Fuel: Cut Code", &[0.0, 3.0, 0.0, 0.0]),
            field("dfcoActive", &[0.0, 0.0, 1.0, 0.0]),
        ];
        worked_out_for_megasquirt(&mut rusefi).unwrap();
        assert_eq!(cut(&rusefi).unwrap(), [0.0, 3.0, 100.0, 0.0]);

        // A Speeduino log has neither, and nothing is made up for it.
        let mut speeduino = vec![field("Lambda", &[1.0; 2]), field("Boost cut", &[0.0; 2])];
        assert!(worked_out_for_megasquirt(&mut speeduino).is_none());
        assert!(cut(&speeduino).is_none());
    }

    #[test]
    fn a_channel_is_found_by_the_short_name_other_ecus_give_it() {
        let flat = vec![1.0; 4];
        // A MegaSquirt log: RPM, MAP, CLT, and Lambda beside Lambda Target.
        let megasquirt = LogView::of_readings(
            "ms",
            0.1,
            vec![
                ("Lambda Target", "", flat.clone()),
                ("RPM", "rpm", flat.clone()),
                ("MAP", "kpa", flat.clone()),
                ("CLT", "", flat.clone()),
                ("Lambda", "", flat.clone()),
            ],
        );
        assert_eq!(megasquirt.find(&["engine", "speed"]), Some(1));
        assert_eq!(megasquirt.find(&["inlet", "manifold", "pressure"]), Some(2));
        assert_eq!(megasquirt.find(&["coolant", "temperature"]), Some(3));
        assert_eq!(megasquirt.find(&["exhaust", "lambda"]), Some(4));
        assert_eq!(megasquirt.find(&["fuel", "mixture", "aim"]), Some(0));
        // A Haltech log has no channel called just Lambda: the measured one
        // is the wideband, never the target.
        let haltech = LogView::of_readings(
            "haltech",
            0.1,
            vec![
                ("Target Lambda", "LA", flat.clone()),
                ("Wideband O2 1", "LA", flat.clone()),
                ("Wideband O2 Overall", "LA", flat.clone()),
                ("Intake Air Temperature", "C", flat.clone()),
            ],
        );
        assert_eq!(haltech.find(&["exhaust", "lambda"]), Some(2));
        assert_eq!(haltech.find(&["inlet", "air", "temperature"]), Some(3));
        // The full name still wins where a log has it.
        let motec = LogView::of_readings(
            "motec",
            0.1,
            vec![("RPM", "", flat.clone()), ("Engine Speed", "rpm", flat)],
        );
        assert_eq!(motec.find(&["engine", "speed"]), Some(1));
    }

    #[test]
    fn an_ld_log_becomes_a_unilog_beside_it_with_live_names_and_named_states() {
        let folder = std::env::temp_dir().join(format!("unitune-ld-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let ld = folder.join("S1_12345.ld");
        let bytes = synthetic::build_with_states(
            &[
                ChannelSpec {
                    name: "Exhaust.Lambda",
                    unit: "LA",
                    rate: 10,
                    tag: 7,
                    samples: [0.98f32, 1.0, 1.02].map(f32::to_bits).to_vec(),
                    markers: vec![(0, 0), (1, 0)],
                },
                ChannelSpec {
                    name: "Fuel.Closed Loop.Enable",
                    unit: "",
                    rate: 1,
                    tag: 3,
                    samples: vec![1],
                    markers: vec![(0, 0), (1, 0)],
                },
            ],
            &[(501, &[(0, "Disabled"), (1, "Enabled")])],
        );
        std::fs::write(&ld, &bytes).unwrap();

        // Opened as it is, the log names its states too.
        let direct = LogView::open(&ld).unwrap();
        assert_eq!(direct.channels[1].state(1.0), Some("Enabled"));

        let (out, made) = LogView::from_ld_files(std::slice::from_ref(&ld));
        let view = made.unwrap();
        assert_eq!(out, folder.join("S1_12345.unilog"));
        assert_eq!(
            view.note,
            "Made from S1_12345.ld, beside it: 2 channels, 1 with named states."
        );
        assert!(view.warning.is_none());
        let names: Vec<&str> = view.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Exhaust Lambda", "Fuel Closed Loop Enable"]);
        assert_eq!(view.find(&["exhaust", "lambda"]), Some(0));
        assert_eq!(
            crate::review::closed_loop_channel(&view),
            Some((1, 1.0)),
            "the review's closed-loop box finds it by its state's name"
        );
        // A second go never writes over the first, and the .ld is as it was.
        let (again, _) = LogView::from_ld_files(&[ld.clone(), folder.join("missing.ld")]);
        assert_eq!(again, folder.join("S1_12345 2.unilog"));
        assert_eq!(std::fs::read(&ld).unwrap(), bytes);
        // What could not be made is said, and nothing is left of it.
        std::fs::write(folder.join("table.csv"), "not a log").unwrap();
        let (_, refused) = LogView::from_ld_files(&[folder.join("table.csv")]);
        let refused = refused.err().expect("a CSV is not an .ld log");
        assert!(refused.starts_with("Not made: table.csv: "), "{refused}");
        assert!(!folder.join("table.unilog").exists());

        // As the Logs screen's button does it: in the background, then the
        // log made is the one on the screen.
        let mut app = crate::model::App::new(None);
        app.start_ld_to_unilog(vec![ld.clone()]);
        let started = std::time::Instant::now();
        while app.loading.is_some() && started.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            app.poll();
        }
        assert_eq!(app.error, "");
        assert_eq!(app.log_path, Some(folder.join("S1_12345 3.unilog")));
        assert_eq!(
            app.message,
            "Loaded S1_12345 3.unilog. Made from S1_12345.ld, beside it: 2 channels, 1 with named states."
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    pub(crate) fn view() -> LogView {
        // 100 s at 10 Hz with an invalid stretch from 40 s to 60 s.
        let speed: Vec<u32> = (0..1000).map(|i| (1000.0 + i as f32).to_bits()).collect();
        let slow: Vec<u32> = (0..100)
            .map(|i| (80.0 + (i % 7) as f32).to_bits())
            .collect();
        let bytes = build(&[
            ChannelSpec {
                name: "Engine.Speed",
                unit: "rpm",
                rate: 10,
                tag: 7,
                samples: speed,
                markers: vec![(0, 0), (1, 1), (0, 400), (1, 600)],
            },
            ChannelSpec {
                name: "Coolant.Temperature",
                unit: "C",
                rate: 1,
                tag: 7,
                samples: slow,
                markers: vec![(0, 0), (1, 1)],
            },
            ChannelSpec {
                name: "Engine.Speed.Limit",
                unit: "rpm",
                rate: 1,
                tag: 7,
                samples: vec![7000f32.to_bits(); 100],
                markers: vec![(0, 0), (1, 1)],
            },
        ]);
        LogView::new(
            LogDocument::from_motec_ld(&bytes, "SYNTHETIC.ld").unwrap(),
            "SYNTHETIC.ld".into(),
        )
    }

    #[test]
    fn the_health_check_finds_the_worst_moments_and_goes_to_them() {
        use crate::health::Level;
        let mut view = view();
        view.toggle_health();
        let lines = view.health.clone().unwrap();
        let line = |start: &str| {
            let found = lines.iter().find(|line| line.title.starts_with(start));
            found
                .unwrap_or_else(|| panic!("no line starting {start:?} in {lines:#?}"))
                .clone()
        };
        let speed = line("Highest engine speed");
        assert_eq!(speed.title, "Highest engine speed 1999 rpm");
        assert_eq!(speed.level, Level::Fine);
        let coolant = line("Hottest coolant");
        assert_eq!(
            (coolant.title.as_str(), coolant.level),
            ("Hottest coolant 86 C", Level::Fine)
        );
        // Going to a line puts the cursor there and shows its channel.
        let channel = coolant.channel.unwrap();
        view.shown.retain(|shown| *shown != channel);
        view.view = (0.0, 5.0);
        let seconds = speed.seconds.unwrap();
        view.go_to(seconds, Some(channel));
        assert_eq!(view.cursor, Some(seconds));
        assert!(view.view.0 <= seconds && seconds <= view.view.1);
        assert!(view.is_shown(channel));
        view.toggle_health();
        assert!(view.health.is_none());
    }

    #[test]
    fn a_run_is_kept_against_engine_speed_for_laying_over_another() {
        let mut view = view();
        view.view = (10.0, 20.0);
        let run = view.keep_run().unwrap();
        assert!(
            run.label.starts_with(&view.name) && run.label.contains(" to "),
            "{}",
            run.label
        );
        assert!(run.channel("engine.speed").is_none(), "speed is the axis");
        let coolant = run.channel("COOLANT.TEMPERATURE").unwrap();
        // One reading for each 50 rpm, from 1,100 to 1,200.
        let speeds: Vec<f32> = coolant.points.iter().map(|point| point.0).collect();
        assert_eq!(speeds, [1100.0, 1150.0, 1200.0]);
        assert!(
            coolant
                .points
                .iter()
                .all(|point| (80.0..=86.0).contains(&point.1))
        );
        // The same stretch read again matches what was kept.
        let index = view.find(&["coolant", "temperature"]).unwrap();
        let window = view.pull_window().unwrap();
        assert_eq!(window, (10.0, 20.0), "speed climbs all the way through");
        assert_eq!(view.pull_points(index, window), coolant.points);

        // A pull is the biggest climb: the run-up before it, a gear
        // change, and the way back down are all left out.
        let speeds = [
            3000.0, 2000.0, 1990.0, 2500.0, 2450.0, 5000.0, 4000.0, 4600.0, 4100.0,
        ];
        assert_eq!(biggest_climb(&speeds), Some((2, 5)));
        assert_eq!(
            biggest_climb(&[3000.0, 2500.0, 2000.0]),
            None,
            "never climbs"
        );
        assert_eq!(biggest_climb(&[]), None);
        assert_eq!(
            in_steps(&[(2000.0, 2.0), (2020.0, 4.0), (2480.0, 7.0), (2500.0, 5.0)]),
            [(2000.0, 3.0), (2500.0, 6.0)],
            "2,020 joins 2,000 and 2,480 joins 2,500"
        );
    }

    #[test]
    fn a_scatter_plot_pairs_two_channels_over_the_visible_time() {
        let mut view = view();
        view.toggle_scatter();
        assert_eq!(view.scatter.x, view.find(&["engine", "speed"]));
        assert_eq!(view.scatter.y, None, "nothing likely in this log");
        assert!(view.scatter_points(100).is_empty());
        view.scatter.y = view.find(&["coolant", "temperature"]);
        view.view = (10.0, 20.0);
        let points = view.scatter_points(50);
        assert!((40..=51).contains(&points.len()), "{}", points.len());
        let first = points[0];
        assert_eq!((first.seconds, first.x, first.colour), (10.0, 1100.0, None));
        assert!((80.0..=86.0).contains(&first.y));
        assert!(
            points
                .iter()
                .all(|point| (10.0..=20.0).contains(&point.seconds))
        );
        view.scatter.colour = view.scatter.x;
        assert_eq!(view.scatter_points(50)[0].colour, Some(1100.0));
    }

    #[test]
    fn an_opened_log_gets_calculated_channels_and_an_alarm_check() {
        use crate::watch::{Alarm, Calculated, Limit};
        let mut view = view();
        let before = view.channels.len();
        let made = |name: &str, formula: &str| Calculated {
            name: name.into(),
            unit: "rpm".into(),
            formula: formula.into(),
        };
        view.add_calculated(&[
            made("Twice", "[Engine.Speed] * 2"),
            made("Lost", "[Not Here] + 1"),
        ]);
        assert_eq!(
            view.channels.len(),
            before + 1,
            "only what the log can feed"
        );
        let twice = view.ensure(before).unwrap();
        assert_eq!(twice.value_at(10.0), Some(2200.0));
        let limit = |channel: &str, value: f32| Limit {
            channel: channel.into(),
            above: true,
            value,
        };
        let alarms = [
            Alarm {
                enabled: true,
                limit: limit("Twice", 3000.0),
                only_when: None,
            },
            Alarm {
                enabled: true,
                limit: limit("Oil Pressure", 1.0),
                only_when: None,
            },
        ];
        let (found, missing) = view.check_alarms(&alarms);
        assert_eq!(found, 1, "{:?}", view.markers);
        assert_eq!(missing.len(), 1);
        let (time, note) = view.markers[0].clone();
        let twice = view.trace_of(before).unwrap();
        assert!(twice.value_at(time).unwrap() > 3000.0, "{time}");
        assert!(
            twice
                .value_at(time - 0.2)
                .is_none_or(|value| value <= 3000.0)
        );
        assert!(note.starts_with("Alarm check: "), "{note}");
        let (again, _) = view.check_alarms(&alarms);
        assert_eq!(
            (again, view.markers.len()),
            (1, 1),
            "checking twice does not pile up"
        );
    }

    #[test]
    fn a_can_dump_becomes_channels_with_gaps_where_the_bus_went_quiet() {
        use ecuworkbench_core::log::can::{CanDocument, DbcDocument};
        let dbc = DbcDocument::from_bytes(
            b"BO_ 1600 General: 8 ECU\n SG_ Engine_Speed : 7|16@0+ (1,0) [0|0] \"rpm\" X\n SG_ Inlet_Air_Temperature : 39|16@0- (0.1,0) [0|0] \"C\" X\n\n",
        )
        .unwrap();
        // 10 Hz for 2 s, silent for 3 s, then 1 s more. ID 7FF is not in the DBC.
        let mut text = String::new();
        let mut frame = |tenth: u32| {
            let rpm = 1000 + tenth * 10;
            text.push_str(&format!(
                "(100.{:01}00000) can0 640#{:04X}000000FA0000\n",
                tenth % 10,
                rpm
            ));
        };
        for tenth in 0..20 {
            frame(tenth);
        }
        let mut text = text.replace("(100.", "(10#.");
        // Rebuild with whole seconds carried properly.
        text.clear();
        for tenth in (0..20).chain(50..60) {
            text.push_str(&format!(
                "({}.{}00000) can0 640#{:04X}000000FA0000\n",
                100 + tenth / 10,
                tenth % 10,
                1000 + tenth * 10
            ));
        }
        text.push_str("(105.950000) can0 7FF#00\n");
        let can =
            CanDocument::from_bytes_with(text.as_bytes(), "drive.log", false, &|| false).unwrap();
        let view = LogView::from_can(&can, &dbc, "drive.log".into()).unwrap();
        let names: Vec<&str> = view.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Engine Speed", "Inlet Air Temperature"]);
        assert_eq!(view.shown, [0, 1], "the overview finds DBC names too");
        assert!(view.note.contains("0x7FF"), "{}", view.note);
        let speed = view.trace_of(0).unwrap();
        assert_eq!(speed.value_at(0.5), Some(1050.0));
        assert_eq!(
            speed.value_at(2.2),
            Some(1190.0),
            "the last value stands briefly"
        );
        assert_eq!(speed.value_at(3.5), None, "a long silence is a gap");
        assert_eq!(speed.value_at(5.5), Some(1550.0));
        assert_eq!(view.trace_of(1).unwrap().value_at(1.0), Some(25.0));
        assert_eq!(view.drives.len(), 2);
    }

    #[test]
    fn overview_picks_the_named_channels_not_lookalikes() {
        let view = view();
        let shown: Vec<&str> = view
            .shown
            .iter()
            .map(|i| view.channels[*i].name.as_str())
            .collect();
        assert_eq!(shown, ["Engine.Speed", "Coolant.Temperature"]);
        assert!((view.duration - 100.0).abs() < 1e-9);
        assert_eq!(view.view, (0.0, 100.0));
    }

    #[test]
    fn envelopes_are_recorded_values_and_invalid_stretches_are_gaps() {
        let view = view();
        let trace = view.trace_of(view.shown[0]).unwrap();
        let whole = trace.envelope(0.0, 100.0, 10);
        assert_eq!(whole.len(), 10);
        assert_eq!(
            whole[1],
            Some((1100.0, 1199.0)),
            "min and max of 10 s to 20 s"
        );
        assert_eq!(whole[4], None, "40 s to 50 s is invalid");
        assert_eq!(whole[5], None);
        assert_eq!(whole[6], Some((1600.0, 1699.0)));
        // Zoomed far in, a column holds the one recorded sample and never interpolates.
        let fine = trace.envelope(20.0, 20.05, 5);
        assert!(fine.iter().all(|column| *column == Some((1200.0, 1200.0))));
        assert_eq!(trace.value_at(20.09), Some(1200.0));
        assert_eq!(trace.value_at(45.0), None);
        assert_eq!(view.drives.len(), 2);
        assert!((view.drives[1].0 - 60.0).abs() < 1e-9);
    }

    #[test]
    fn the_pyramid_matches_a_plain_scan_for_any_range() {
        let values: Vec<f32> = (0..5000)
            .map(|i| {
                if i % 37 == 0 {
                    f32::NAN
                } else {
                    ((i * 7919) % 1000) as f32
                }
            })
            .collect();
        let trace = Trace::new(values.clone(), 0.1);
        for (from, to) in [
            (0, 5000),
            (1, 4999),
            (15, 17),
            (16, 272),
            (255, 4097),
            (4990, 5000),
            (37, 38),
        ] {
            let plain = values[from..to]
                .iter()
                .filter(|value| !value.is_nan())
                .fold(None, |total: Option<(f32, f32)>, value| {
                    Some(total.map_or((*value, *value), |t| (t.0.min(*value), t.1.max(*value))))
                });
            assert_eq!(trace.range(from, to), plain, "{from}..{to}");
        }
    }

    #[test]
    fn zoom_keeps_the_time_under_the_pointer_and_stays_inside_the_log() {
        let mut view = view();
        view.zoom_at(25.0, 0.5);
        let (from, to) = view.view;
        assert!((to - from - 50.0).abs() < 1e-9);
        assert!(
            ((25.0 - from) / (to - from) - 0.25).abs() < 1e-9,
            "25 s stays a quarter of the way across"
        );
        for _ in 0..40 {
            view.zoom_at(25.0, 0.5);
        }
        assert!((view.view.1 - view.view.0 - MIN_SPAN).abs() < 1e-9);
        assert!(view.view.0 <= 25.0 && 25.0 <= view.view.1);
        for _ in 0..40 {
            view.zoom_at(90.0, 2.0);
        }
        assert_eq!(view.view, (0.0, 100.0));
        view.zoom_at(50.0, 0.1);
        view.pan(1000.0);
        assert!((view.view.1 - 100.0).abs() < 1e-9);
        view.step_drive(false);
        assert!(
            view.view.0 <= 0.1 && view.view.1 >= 40.0,
            "the first drive is in view"
        );
    }

    #[test]
    fn any_number_of_channels_can_be_shown_and_resized() {
        let mut view = view();
        view.toggle(2);
        assert_eq!(view.shown.len(), 3);
        view.resize(2, 5000.0);
        assert_eq!(view.height(2), MAX_HEIGHT);
        view.resize(2, 1.0);
        assert_eq!(view.height(2), MIN_HEIGHT);
        assert_eq!(view.height(0), DEFAULT_HEIGHT);
        view.toggle(0);
        assert!(!view.is_shown(0));
        view.query = "limit".into();
        assert_eq!(view.visible_channels(), [2]);
        assert_eq!(clock(3725.4, true), "1:02:05.4");
    }
}
