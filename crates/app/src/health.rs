//! A once-over of a whole log: the worst moment of each thing a tuner
//! checks after a drive, with where it happened.
//!
//! Limits here only decide how a line is marked. Nothing is blocked, and
//! every limit is said in the line it marks.

use crate::{
    logs::{LogView, Trace, clock},
    ui_logs::number,
};

/// How much a line wants looking at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Fine,
    Look,
    Bad,
}

/// One line of the check.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub level: Level,
    pub title: String,
    pub detail: String,
    /// The moment to jump to, and the channel to show there.
    pub seconds: Option<f64>,
    pub channel: Option<usize>,
}

/// The channel whose name is exactly these words, else the first whose
/// name holds them all, as a log finds one.
fn named(names: &[String], wanted: &[&str]) -> Option<usize> {
    let split: Vec<Vec<String>> = names.iter().map(|name| crate::logs::words(name)).collect();
    split
        .iter()
        .position(|name| name.iter().map(String::as_str).eq(wanted.iter().copied()))
        .or_else(|| {
            split.iter().position(|name| {
                wanted
                    .iter()
                    .all(|word| name.iter().any(|part| part == word))
            })
        })
}

/// A look over the sensors with the key on and the engine stopped, when
/// each should read nothing, or the same as its neighbours, and a fault
/// shows before the engine can hide it. `channels` are each live channel's
/// name and unit, and `latest` its newest reading.
pub fn key_on(channels: &[(String, String)], latest: &[f32]) -> Vec<Finding> {
    let names: Vec<String> = channels.iter().map(|(name, _)| name.clone()).collect();
    let read = |wanted: &[&[&str]]| -> Option<(usize, f32)> {
        wanted.iter().find_map(|words| {
            let index = named(&names, words)?;
            let value = *latest.get(index)?;
            value.is_finite().then_some((index, value))
        })
    };
    let unit = |index: usize| channels[index].1.as_str();
    let line = |level, title: String, detail: &str| Finding {
        level,
        title,
        detail: detail.to_owned(),
        seconds: None,
        channel: None,
    };
    let mut lines = Vec::new();
    let Some((_, speed)) = read(&[&["engine", "speed"]]) else {
        return vec![line(
            Level::Look,
            "No engine speed has arrived yet, so the check cannot tell whether the engine is stopped.".to_owned(),
            "",
        )];
    };
    if speed > 50.0 {
        return vec![line(
            Level::Look,
            format!(
                "The engine is running ({speed:.0} rpm). This check is for the key on and the engine stopped."
            ),
            "Stopped, a closed throttle reads nought, manifold pressure reads the air outside and oil pressure reads nothing. Running, none of that holds.",
        )];
    }
    lines.push(line(Level::Fine, "Engine stopped.".to_owned(), ""));

    for (label, wanted) in [
        ("Throttle position", &[&["throttle", "position"][..]][..]),
        (
            "Throttle pedal",
            &[&["throttle", "pedal"][..], &["accelerator"]],
        ),
    ] {
        if let Some((_, value)) = read(wanted).filter(|(index, _)| unit(*index).contains('%')) {
            let level = match value.abs() {
                size if size <= 1.0 => Level::Fine,
                size if size <= 3.0 => Level::Look,
                _ => Level::Bad,
            };
            lines.push(line(
                level,
                format!("{label} reads {value:.1} % with the pedal up."),
                "It should read nought. Marked over 1 %, red over 3 %.",
            ));
        }
    }

    let kpa = |found: Option<(usize, f32)>| {
        found.filter(|(index, _)| unit(*index).eq_ignore_ascii_case("kpa"))
    };
    let ambient = kpa(read(&[
        &["ambient", "pressure"],
        &["barometric", "pressure"],
    ]));
    if let Some((_, manifold)) = kpa(read(&[
        &["inlet", "manifold", "pressure"],
        &["manifold", "pressure"],
    ])) {
        match ambient {
            Some((_, outside)) => {
                let apart = (manifold - outside).abs();
                let level = match apart {
                    apart if apart <= 3.0 => Level::Fine,
                    apart if apart <= 6.0 => Level::Look,
                    _ => Level::Bad,
                };
                lines.push(line(
                    level,
                    format!(
                        "Manifold pressure reads {manifold:.1} kPa and ambient pressure {outside:.1} kPa: {apart:.1} apart."
                    ),
                    "With the engine stopped the manifold is at the pressure of the air outside. Marked over 3 kPa apart, red over 6.",
                ));
            }
            None => {
                let level = if (85.0..=105.0).contains(&manifold) {
                    Level::Fine
                } else {
                    Level::Look
                };
                lines.push(line(
                    level,
                    format!("Manifold pressure reads {manifold:.1} kPa with the engine stopped."),
                    "It should read the air outside: about 101 kPa at sea level, less the higher you are. Marked outside 85 to 105.",
                ));
            }
        }
    }

    if let Some((_, oil)) = kpa(read(&[
        &["engine", "oil", "pressure"],
        &["oil", "pressure"],
    ])) {
        let level = match oil.abs() {
            size if size <= 20.0 => Level::Fine,
            size if size <= 50.0 => Level::Look,
            _ => Level::Bad,
        };
        lines.push(line(
            level,
            format!("Oil pressure reads {oil:.0} kPa with the engine stopped."),
            "It should read nothing. Marked over 20 kPa, red over 50: the sensor, its wiring or its calibration.",
        ));
    }

    if let Some((_, battery)) = read(&[
        &["ecu", "battery", "voltage"],
        &["battery", "voltage"],
        &["battery"],
    ]) {
        let level = match battery {
            volts if volts >= 12.2 => Level::Fine,
            volts if volts >= 11.8 => Level::Look,
            _ => Level::Bad,
        };
        lines.push(line(
            level,
            format!("Battery {battery:.1} V with the engine stopped."),
            "Marked under 12.2 V, red under 11.8: low for cranking.",
        ));
    }

    // Temperatures that share the engine bay: each has to be believable,
    // and on a cold engine they agree.
    let mut temperatures: Vec<(&str, f32)> = Vec::new();
    for (label, wanted) in [
        ("coolant", &[&["coolant", "temperature"][..]][..]),
        (
            "inlet air",
            &[
                &["inlet", "air", "temperature"][..],
                &["air", "temperature"],
            ],
        ),
        (
            "engine oil",
            &[
                &["engine", "oil", "temperature"][..],
                &["oil", "temperature"],
            ],
        ),
    ] {
        let Some((_, value)) = read(wanted).filter(|(index, _)| celsius_unit(unit(*index))) else {
            continue;
        };
        if (-30.0..=130.0).contains(&value) {
            temperatures.push((label, value));
        } else {
            lines.push(line(
                Level::Bad,
                format!("The {label} temperature reads {value:.0} C."),
                "Outside -30 to 130 C. A sensor that is unplugged, or a wire that is broken or shorted, reads like this.",
            ));
        }
    }
    if temperatures.len() >= 2 {
        let lowest = temperatures
            .iter()
            .map(|(_, value)| *value)
            .fold(f32::INFINITY, f32::min);
        let highest = temperatures
            .iter()
            .map(|(_, value)| *value)
            .fold(f32::NEG_INFINITY, f32::max);
        let each: Vec<String> = temperatures
            .iter()
            .map(|(label, value)| format!("{label} {value:.0}"))
            .collect();
        let apart = highest - lowest;
        lines.push(line(
            if apart <= 10.0 { Level::Fine } else { Level::Look },
            format!("Temperatures are {apart:.0} C apart: {} C.", each.join(", ")),
            "On an engine that has stood overnight they agree to within a few degrees. Just after a drive they do not, and that is normal. Marked over 10 C apart.",
        ));
    } else if let Some((label, value)) = temperatures.first() {
        lines.push(line(
            Level::Fine,
            format!("The {label} temperature reads {value:.0} C."),
            "",
        ));
    }
    lines
}

/// Seconds a lean reading has to last to count; a single spike does not.
const LEAN_FOR: f64 = 0.3;
/// Readings this soon after a fuel cut are not judged for lean.
const AFTER_CUT: f64 = 1.0;

/// Whether the channel ever changes. One that never does is not fitted.
fn alive(trace: &Trace) -> bool {
    let mut first = None;
    (0..trace.len())
        .filter_map(|index| trace.sample(index))
        .any(|value| *first.get_or_insert(value) != value)
}

/// The highest or lowest reading among the moments `keep` allows.
fn extreme(trace: &Trace, highest: bool, keep: &dyn Fn(f64) -> bool) -> Option<(f32, f64)> {
    let mut best: Option<(f32, f64)> = None;
    for index in 0..trace.len() {
        let Some(value) = trace.sample(index).filter(|value| value.is_finite()) else {
            continue;
        };
        let better = best.is_none_or(|(known, _)| {
            if highest {
                value > known
            } else {
                value < known
            }
        });
        let seconds = index as f64 * trace.step();
        if better && keep(seconds) {
            best = Some((value, seconds));
        }
    }
    best
}

/// True at the moments a channel reads over a limit; always true when
/// the log has no such channel.
fn above<'a>(source: Option<(usize, &'a Trace)>, limit: f32) -> impl Fn(f64) -> bool + 'a {
    move |seconds: f64| {
        source.is_none_or(|(_, trace)| trace.value_at(seconds).is_some_and(|v| v > limit))
    }
}

/// Whether a unit is degrees Celsius, however it is written.
fn celsius_unit(unit: &str) -> bool {
    unit.trim_start_matches("deg ").eq_ignore_ascii_case("c")
}

/// A level from a reading and the two marks for it, either way up.
fn marked(value: f32, look: f32, bad: f32) -> Level {
    let (past_look, past_bad) = if bad >= look {
        (value >= look, value >= bad)
    } else {
        (value <= look, value <= bad)
    };
    match (past_bad, past_look) {
        (true, _) => Level::Bad,
        (_, true) => Level::Look,
        _ => Level::Fine,
    }
}

/// The cylinder or bank a channel name speaks of, for the line's wording.
fn which(name: &str, family: &str) -> String {
    let lower = name.to_lowercase();
    let rest: Vec<&str> = lower
        .split_whitespace()
        .filter(|word| !family.split_whitespace().any(|part| part == *word))
        .collect();
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        if matches!(*word, "cylinder" | "cyl" | "bank")
            && let Some(number) = words.next()
        {
            let kind = if *word == "bank" { "Bank" } else { "Cylinder" };
            return format!("{kind} {number}");
        }
    }
    name.to_owned()
}

/// What a state has to be called for a warning to count as on. A MoTeC
/// M1 read over the cable names its warning states OK, Active, Limit and
/// Disabled, and "Disabled" is 1, so a plain "anything but nought" would
/// call every switched-off warning on.
const ON_STATES: &[&str] = &["active", "limit", "on", "tripped", "fault", "warning"];

/// Whether a reading of a warning channel means the warning is on. Where
/// the log names the channel's states the name decides; where it does
/// not, anything but nought is on.
fn warning_is_on(channel: &crate::logs::ChannelInfo, value: f32) -> bool {
    if channel.states.is_empty() {
        return value != 0.0;
    }
    channel
        .state(value)
        .is_some_and(|name| ON_STATES.contains(&name.to_lowercase().as_str()))
}

pub fn check(log: &mut LogView) -> Vec<Finding> {
    // Everything is read up front, so the rest only looks.
    for index in 0..log.channels.len() {
        let name = log.channels[index].name.to_lowercase();
        let wanted = [
            "engine speed",
            "throttle position",
            "manifold pressure",
            "duty",
            "fuel pressure",
            "lambda",
            "mixture aim",
            "knock",
            "exhaust temperature",
            "coolant temperature",
            "oil temperature",
            "oil pressure",
            "air temperature",
            "battery",
            "warning",
            "fuel cut state",
        ];
        if wanted.iter().any(|piece| name.contains(piece)) {
            log.ensure(index);
        }
    }
    let log = &*log;
    let trace = |words: &[&str]| -> Option<(usize, &Trace)> {
        let index = log.find(words)?;
        let trace = log.trace_of(index)?;
        alive(trace).then_some((index, trace))
    };
    let family = |pieces: &[&str]| -> Vec<(usize, &Trace)> {
        (0..log.channels.len())
            .filter(|index| {
                let name = log.channels[*index].name.to_lowercase();
                // A channel of named states is not a measurement: the
                // injector duty cycle's own warning is not a duty cycle.
                log.channels[*index].states.is_empty()
                    && pieces.iter().all(|piece| name.contains(piece))
            })
            .filter_map(|index| Some((index, log.trace_of(index)?)))
            .filter(|(_, trace)| alive(trace))
            .collect()
    };
    let unit = |index: usize| log.channels[index].unit.as_str();
    let name = |index: usize| log.channels[index].name.as_str();
    let at = |seconds: f64| clock(seconds, false);

    let speed = trace(&["engine", "speed"]);
    let throttle = trace(&["throttle", "position"]);
    let manifold = trace(&["inlet", "manifold", "pressure"]);
    let running = above(speed, 500.0);
    // Under load: the throttle well open, or failing that, above
    // atmospheric pressure in the manifold.
    let loaded = |seconds: f64| {
        running(seconds)
            && match (throttle, manifold) {
                (Some((_, trace)), _) => trace.value_at(seconds).is_some_and(|v| v > 60.0),
                (None, Some((_, trace))) => trace.value_at(seconds).is_some_and(|v| v > 95.0),
                (None, None) => true,
            }
    };
    let revs_at = |seconds: f64| {
        speed
            .and_then(|(_, trace)| trace.value_at(seconds))
            .map(|revs| format!(" at {} rpm", number(revs.round())))
            .unwrap_or_default()
    };
    let always = |_: f64| true;

    let mut findings = Vec::new();
    let mut add = |level, title: String, detail: String, seconds: f64, channel: usize| {
        findings.push(Finding {
            level,
            title,
            detail: format!("{detail} At {}.", at(seconds)).trim().to_owned(),
            seconds: Some(seconds),
            channel: Some(channel),
        });
    };

    if let Some((index, trace)) = speed
        && let Some((value, seconds)) = extreme(trace, true, &always)
    {
        add(
            Level::Fine,
            format!("Highest engine speed {} rpm", number(value.round())),
            String::new(),
            seconds,
            index,
        );
    }
    if let Some((index, trace)) = manifold
        && let Some((value, seconds)) = extreme(trace, true, &always)
    {
        add(
            Level::Fine,
            format!(
                "Highest manifold pressure {} {}{}",
                number(value),
                unit(index),
                revs_at(seconds)
            ),
            String::new(),
            seconds,
            index,
        );
    }

    // Fuel.
    for (index, trace) in family(&["injector", "duty"]) {
        if let Some((value, seconds)) = extreme(trace, true, &always) {
            add(
                marked(value, 85.0, 95.0),
                format!(
                    "{} peaked at {} %{}",
                    name(index),
                    number(value),
                    revs_at(seconds)
                ),
                "Marked from 85 %, and red from 95 %, where the injectors are nearly out of room."
                    .to_owned(),
                seconds,
                index,
            );
        }
    }
    if let Some((index, trace)) =
        trace(&["fuel", "pressure", "sensor"]).or_else(|| trace(&["fuel", "pressure"]))
        && let Some((value, seconds)) = extreme(trace, false, &loaded)
    {
        add(
            Level::Fine,
            format!(
                "Lowest fuel pressure under load {} {}{}",
                number(value),
                unit(index),
                revs_at(seconds)
            ),
            "Compare it with what the pump and regulator should hold.".to_owned(),
            seconds,
            index,
        );
    }
    let lambda = trace(&["exhaust", "lambda"]).or_else(|| trace(&["lambda"]));
    let aim = trace(&["fuel", "mixture", "aim"]).or_else(|| trace(&["lambda", "aim"]));
    let cut = trace(&["fuel", "cut", "state"]);
    if let (Some((index, lambda)), Some((_, aim))) = (lambda, aim) {
        // How lean each reading is against the aim, where it counts:
        // under load, and not during or just after a fuel cut.
        let (mut cut_seen, mut last_cut) = (0usize, f64::NEG_INFINITY);
        let lean: Vec<Option<f32>> = (0..lambda.len())
            .map(|sample| {
                let seconds = sample as f64 * lambda.step();
                if let Some((_, cut)) = cut {
                    while cut_seen < cut.len() && cut_seen as f64 * cut.step() <= seconds {
                        if cut.sample(cut_seen).is_some_and(|state| state != 0.0) {
                            last_cut = cut_seen as f64 * cut.step();
                        }
                        cut_seen += 1;
                    }
                }
                let measured = lambda.sample(sample)?;
                let wanted = aim.value_at(seconds).filter(|aim| *aim > 0.3)?;
                (loaded(seconds) && seconds - last_cut > AFTER_CUT && measured < 1.6)
                    .then_some((measured / wanted - 1.0) * 100.0)
            })
            .collect();
        // The worst that lasted: the least lean reading in each short
        // stretch, and then the stretch where that is highest.
        let run = ((LEAN_FOR / lambda.step()).ceil() as usize).max(1);
        let worst = lean
            .windows(run)
            .enumerate()
            .filter_map(|(start, stretch)| {
                let least = stretch
                    .iter()
                    .copied()
                    .collect::<Option<Vec<f32>>>()?
                    .into_iter()
                    .reduce(f32::min)?;
                Some((least, start))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((error, start)) = worst {
            let seconds = start as f64 * lambda.step();
            let (measured, wanted) = (
                lambda.sample(start).unwrap_or_default(),
                aim.value_at(seconds).unwrap_or_default(),
            );
            let title = if error >= 0.5 {
                format!(
                    "Leanest under load: {} % lean of the aim{}",
                    number((error * 10.0).round() / 10.0),
                    revs_at(seconds)
                )
            } else {
                "Never lean of the aim under load".to_owned()
            };
            add(
                marked(error, 5.0, 10.0),
                title,
                format!(
                    "Lambda {measured:.3} against an aim of {wanted:.3}, held for {LEAN_FOR} s or more. Marked from 5 % lean, red from 10 %."
                ),
                seconds,
                index,
            );
        }
    }
    if let Some((index, trace)) = cut {
        let mut cuts = 0;
        let mut first = None;
        let mut was = false;
        for sample in 0..trace.len() {
            let seconds = sample as f64 * trace.step();
            let now = trace.sample(sample).is_some_and(|state| state != 0.0)
                && above(speed, 1500.0)(seconds);
            if now && !was {
                cuts += 1;
                first.get_or_insert(seconds);
            }
            was = now;
        }
        if let Some(seconds) = first {
            add(
                Level::Fine,
                format!(
                    "Fuel was cut {cuts} time{}",
                    if cuts == 1 { "" } else { "s" }
                ),
                "Counted above 1,500 rpm. The first is shown.".to_owned(),
                seconds,
                index,
            );
        }
    }

    // Knock.
    let threshold = trace(&["knock", "threshold"]);
    let levels = family(&["knock level"]);
    let loudest = levels
        .iter()
        .filter_map(|(index, trace)| Some((extreme(trace, true, &running)?, *index)))
        .max_by(|a, b| a.0.0.total_cmp(&b.0.0));
    if let Some(((value, seconds), index)) = loudest {
        let limit = threshold.and_then(|(_, trace)| trace.value_at(seconds));
        let over = limit.is_some_and(|limit| value > limit);
        add(
            if over { Level::Look } else { Level::Fine },
            format!(
                "Loudest knock level {} %, {}{}",
                number(value),
                which(name(index), "ignition knock level").to_lowercase(),
                revs_at(seconds)
            ),
            match limit {
                Some(limit) => format!(
                    "The knock threshold was {} % then. Marked when the level is over it.",
                    number(limit)
                ),
                None => String::new(),
            },
            seconds,
            index,
        );
    }
    let trims = family(&["trim knock"]);
    let most = trims
        .iter()
        .filter_map(|(index, trace)| {
            let low = extreme(trace, false, &always)?;
            let high = extreme(trace, true, &always)?;
            Some((
                if low.0.abs() >= high.0.abs() {
                    low
                } else {
                    high
                },
                *index,
            ))
        })
        .max_by(|a, b| a.0.0.abs().total_cmp(&b.0.0.abs()));
    if let Some(((value, seconds), index)) = most {
        add(
            Level::Look,
            format!(
                "Knock control moved timing by {} deg, {}{}",
                number(value),
                which(name(index), "ignition trim knock").to_lowercase(),
                revs_at(seconds)
            ),
            "The most on any cylinder. Marked whenever knock control acted.".to_owned(),
            seconds,
            index,
        );
    } else if !levels.is_empty() {
        findings.push(Finding {
            level: Level::Fine,
            title: "Knock control never moved the timing".to_owned(),
            detail: String::new(),
            seconds: None,
            channel: None,
        });
    }
    let mut add = |level, title: String, detail: String, seconds: f64, channel: usize| {
        findings.push(Finding {
            level,
            title,
            detail: format!("{detail} At {}.", at(seconds)).trim().to_owned(),
            seconds: Some(seconds),
            channel: Some(channel),
        });
    };

    // Temperatures.
    let hottest = family(&["exhaust temperature"])
        .into_iter()
        .filter_map(|(index, trace)| Some((extreme(trace, true, &always)?, index)))
        .max_by(|a, b| a.0.0.total_cmp(&b.0.0));
    if let Some(((value, seconds), index)) = hottest {
        add(
            Level::Fine,
            format!(
                "Hottest exhaust {} {}, {}{}",
                number(value.round()),
                unit(index),
                name(index),
                revs_at(seconds)
            ),
            "No mark is set for exhaust temperature; what is safe depends on where the sensor sits."
                .to_owned(),
            seconds,
            index,
        );
    }
    // The gap between the hottest and coolest exhaust temperature, where
    // several are fitted: the early sign of one cylinder going its own way.
    let names: Vec<String> = log.channels.iter().map(|c| c.name.clone()).collect();
    let fitted = |index: usize| log.trace_of(index).is_some_and(alive);
    let several: Vec<(usize, &Trace)> =
        crate::watch::numbered_family(&names, &["exhaust", "temp"], &fitted)
            .into_iter()
            .filter_map(|index| Some((index, log.trace_of(index)?)))
            .collect();
    if let Some((_, first)) = several.first() {
        let mut widest: Option<(f32, f64, usize, usize)> = None;
        for sample in 0..first.len() {
            let seconds = sample as f64 * first.step();
            if !loaded(seconds) {
                continue;
            }
            let read: Vec<(f32, usize)> = several
                .iter()
                .filter_map(|(index, trace)| Some((trace.value_at(seconds)?, *index)))
                .collect();
            let high = read.iter().copied().max_by(|a, b| a.0.total_cmp(&b.0));
            let low = read.iter().copied().min_by(|a, b| a.0.total_cmp(&b.0));
            if let (Some(high), Some(low)) = (high, low)
                && read.len() > 1
                && widest.is_none_or(|(gap, ..)| high.0 - low.0 > gap)
            {
                widest = Some((high.0 - low.0, seconds, high.1, low.1));
            }
        }
        if let Some((gap, seconds, hot, cool)) = widest {
            let judged = celsius_unit(unit(hot));
            add(
                if judged {
                    marked(gap, 75.0, 150.0)
                } else {
                    Level::Fine
                },
                format!(
                    "Widest exhaust temperature spread under load: {} {}{}",
                    number(gap.round()),
                    unit(hot),
                    revs_at(seconds)
                ),
                format!(
                    "Hottest was {}, coolest {}.{}",
                    name(hot),
                    name(cool),
                    if judged {
                        " Marked from 75 C apart, red from 150 C."
                    } else {
                        ""
                    }
                ),
                seconds,
                hot,
            );
        }
    }
    let celsius = |index: usize| celsius_unit(unit(index));
    for (words, title, look, bad) in [
        (
            &["coolant", "temperature"][..],
            "Hottest coolant",
            100.0,
            110.0,
        ),
        (
            &["engine", "oil", "temperature"],
            "Hottest engine oil",
            120.0,
            135.0,
        ),
        (
            &["inlet", "air", "temperature"],
            "Hottest inlet air",
            60.0,
            80.0,
        ),
    ] {
        if let Some((index, trace)) = trace(words)
            && let Some((value, seconds)) = extreme(trace, true, &running)
        {
            let judged = celsius(index);
            add(
                if judged {
                    marked(value, look, bad)
                } else {
                    Level::Fine
                },
                format!("{title} {} {}", number(value), unit(index)),
                if judged {
                    format!("Marked from {look} C, red from {bad} C.")
                } else {
                    String::new()
                },
                seconds,
                index,
            );
        }
    }

    // Oil pressure and the battery.
    if let Some((index, trace)) =
        trace(&["engine", "oil", "pressure"]).or_else(|| trace(&["oil", "pressure"]))
        && speed.is_some()
        && let Some((value, seconds)) = extreme(trace, false, &above(speed, 3000.0))
    {
        let judged = unit(index).eq_ignore_ascii_case("kpa");
        add(
            if judged {
                marked(value, 300.0, 200.0)
            } else {
                Level::Fine
            },
            format!(
                "Lowest oil pressure above 3,000 rpm: {} {}{}",
                number(value),
                unit(index),
                revs_at(seconds)
            ),
            if judged {
                "Marked below 300 kPa, red below 200 kPa.".to_owned()
            } else {
                String::new()
            },
            seconds,
            index,
        );
    }
    if let Some((index, trace)) = trace(&["battery", "voltage"])
        && let Some((value, seconds)) = extreme(trace, false, &running)
    {
        add(
            marked(value, 12.5, 11.5),
            format!(
                "Lowest battery voltage with the engine running: {} V",
                number(value)
            ),
            "Marked below 12.5 V, red below 11.5 V.".to_owned(),
            seconds,
            index,
        );
    }

    // Anything the ECU itself warned about.
    for index in 0..log.channels.len() {
        if !name(index).to_lowercase().ends_with("warning") {
            continue;
        }
        let Some(trace) = log.trace_of(index) else {
            continue;
        };
        let channel = &log.channels[index];
        let on: Vec<usize> = (0..trace.len())
            .filter(|sample| {
                trace
                    .sample(*sample)
                    .is_some_and(|state| warning_is_on(channel, state))
            })
            .collect();
        if let Some(first) = on.first() {
            add(
                Level::Bad,
                format!("{} came on", name(index)),
                format!(
                    "On for {} s in all. The first time is shown.",
                    number((on.len() as f64 * trace.step()) as f32)
                ),
                *first as f64 * trace.step(),
                index,
            );
        }
    }
    findings
}

#[cfg(test)]
mod key_on_tests {
    use super::{Level, key_on};

    fn channels() -> Vec<(String, String)> {
        [
            ("Engine Speed", "rpm"),
            ("Throttle Position", "%"),
            ("Throttle Pedal", "%"),
            ("Inlet Manifold Pressure", "kPa"),
            ("Ambient Pressure", "kPa"),
            ("Engine Oil Pressure", "kPa"),
            ("ECU Battery Voltage", "V"),
            ("Coolant Temperature", "C"),
            ("Inlet Air Temperature", "C"),
            ("Engine Oil Temperature", "C"),
        ]
        .map(|(name, unit)| (name.to_owned(), unit.to_owned()))
        .to_vec()
    }

    #[test]
    fn with_the_key_on_each_sensor_is_checked_against_what_a_stopped_engine_reads() {
        // A healthy car that has stood overnight.
        let good = [0.0, 0.2, 0.0, 100.8, 101.1, 4.0, 12.6, 21.0, 23.0, 22.0];
        let lines = key_on(&channels(), &good);
        assert!(
            lines.iter().all(|line| line.level == Level::Fine),
            "{lines:#?}"
        );
        assert_eq!(lines[0].title, "Engine stopped.");
        assert!(lines.iter().any(|line| line.title
            == "Manifold pressure reads 100.8 kPa and ambient pressure 101.1 kPa: 0.3 apart."));
        assert!(lines.iter().any(|line| line.title
            == "Temperatures are 2 C apart: coolant 21, inlet air 23, engine oil 22 C."));

        // A throttle that does not close, a manifold sensor reading low, an
        // oil pressure sensor reading with no oil pressure, a flat battery,
        // and a coolant sensor unplugged.
        let bad = [0.0, 4.5, 0.0, 88.0, 101.0, 85.0, 11.5, -40.0, 23.0, 22.0];
        let lines = key_on(&channels(), &bad);
        let level_of = |start: &str| {
            let found = lines.iter().find(|line| line.title.starts_with(start));
            found
                .unwrap_or_else(|| panic!("no line starting {start:?} in {lines:#?}"))
                .level
        };
        assert_eq!(level_of("Throttle position reads 4.5 %"), Level::Bad);
        assert_eq!(level_of("Throttle pedal reads 0.0 %"), Level::Fine);
        assert_eq!(level_of("Manifold pressure reads 88.0 kPa"), Level::Bad);
        assert_eq!(level_of("Oil pressure reads 85 kPa"), Level::Bad);
        assert_eq!(level_of("Battery 11.5 V"), Level::Bad);
        assert_eq!(level_of("The coolant temperature reads -40 C"), Level::Bad);
        assert_eq!(
            level_of("Temperatures are 1 C apart: inlet air 23, engine oil 22"),
            Level::Fine
        );

        // Running, it says so and checks nothing.
        let mut running = good;
        running[0] = 850.0;
        let lines = key_on(&channels(), &running);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0]
                .title
                .starts_with("The engine is running (850 rpm).")
        );
        // With nothing heard yet it says that.
        let lines = key_on(&channels(), &[f32::NAN; 10]);
        assert!(
            lines[0]
                .title
                .starts_with("No engine speed has arrived yet")
        );
        // Without an ambient pressure channel the manifold is judged alone.
        let mut fewer = channels();
        fewer[4].0 = "Something Else".into();
        let lines = key_on(&fewer, &good);
        assert!(
            lines
                .iter()
                .any(|line| line.title
                    == "Manifold pressure reads 100.8 kPa with the engine stopped.")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warning_is_on_by_the_name_of_its_state_where_the_log_names_them() {
        let named = crate::logs::ChannelInfo {
            name: "Boost Pressure Warning".to_owned(),
            unit: String::new(),
            states: vec![
                (-2, "Limit".to_owned()),
                (-1, "Active".to_owned()),
                (0, "OK".to_owned()),
                (1, "Disabled".to_owned()),
            ],
        };
        assert!(warning_is_on(&named, -1.0));
        assert!(warning_is_on(&named, -2.0));
        assert!(!warning_is_on(&named, 0.0));
        // Switched off in the tune: not a warning that came on.
        assert!(!warning_is_on(&named, 1.0));
        assert!(!warning_is_on(&named, f32::NAN));
        assert_eq!(named.state(1.0), Some("Disabled"));
        assert_eq!(named.state(7.0), None);

        // A log that names no states, as a CAN dump's on/off bit.
        let plain = crate::logs::ChannelInfo {
            name: "Engine Oil Pressure Warning".to_owned(),
            unit: String::new(),
            states: Vec::new(),
        };
        assert!(warning_is_on(&plain, 1.0));
        assert!(!warning_is_on(&plain, 0.0));
    }

    #[test]
    fn a_warning_about_a_measurement_is_not_taken_for_the_measurement() {
        let field = |name: &str, unit: &str, value: f32| crate::mlg::Field {
            name: name.to_owned(),
            unit: unit.to_owned(),
            values: vec![value, value + 1.0, value],
        };
        let fields = vec![
            field("Engine Speed", "rpm", 3000.0),
            field("Fuel Injector Primary Duty Cycle", "%", 40.0),
            field("Fuel Injector Primary Duty Cycle Warning", "", 0.0),
        ];
        let mut log =
            LogView::from_readings("drive".into(), &[0.0, 0.1, 0.2], fields, String::new())
                .unwrap();
        let about_duty = |log: &mut LogView| {
            check(log)
                .into_iter()
                .filter(|finding| finding.title.contains("peaked at"))
                .count()
        };
        // With no states named, both channels read as duty cycles.
        assert_eq!(about_duty(&mut log), 2);
        log.channels[2].states = vec![(0, "OK".into()), (1, "Disabled".into())];
        assert_eq!(about_duty(&mut log), 1);
    }

    /// A drive with two exhaust temperatures: together at first, then
    /// cylinder 2 runs away from cylinder 1 at full throttle.
    fn drive() -> LogView {
        use ecuworkbench_core::log::can::{CanDocument, DbcDocument};
        let dbc = DbcDocument::from_bytes(
            b"BO_ 1600 General: 8 ECU\n SG_ Engine_Speed : 7|16@0+ (1,0) [0|0] \"rpm\" X\n SG_ Throttle_Position : 23|8@0+ (1,0) [0|0] \"%\" X\n SG_ Exhaust_Temperature_Cylinder_1 : 31|16@0+ (1,0) [0|0] \"C\" X\n SG_ Exhaust_Temperature_Cylinder_2 : 47|16@0+ (1,0) [0|0] \"C\" X\n SG_ Exhaust_Temperature_Cylinder_3 : 63|8@0+ (1,0) [0|0] \"C\" X\n\n",
        )
        .unwrap();
        let mut text = String::new();
        for tenth in 0..60u32 {
            let (throttle, first, second) = match tenth {
                0..20 => (20, 500 + tenth, 510 + tenth),
                20..40 => (90, 700, 700 + (tenth - 20) * 5),
                _ => (10, 600, 900),
            };
            text.push_str(&format!(
                "({}.{}00000) can0 640#{:04X}{throttle:02X}{first:04X}{second:04X}00\n",
                100 + tenth / 10,
                tenth % 10,
                3000 + tenth * 10,
            ));
        }
        let can =
            CanDocument::from_bytes_with(text.as_bytes(), "drive.log", false, &|| false).unwrap();
        LogView::from_can(&can, &dbc, "drive.log".into()).unwrap()
    }

    #[test]
    fn exhaust_temperatures_drifting_apart_under_load_are_reported() {
        let mut log = drive();
        // Cylinder 3 never changes, so it is not fitted and stays out.
        let spread = log.exhaust_spread().unwrap();
        assert_eq!(
            spread.formula,
            "spread([Exhaust Temperature Cylinder 1], [Exhaust Temperature Cylinder 2])"
        );
        log.add_calculated(&[spread]);
        let made = log.find(&["exhaust", "temperature", "spread"]).unwrap();
        assert_eq!(log.channels[made].unit, "C");
        assert_eq!(log.ensure(made).unwrap().value_at(3.0), Some(50.0));

        let lines = check(&mut log);
        let line = lines
            .iter()
            .find(|line| line.title.starts_with("Widest exhaust temperature spread"))
            .unwrap_or_else(|| panic!("{lines:#?}"));
        // The 300 C gap after the throttle closes is not under load.
        assert_eq!(
            line.title,
            "Widest exhaust temperature spread under load: 95 C at 3390 rpm"
        );
        assert_eq!(line.level, Level::Look);
        assert!(
            line.detail
                .contains("Hottest was Exhaust Temperature Cylinder 2")
        );
        assert!((line.seconds.unwrap() - 3.9).abs() < 1e-6);
    }

    #[test]
    fn marks_work_either_way_up_and_names_are_shortened() {
        assert_eq!(marked(84.0, 85.0, 95.0), Level::Fine);
        assert_eq!(marked(85.0, 85.0, 95.0), Level::Look);
        assert_eq!(marked(96.0, 85.0, 95.0), Level::Bad);
        assert_eq!(marked(13.8, 12.5, 11.5), Level::Fine);
        assert_eq!(marked(12.1, 12.5, 11.5), Level::Look);
        assert_eq!(marked(11.0, 12.5, 11.5), Level::Bad);
        assert_eq!(
            which("Ignition Cylinder 5 Knock Level", "ignition knock level"),
            "Cylinder 5"
        );
        assert_eq!(
            which("Ignition Cyl 12 Trim Knock", "ignition trim knock"),
            "Cylinder 12"
        );
    }
}
