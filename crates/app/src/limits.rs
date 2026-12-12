//! A tune's limits and warnings on one page, found by what they are
//! called, so it works the same for every ECU.
//!
//! A warning is anything named warning, protection, limp or shutdown. A
//! limit is an engine speed, boost, throttle or torque limit, or a cut.
//! Everything under the same name is one group: "Coolant Temperature
//! Warning" holds its mode, its limits and its delays. A group is on or
//! off by its own mode or enable setting, when it has one.

use ecuworkbench_core::ecu::{Table, TableId, TableSummary};

/// Whether a group is switched on, as far as its settings say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    On,
    Off,
    /// No mode or enable setting was found among its settings.
    Unknown,
}

/// One setting or table in a group.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub id: TableId,
    /// What it is within the group: "Maximum", "Delay Limit". Empty when
    /// the group is the setting itself.
    pub label: String,
    /// Its value in words: "95.0 C", or for a table "4500 to 6000 rpm, by
    /// Coolant Temperature".
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub title: String,
    /// A warning or protection, as against a plain limit.
    pub warning: bool,
    pub state: State,
    pub lines: Vec<Line>,
}

/// One-word names that make a warning. A word that starts with one counts,
/// so "protection" and "limpHome" do.
const WARNINGS: [&str; 5] = ["warning", "protect", "limp", "shutdown", "failsafe"];
/// Names that make a limit, as the words they are made of.
const LIMITS: [&[&str]; 18] = [
    &["fail", "safe"],
    &["speed", "limit"],
    &["rev", "limit"],
    &["rpm", "limit"],
    &["hard", "limit"],
    &["soft", "limit"],
    &["boost", "limit"],
    &["throttle", "limit"],
    &["torque", "limit"],
    &["boost", "cut"],
    &["fuel", "cut"],
    &["spark", "cut"],
    &["ignition", "cut"],
    &["cut", "fuel"],
    &["cut", "spark"],
    &["overboost"],
    &["over", "boost"],
    &["overrev"],
];
/// Words that mark a setting as something else: a driver's switch, fuel
/// cut on the overrun, a control loop's tuning.
const NOT_THESE: [&str; 7] = [
    "switch", "overrun", "decel", "gain", "mapping", "test", "pattern",
];
/// Values that mean a mode is switched off.
const OFF: [&str; 7] = [
    "disabled",
    "off",
    "not in use",
    "none",
    "no",
    "false",
    "inactive",
];

/// A name as its words: split at dots, spaces, underscores and where a
/// small letter meets a capital. A last word of "Value" is dropped.
fn words(name: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut before: Option<char> = None;
    for letter in name.chars() {
        let boundary = !letter.is_alphanumeric()
            || (letter.is_uppercase() && before.is_some_and(char::is_lowercase));
        if boundary && !word.is_empty() {
            found.push(std::mem::take(&mut word));
        }
        if letter.is_alphanumeric() {
            word.push(letter);
        }
        before = Some(letter);
    }
    if !word.is_empty() {
        found.push(word);
    }
    if found.last().is_some_and(|last| last == "Value") && found.len() > 1 {
        found.pop();
    }
    found
}

/// Where a setting belongs: its group's title, what it is within the
/// group, and whether the group is a warning. `None` when its name says
/// it is neither a warning nor a limit.
pub fn place(full_name: &str) -> Option<(String, String, bool)> {
    let words = words(full_name);
    let lower: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
    if lower
        .iter()
        .any(|word| NOT_THESE.iter().any(|not| word.starts_with(not)))
    {
        return None;
    }
    // The first warning word and the first limit phrase: where each
    // starts and ends among the words. Whichever starts first names the
    // group, so a warning's own "Engine Speed Limit" stays with the warning.
    let warning = lower
        .iter()
        .position(|word| WARNINGS.iter().any(|stem| word.starts_with(stem)))
        .map(|at| (at, at + 1, true));
    let fits = |word: &str, wanted: &str, alone: bool| {
        // A word may run on: "limiter", "cuts", "overboosting".
        word == wanted
            || (alone && word.starts_with(wanted))
            || word
                .strip_prefix(wanted)
                .is_some_and(|rest| rest == "s" || rest == "er")
    };
    let limit = (0..lower.len()).find_map(|at| {
        LIMITS.iter().find_map(|phrase| {
            let whole = lower.len() >= at + phrase.len()
                && phrase
                    .iter()
                    .zip(&lower[at..])
                    .all(|(wanted, word)| fits(word, wanted, phrase.len() == 1));
            whole.then_some((at, at + phrase.len(), false))
        })
    });
    let (_, end, is_warning) = match (warning, limit) {
        (Some(warning), Some(limit)) => {
            if limit.0 < warning.0 {
                limit
            } else {
                warning
            }
        }
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => return None,
    };
    Some((words[..end].join(" "), words[end..].join(" "), is_warning))
}

/// A table's values in a few words: the one value when they are all the
/// same, else the lowest to the highest, and what it is laid out against.
pub fn table_words(table: &Table) -> String {
    let unit = table.summary.unit.trim();
    let with_unit = |text: String| {
        if unit.is_empty() {
            text
        } else {
            format!("{text} {unit}")
        }
    };
    let numbers: Vec<(f64, &str)> = table
        .cells
        .iter()
        .filter_map(|cell| Some((cell.text.trim().parse::<f64>().ok()?, cell.text.trim())))
        .filter(|(value, _)| value.is_finite())
        .collect();
    let Some(lowest) = numbers.iter().min_by(|a, b| a.0.total_cmp(&b.0)) else {
        return match table.cells.as_slice() {
            [only] => with_unit(only.text.trim().to_owned()),
            cells => format!("{} values", cells.len()),
        };
    };
    let highest = numbers
        .iter()
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .expect("there is a lowest");
    if numbers.len() == 1 {
        return with_unit(lowest.1.to_owned());
    }
    let against: Vec<&str> = table
        .axes
        .iter()
        .filter(|axis| axis.labels.len() > 1 && axis.name.len() > 1)
        .map(|axis| axis.name.as_str())
        .collect();
    let by = if against.is_empty() {
        String::new()
    } else {
        format!(", by {}", against.join(" and "))
    };
    if lowest.0 == highest.0 {
        format!("{} throughout{by}", with_unit(lowest.1.to_owned()))
    } else {
        format!("{} to {}{by}", lowest.1, with_unit(highest.1.to_owned()))
    }
}

/// Whether a group is on, from the settings in it that switch it: one
/// called mode or enable, or the group's only setting, when its value is
/// a word and not a number. Failing those, any setting that just says
/// yes or no.
fn state_of(lines: &[Line]) -> State {
    let a_number = |value: &str| {
        value
            .trim_start()
            .starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
    };
    let by_name: Vec<&Line> = lines
        .iter()
        .filter(|line| {
            let label = line.label.to_lowercase();
            let last = label.split(' ').next_back().unwrap_or_default();
            (label.is_empty() || matches!(last, "mode" | "enable" | "enabled" | "active"))
                && !a_number(&line.value)
        })
        .collect();
    let switches = if by_name.is_empty() {
        lines.iter().filter(|line| is_switch(&line.value)).collect()
    } else {
        by_name
    };
    let on = |line: &&Line| !OFF.contains(&line.value.trim().to_lowercase().as_str());
    match switches.as_slice() {
        [] => State::Unknown,
        all if all.iter().any(on) => State::On,
        _ => State::Off,
    }
}

/// A value that only says on or off.
fn is_switch(value: &str) -> bool {
    let value = value.trim().to_lowercase();
    OFF.contains(&value.as_str())
        || matches!(value.as_str(), "enabled" | "on" | "yes" | "true" | "active")
}

/// Every warning and limit among a tune's tables and settings, warnings
/// first, each kind in name order. `value_of` gives a table's or
/// setting's value in words.
pub fn find(
    summaries: &[TableSummary],
    value_of: &dyn Fn(&TableSummary) -> Option<String>,
) -> Vec<Group> {
    let mut groups: std::collections::BTreeMap<(bool, String), Vec<Line>> = Default::default();
    for summary in summaries {
        let full = crate::model::full_name(summary);
        let Some((title, label, warning)) = place(&full) else {
            continue;
        };
        let Some(value) = value_of(summary) else {
            continue;
        };
        groups.entry((!warning, title)).or_default().push(Line {
            id: summary.id.clone(),
            label,
            value,
        });
    }
    groups
        .into_iter()
        .map(|((not_warning, title), mut lines)| {
            // What switches it first, then its limits, then the rest.
            lines.sort_by_key(|line| {
                let label = line.label.to_lowercase();
                let a_number = line
                    .value
                    .starts_with(|c: char| c.is_ascii_digit() || c == '-');
                match label.split(' ').next_back().unwrap_or_default() {
                    "mode" | "enable" | "enabled" | "active" if !a_number => 0,
                    "minimum" | "maximum" | "threshold" | "" => 1,
                    _ => 2,
                }
            });
            Group {
                title,
                warning: !not_warning,
                state: state_of(&lines),
                lines,
            }
        })
        .collect()
}

impl Line {
    /// Whether this setting is itself switched off.
    pub fn is_off(&self) -> bool {
        OFF.contains(&self.value.trim().to_lowercase().as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecuworkbench_core::ecu::EditPolicy;

    fn summary(name: &str) -> TableSummary {
        let mut parts: Vec<String> = name.split('.').map(str::to_owned).collect();
        let last = parts.pop().unwrap();
        TableSummary {
            id: TableId::new(name),
            name: last,
            group: parts,
            unit: String::new(),
            edit: EditPolicy::Editable,
            single: true,
        }
    }

    #[test]
    fn a_setting_is_placed_by_what_it_is_called() {
        let placed = |name: &str| place(name);
        let at = |title: &str, label: &str, warning: bool| {
            Some((title.to_owned(), label.to_owned(), warning))
        };
        assert_eq!(
            placed("Coolant.Temperature.Warning.Mode.Value"),
            at("Coolant Temperature Warning", "Mode", true)
        );
        assert_eq!(
            placed("Coolant.Temperature.Warning.Engine Speed Limit.Value"),
            at("Coolant Temperature Warning", "Engine Speed Limit", true),
            "a warning's own limit stays with the warning"
        );
        assert_eq!(
            placed("Coolant.Temperature.Engine Speed Limit"),
            at("Coolant Temperature Engine Speed Limit", "", false)
        );
        assert_eq!(
            placed("Engine.Speed.Limit.Default.Fuel Margin"),
            at("Engine Speed Limit", "Default Fuel Margin", false)
        );
        assert_eq!(
            placed("Gear.Boost Limit"),
            at("Gear Boost Limit", "", false)
        );
        // Names run together, as a TunerStudio definition writes them.
        assert_eq!(placed("rpmHardLimit"), at("rpm Hard Limit", "", false));
        assert_eq!(
            placed("enableOilPressureProtect"),
            at("enable Oil Pressure Protect", "", true)
        );
        assert_eq!(
            placed("boostCutPressure"),
            at("boost Cut", "Pressure", false)
        );
        // Not protections: a timing limit, a driver's switch, overrun fuel
        // cut, a control loop's gain.
        for name in [
            "Fuel.Timing.Primary.Limit",
            "Ignition.Timing.Main",
            "Driver.Engine Speed Limit Maximum Switch.Index.Value",
            "Engine.Overrun.Fuel Cut.Delay",
            "Turbocharger.Bank 1.Speed Boost Limit.Control.Proportional.Gain",
        ] {
            assert_eq!(placed(name), None, "{name}");
        }
    }

    #[test]
    fn groups_gather_their_settings_and_say_whether_they_are_on() {
        let names = [
            "Coolant.Temperature.Warning.Mode.Value",
            "Coolant.Temperature.Warning.Maximum.Value",
            "Exhaust.Temperature.Warning.Mode.Value",
            "Exhaust.Temperature.Warning.Delay.Limit.Value",
            "Vehicle.Speed.Limit.Pit.Mode",
            "Vehicle.Speed.Limit.Control.Mode",
            "Engine.Speed.Limit.Maximum",
            "Ignition.Timing.Main",
            "cutFuelOnHardLimit",
        ];
        let summaries: Vec<TableSummary> = names.iter().map(|name| summary(name)).collect();
        let value_of = |summary: &TableSummary| {
            Some(
                match summary.id.as_str() {
                    "Coolant.Temperature.Warning.Mode.Value" => "Enabled",
                    "Coolant.Temperature.Warning.Maximum.Value" => "95.0 C",
                    "Exhaust.Temperature.Warning.Mode.Value" => "Disabled",
                    "Engine.Speed.Limit.Maximum" => "6000 rpm throughout",
                    "cutFuelOnHardLimit" => "true",
                    name if name.ends_with("Mode") => "Not in Use",
                    _ => "0.0 s",
                }
                .to_owned(),
            )
        };
        let found = find(&summaries, &value_of);
        let glance: Vec<(&str, bool, State, usize)> = found
            .iter()
            .map(|group| {
                (
                    group.title.as_str(),
                    group.warning,
                    group.state,
                    group.lines.len(),
                )
            })
            .collect();
        assert_eq!(
            glance,
            [
                ("Coolant Temperature Warning", true, State::On, 2),
                ("Exhaust Temperature Warning", true, State::Off, 2),
                ("Engine Speed Limit", false, State::Unknown, 1),
                ("Vehicle Speed Limit", false, State::Off, 2),
                ("cut Fuel", false, State::On, 1),
            ]
        );
        assert_eq!(
            found[0].lines[0].label, "Mode",
            "what switches it comes first"
        );
        assert_eq!(found[0].lines[1].label, "Maximum");
        assert_eq!(found[0].lines[1].value, "95.0 C");
        assert!(found[1].lines[0].is_off() && !found[0].lines[0].is_off());
    }

    #[test]
    fn a_table_is_said_in_a_few_words() {
        use ecuworkbench_core::ecu::{Axis, AxisRole, Cell};
        let mut table = Table {
            summary: TableSummary {
                unit: "rpm".into(),
                single: false,
                ..summary("Coolant.Temperature.Engine Speed Limit")
            },
            axes: vec![Axis {
                role: AxisRole::X,
                name: "Coolant Temperature".into(),
                unit: "C".into(),
                labels: ["0", "100", "120"].map(str::to_owned).to_vec(),
                channel: None,
            }],
            cells: ["6000.0", "6000.0", "4500.0"]
                .iter()
                .enumerate()
                .map(|(x, text)| Cell {
                    site: [x as u64, 0, 0],
                    text: (*text).to_owned(),
                    native: None,
                    editable: true,
                })
                .collect(),
            notes: Vec::new(),
        };
        assert_eq!(
            table_words(&table),
            "4500.0 to 6000.0 rpm, by Coolant Temperature"
        );
        for cell in &mut table.cells {
            cell.text = "100.0".into();
        }
        table.summary.unit = "%".into();
        assert_eq!(
            table_words(&table),
            "100.0 % throughout, by Coolant Temperature"
        );
        table.cells.truncate(1);
        table.axes.clear();
        assert_eq!(table_words(&table), "100.0 %");
        table.cells[0].text = "Enabled".into();
        table.summary.unit.clear();
        assert_eq!(table_words(&table), "Enabled");
    }
}
