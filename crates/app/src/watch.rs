//! Things the app watches for or works out while connected: alarms on
//! channels, and channels calculated from others. No GUI dependency.

use std::path::Path;

/// "Above 900" or "below 20".
#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    pub channel: String,
    pub above: bool,
    pub value: f32,
}

impl Limit {
    fn crossed(&self, value: f32) -> bool {
        value.is_finite()
            && if self.above {
                value > self.value
            } else {
                value < self.value
            }
    }

    pub fn words(&self) -> String {
        format!(
            "{} {} {}",
            self.channel,
            if self.above { "above" } else { "below" },
            self.value
        )
    }
}

/// Sound and show a warning when a channel crosses a limit, optionally only
/// while another channel is past a limit of its own (lean, but only on boost).
#[derive(Debug, Clone, PartialEq)]
pub struct Alarm {
    pub enabled: bool,
    pub limit: Limit,
    pub only_when: Option<Limit>,
}

impl Alarm {
    pub fn words(&self) -> String {
        match &self.only_when {
            Some(gate) => format!("{} while {}", self.limit.words(), gate.words()),
            None => self.limit.words(),
        }
    }
}

/// An alarm with its channels found in a connection's channel list.
#[derive(Debug, Clone)]
pub struct Armed {
    limit: Limit,
    channel: Option<usize>,
    only_when: Option<(Limit, Option<usize>)>,
    enabled: bool,
}

/// The channel with this name, whatever the letter case.
pub fn channel_named(names: &[String], wanted: &str) -> Option<usize> {
    let wanted = wanted.trim();
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(wanted))
}

impl Armed {
    pub fn new(alarm: &Alarm, names: &[String]) -> Self {
        Self {
            channel: channel_named(names, &alarm.limit.channel),
            only_when: alarm
                .only_when
                .as_ref()
                .map(|gate| (gate.clone(), channel_named(names, &gate.channel))),
            limit: alarm.limit.clone(),
            enabled: alarm.enabled,
        }
    }

    /// The value that trips this alarm right now, if it is tripped.
    pub fn tripped(&self, latest: &[f32]) -> Option<f32> {
        if !self.enabled {
            return None;
        }
        let value = *latest.get(self.channel?)?;
        if let Some((gate, channel)) = &self.only_when
            && !gate.crossed(*latest.get((*channel)?)?)
        {
            return None;
        }
        self.limit.crossed(value).then_some(value)
    }
}

fn limit_fields(limit: &Limit) -> String {
    format!(
        "{}\t{}\t{}",
        limit.channel,
        if limit.above { ">" } else { "<" },
        limit.value
    )
}

fn limit_from(fields: &[&str]) -> Option<Limit> {
    let [channel, side, value] = fields else {
        return None;
    };
    Some(Limit {
        channel: (*channel).to_owned(),
        above: *side == ">",
        value: value.parse().ok()?,
    })
    .filter(|limit| !limit.channel.is_empty())
}

pub fn save_alarms(file: &Path, alarms: &[Alarm]) {
    let text: String = alarms
        .iter()
        .map(|alarm| {
            let gate = alarm
                .only_when
                .as_ref()
                .map(|gate| format!("\t{}", limit_fields(gate)))
                .unwrap_or_default();
            format!(
                "{}\t{}{gate}\n",
                if alarm.enabled { "on" } else { "off" },
                limit_fields(&alarm.limit)
            )
        })
        .collect();
    let _ = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(file, text));
}

pub fn load_alarms(file: &Path) -> Vec<Alarm> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            Some(Alarm {
                enabled: *fields.first()? == "on",
                limit: limit_from(fields.get(1..4)?)?,
                only_when: fields.get(4..7).and_then(limit_from),
            })
        })
        .collect()
}

/// A channel worked out from others, such as lambda error.
#[derive(Debug, Clone, PartialEq)]
pub struct Calculated {
    pub name: String,
    pub unit: String,
    /// Channels in square brackets, numbers, `+ - * /` and brackets:
    /// `([Exhaust Lambda] / [Fuel Mixture Aim] - 1) * 100`. Also
    /// `max(a, b, …)`, `min(a, b, …)` and `spread(a, b, …)`, the last being
    /// the highest less the lowest.
    pub formula: String,
}

pub fn save_calculated(file: &Path, list: &[Calculated]) {
    let text: String = list
        .iter()
        .map(|one| format!("{}\t{}\t{}\n", one.name, one.unit, one.formula))
        .collect();
    let _ = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(file, text));
}

pub fn load_calculated(file: &Path) -> Option<Vec<Calculated>> {
    let text = std::fs::read_to_string(file).ok()?;
    Some(
        text.lines()
            .filter_map(|line| {
                let mut fields = line.splitn(3, '\t');
                Some(Calculated {
                    name: fields.next()?.to_owned(),
                    unit: fields.next()?.to_owned(),
                    formula: fields.next()?.to_owned(),
                })
            })
            .filter(|one| !one.name.trim().is_empty())
            .collect(),
    )
}

/// The name given to the spread worked out between exhaust temperatures.
pub const EXHAUST_SPREAD: &str = "Exhaust Temperature Spread";

/// Channels that are the same thing measured in several places: names
/// holding every word in `must` that differ only in a number, such as
/// "Exhaust Temperature Cylinder 3". The largest such set of two or more,
/// from the names `keep` allows, as places in `names`.
pub fn numbered_family(
    names: &[String],
    must: &[&str],
    keep: &dyn Fn(usize) -> bool,
) -> Vec<usize> {
    let mut sets: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
    for (index, name) in names.iter().enumerate() {
        let lower = name.to_lowercase();
        if !must.iter().all(|word| lower.contains(word))
            || !lower.contains(|c: char| c.is_ascii_digit())
            || !keep(index)
        {
            continue;
        }
        // The name with its numbers taken out is what the set shares.
        let shared: String = lower
            .chars()
            .map(|c| if c.is_ascii_digit() { '#' } else { c })
            .collect::<String>()
            .replace("##", "#");
        sets.entry(shared).or_default().push(index);
    }
    // Of the largest sets, the one with the plainest name: a real ECU has
    // "Exhaust Temperature Cylinder 3" and beside it that sensor's
    // voltage, diagnostic and more, each as large a set.
    sets.into_iter()
        .filter(|(_, set)| set.len() >= 2)
        .max_by_key(|(shared, set)| (set.len(), std::cmp::Reverse(shared.len())))
        .map(|(_, set)| set)
        .unwrap_or_default()
}

/// A calculated channel for the gap between the hottest and coolest
/// exhaust temperature, when there are two or more to compare.
pub fn exhaust_spread(names: &[String], keep: &dyn Fn(usize) -> bool) -> Option<Calculated> {
    let family = numbered_family(names, &["exhaust", "temp"], keep);
    let list: Vec<String> = family
        .iter()
        .map(|index| format!("[{}]", names[*index]))
        .collect();
    (!list.is_empty()).then(|| Calculated {
        name: EXHAUST_SPREAD.to_owned(),
        unit: "C".to_owned(),
        formula: format!("spread({})", list.join(", ")),
    })
}

/// What a fresh install starts with.
pub fn usual_calculated() -> Vec<Calculated> {
    vec![Calculated {
        name: "Lambda Error".to_owned(),
        unit: "%".to_owned(),
        formula: "([Exhaust Lambda] / [Fuel Mixture Aim] - 1) * 100".to_owned(),
    }]
}

#[derive(Debug, Clone, PartialEq)]
enum Step {
    Number(f32),
    /// A channel, by its place in the formula's own list of names.
    Channel(usize),
    Add,
    Subtract,
    Multiply,
    Divide,
    Negate,
    /// The highest, the lowest, or the gap between them, of this many
    /// values. Values that are missing are passed over.
    Highest(usize),
    Lowest(usize),
    Spread(usize),
}

/// A formula read and ready to work out. Steps are in the order a
/// calculator with a stack would take them.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    steps: Vec<Step>,
    /// The channel names it uses, as written.
    pub channels: Vec<String>,
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
    steps: Vec<Step>,
    channels: Vec<String>,
}

impl Reader<'_> {
    fn skip(&mut self) {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip();
        self.text.get(self.at).copied()
    }

    // sum := product (('+' | '-') product)*
    fn sum(&mut self) -> Result<(), String> {
        self.product()?;
        while let Some(sign @ (b'+' | b'-')) = self.peek() {
            self.at += 1;
            self.product()?;
            self.steps.push(if sign == b'+' {
                Step::Add
            } else {
                Step::Subtract
            });
        }
        Ok(())
    }

    fn product(&mut self) -> Result<(), String> {
        self.value()?;
        while let Some(sign @ (b'*' | b'/')) = self.peek() {
            self.at += 1;
            self.value()?;
            self.steps.push(if sign == b'*' {
                Step::Multiply
            } else {
                Step::Divide
            });
        }
        Ok(())
    }

    fn value(&mut self) -> Result<(), String> {
        match self.peek() {
            Some(b'-') => {
                self.at += 1;
                self.value()?;
                self.steps.push(Step::Negate);
            }
            Some(b'(') => {
                self.at += 1;
                self.sum()?;
                if self.peek() != Some(b')') {
                    return Err("A bracket is not closed.".to_owned());
                }
                self.at += 1;
            }
            Some(b'[') => {
                let rest = &self.text[self.at + 1..];
                let end = rest
                    .iter()
                    .position(|byte| *byte == b']')
                    .ok_or("A channel name needs a closing ].")?;
                let name = String::from_utf8_lossy(&rest[..end]).trim().to_owned();
                if name.is_empty() {
                    return Err("There is an empty [ ].".to_owned());
                }
                self.at += end + 2;
                let index = self
                    .channels
                    .iter()
                    .position(|known| known.eq_ignore_ascii_case(&name))
                    .unwrap_or_else(|| {
                        self.channels.push(name);
                        self.channels.len() - 1
                    });
                self.steps.push(Step::Channel(index));
            }
            Some(byte) if byte.is_ascii_alphabetic() => {
                let start = self.at;
                while self.text.get(self.at).is_some_and(u8::is_ascii_alphabetic) {
                    self.at += 1;
                }
                let word = String::from_utf8_lossy(&self.text[start..self.at]).to_lowercase();
                if !matches!(word.as_str(), "max" | "min" | "spread") {
                    return Err(format!(
                        "\"{word}\" is not known. Put channel names in [square brackets]; max, min and spread take a list in round brackets."
                    ));
                }
                if self.peek() != Some(b'(') {
                    return Err(format!(
                        "{word} needs a list in brackets, like {word}([A], [B])."
                    ));
                }
                self.at += 1;
                let mut count = 0;
                loop {
                    self.sum()?;
                    count += 1;
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b')') => {
                            self.at += 1;
                            break;
                        }
                        _ => return Err(format!("The list for {word} is not closed.")),
                    }
                }
                self.steps.push(match word.as_str() {
                    "max" => Step::Highest(count),
                    "min" => Step::Lowest(count),
                    _ => Step::Spread(count),
                });
            }
            Some(byte) if byte.is_ascii_digit() || byte == b'.' => {
                let start = self.at;
                while self
                    .text
                    .get(self.at)
                    .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'.')
                {
                    self.at += 1;
                }
                let text = String::from_utf8_lossy(&self.text[start..self.at]);
                let number = text
                    .parse()
                    .map_err(|_| format!("\"{text}\" is not a number."))?;
                self.steps.push(Step::Number(number));
            }
            Some(other) => {
                return Err(format!(
                    "\"{}\" is not expected here. Put channel names in [square brackets].",
                    char::from(other)
                ));
            }
            None => return Err("The formula stops short.".to_owned()),
        }
        Ok(())
    }
}

impl Formula {
    pub fn read(text: &str) -> Result<Self, String> {
        let mut reader = Reader {
            text: text.as_bytes(),
            at: 0,
            steps: Vec::new(),
            channels: Vec::new(),
        };
        reader.sum()?;
        if let Some(extra) = reader.peek() {
            return Err(format!("\"{}\" is not expected here.", char::from(extra)));
        }
        Ok(Self {
            steps: reader.steps,
            channels: reader.channels,
        })
    }

    /// Work the formula out. `value_of` gives a channel's value by its place
    /// in [`Formula::channels`]; a missing channel makes the answer NaN.
    pub fn work_out(&self, value_of: &dyn Fn(usize) -> f32) -> f32 {
        let mut stack: Vec<f32> = Vec::with_capacity(8);
        for step in &self.steps {
            let value = match step {
                Step::Number(number) => *number,
                Step::Channel(index) => value_of(*index),
                Step::Negate => -stack.pop().unwrap_or(f32::NAN),
                Step::Highest(count) | Step::Lowest(count) | Step::Spread(count) => {
                    let from = stack.len().saturating_sub(*count);
                    let known: Vec<f32> = stack
                        .drain(from..)
                        .filter(|value| value.is_finite())
                        .collect();
                    let high = known.iter().copied().reduce(f32::max);
                    let low = known.iter().copied().reduce(f32::min);
                    match (step, high, low) {
                        (Step::Highest(_), Some(high), _) => high,
                        (Step::Lowest(_), _, Some(low)) => low,
                        // One value has no spread to speak of.
                        (Step::Spread(_), Some(high), Some(low)) if known.len() > 1 => high - low,
                        _ => f32::NAN,
                    }
                }
                two => {
                    let right = stack.pop().unwrap_or(f32::NAN);
                    let left = stack.pop().unwrap_or(f32::NAN);
                    match two {
                        Step::Add => left + right,
                        Step::Subtract => left - right,
                        Step::Multiply => left * right,
                        _ => left / right,
                    }
                }
            };
            stack.push(value);
        }
        match stack.pop() {
            Some(value) if value.is_finite() => value,
            _ => f32::NAN,
        }
    }
}

/// The local date and time for naming things: `2026-11-13 0554`.
pub fn timestamp() -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLocalTime(time: *mut SystemTime);
        }
        let mut now = SystemTime::default();
        // SAFETY: GetLocalTime only writes the eight fields of the struct it
        // is handed, which is laid out as Windows' SYSTEMTIME.
        unsafe { GetLocalTime(&raw mut now) };
        format!(
            "{:04}-{:02}-{:02} {:02}{:02}",
            now.year, now.month, now.day, now.hour, now.minute
        )
    }
    #[cfg(not(windows))]
    {
        // Days since 1970 to a calendar date (UTC), by the usual method.
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let days = (seconds / 86_400) as i64 + 719_468;
        let era = days.div_euclid(146_097);
        let day_of_era = days.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_index + 2) / 5 + 1;
        let month = if month_index < 10 {
            month_index + 3
        } else {
            month_index - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        format!(
            "{year:04}-{month:02}-{day:02} {:02}{:02}",
            seconds % 86_400 / 3600,
            seconds % 3600 / 60
        )
    }
}

/// A short tone, so an alarm is heard without looking. Does not wait for
/// the tone to finish.
pub fn beep() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn Beep(frequency: u32, milliseconds: u32) -> i32;
        }
        std::thread::spawn(|| {
            // SAFETY: Beep takes two plain numbers and touches no memory of ours.
            unsafe { Beep(1900, 180) };
        });
    }
}

/// Words fit to hand to the computer's voice: letters, digits, spaces and
/// a few plain marks. Anything else becomes a space, so nothing in a
/// channel's name can be taken for anything but something to say.
pub fn sayable(text: &str) -> String {
    let plain: String = text
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => c,
            '.' | ',' | '%' | '-' => c,
            _ => ' ',
        })
        .collect();
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The program and its arguments that say some words on this computer,
/// when it has a voice this knows how to ask.
fn voice(words: &str) -> Option<(&'static str, Vec<String>)> {
    if words.is_empty() {
        return None;
    }
    if cfg!(windows) {
        // The voice that comes with Windows. The words hold no quotes.
        let script = format!(
            "Add-Type -AssemblyName System.Speech; $voice = New-Object System.Speech.Synthesis.SpeechSynthesizer; $voice.Rate = 2; $voice.Speak('{words}')"
        );
        let arguments = ["-NoProfile", "-NonInteractive", "-Command", &script];
        Some(("powershell", arguments.map(str::to_owned).to_vec()))
    } else if cfg!(target_os = "macos") {
        Some(("say", vec![words.to_owned()]))
    } else if cfg!(target_os = "linux") {
        Some(("spd-say", vec![words.to_owned()]))
    } else {
        None
    }
}

/// Say some words aloud in the computer's own voice, without waiting for
/// them and without showing a window. Nothing is sent anywhere. A computer
/// with no voice stays silent.
pub fn speak(text: &str) {
    let Some((program, arguments)) = voice(&sayable(text)) else {
        return;
    };
    let mut command = std::process::Command::new(program);
    command
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing up in front of the gauges.
        command.creation_flags(0x0800_0000);
    }
    if let Ok(mut child) = command.spawn() {
        // Wait for it somewhere out of the way, so it is tidied up.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// A calculated channel giving a lambda channel as an air-fuel ratio, for
/// a fuel whose ideal ratio is `stoich` (14.7 for petrol).
pub fn afr_from(lambda: &str, stoich: f64) -> Calculated {
    Calculated {
        name: lambda.replace("Lambda", "AFR").replace("lambda", "AFR"),
        unit: "AFR".to_owned(),
        formula: format!("[{lambda}] * {stoich}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_alarm_is_put_into_words_a_voice_can_say() {
        use super::{sayable, voice};
        assert_eq!(
            sayable("Engine Oil Pressure below 150"),
            "Engine Oil Pressure below 150"
        );
        // Nothing but words reaches the voice, whatever a channel is called.
        assert_eq!(
            sayable("Boost'); Remove-Item $x; ('  above\t99.5 %"),
            "Boost Remove-Item x above 99.5 %"
        );
        assert_eq!(voice(""), None);
        let (program, arguments) = voice("Coolant above 110").expect("a voice on this computer");
        assert!(!program.is_empty());
        assert!(arguments.last().unwrap().contains("Coolant above 110"));
    }

    #[test]
    fn lambda_is_offered_as_an_air_fuel_ratio() {
        let afr = super::afr_from("Exhaust Lambda Bank 1", 14.7);
        assert_eq!(afr.name, "Exhaust AFR Bank 1");
        assert_eq!(afr.unit, "AFR");
        let formula = super::Formula::read(&afr.formula).unwrap();
        assert_eq!(formula.channels, ["Exhaust Lambda Bank 1"]);
        assert!((formula.work_out(&|_| 0.85) - 12.495).abs() < 1e-3);
    }

    #[test]
    fn formulas_take_the_highest_lowest_and_spread_of_a_list() {
        let read = |text: &str| Formula::read(text).unwrap();
        let values = [640.0, 705.0, f32::NAN, 688.0];
        let value_of = |index: usize| values[index];
        let spread = read("spread([A], [B], [C], [D])");
        assert_eq!(spread.channels, ["A", "B", "C", "D"]);
        assert_eq!(
            spread.work_out(&value_of),
            65.0,
            "the missing one is passed over"
        );
        assert_eq!(
            read("max([A], [B]) - min([A], 600) + 1").work_out(&value_of),
            106.0
        );
        assert_eq!(read("MAX(2, 3 * 2)").work_out(&value_of), 6.0);
        let lone = |index: usize| [640.0, f32::NAN][index];
        assert!(read("spread([A], [C])").work_out(&lone).is_nan());
        assert!(
            Formula::read("largest([A])")
                .unwrap_err()
                .contains("not known")
        );
        assert!(
            Formula::read("max [A]")
                .unwrap_err()
                .contains("needs a list")
        );
        assert!(Formula::read("max([A]").unwrap_err().contains("not closed"));
    }

    #[test]
    fn exhaust_temperatures_in_several_places_get_a_spread() {
        let names: Vec<String> = [
            "Exhaust Temperature",
            "Exhaust Temperature Cylinder 1",
            "Exhaust Temperature Cylinder 2",
            "Exhaust Temperature Cylinder 12",
            "Exhaust Temperature Bank 1",
            "Exhaust Temperature Bank 2",
            "Coolant Temperature",
        ]
        .map(str::to_owned)
        .to_vec();
        let all = exhaust_spread(&names, &|_| true).unwrap();
        assert_eq!(all.name, EXHAUST_SPREAD);
        assert_eq!(
            all.formula,
            "spread([Exhaust Temperature Cylinder 1], [Exhaust Temperature Cylinder 2], [Exhaust Temperature Cylinder 12])"
        );
        assert!(Formula::read(&all.formula).is_ok());
        // With the cylinders not fitted, the two banks are compared.
        let banks = exhaust_spread(&names, &|index| !names[index].contains("Cylinder")).unwrap();
        assert_eq!(
            banks.formula,
            "spread([Exhaust Temperature Bank 1], [Exhaust Temperature Bank 2])"
        );
        assert!(exhaust_spread(&names[..2], &|_| true).is_none());
        // A real M130 names each cylinder's sensor voltage, diagnostic and
        // more beside its temperature: the temperatures are the ones.
        let real: Vec<String> = (1..=6)
            .flat_map(|cylinder| {
                [
                    "",
                    " Sensor",
                    " Sensor Diagnostic",
                    " Sensor Diagnostic Time",
                    " Sensor Translation",
                    " Sensor Voltage Absolute",
                    " Sensor Voltage Normalised Filtered",
                ]
                .map(|rest| format!("Exhaust Temperature Cylinder {cylinder}{rest}"))
            })
            .collect();
        let real = exhaust_spread(&real, &|_| true).unwrap();
        assert_eq!(
            real.formula,
            "spread([Exhaust Temperature Cylinder 1], [Exhaust Temperature Cylinder 2], [Exhaust Temperature Cylinder 3], [Exhaust Temperature Cylinder 4], [Exhaust Temperature Cylinder 5], [Exhaust Temperature Cylinder 6])"
        );
    }

    use super::*;

    fn names() -> Vec<String> {
        [
            "Engine Speed",
            "Exhaust Lambda",
            "Fuel Mixture Aim",
            "Inlet Manifold Pressure",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    #[test]
    fn a_formula_is_worked_out_in_the_usual_order() {
        let formula = Formula::read("([exhaust lambda] / [Fuel Mixture Aim] - 1) * 100").unwrap();
        assert_eq!(formula.channels, ["exhaust lambda", "Fuel Mixture Aim"]);
        let values = [0.99f32, 0.9];
        let answer = formula.work_out(&|index| values[index]);
        assert!((answer - 10.0).abs() < 1e-3, "{answer}");
        let plain = |text: &str| Formula::read(text).unwrap().work_out(&|_| f32::NAN);
        assert_eq!(plain("2 + 3 * 4"), 14.0);
        assert_eq!(plain("-(2 + 3) * 4 / 8"), -2.5);
        assert_eq!(plain("10 - 4 - 3"), 3.0);
        assert!(plain("1 / 0").is_nan(), "no answer is shown as none");
        assert!(plain("[Missing] + 1").is_nan());
        for bad in [
            "",
            "2 +",
            "(2 + 3",
            "[Engine Speed",
            "Engine Speed * 2",
            "2 3",
            "[] + 1",
        ] {
            assert!(Formula::read(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn an_alarm_trips_past_its_limit_and_only_while_its_condition_holds() {
        let lean = Alarm {
            enabled: true,
            limit: Limit {
                channel: "exhaust lambda".into(),
                above: true,
                value: 0.95,
            },
            only_when: Some(Limit {
                channel: "Inlet Manifold Pressure".into(),
                above: true,
                value: 120.0,
            }),
        };
        assert_eq!(
            lean.words(),
            "exhaust lambda above 0.95 while Inlet Manifold Pressure above 120"
        );
        let armed = Armed::new(&lean, &names());
        assert_eq!(armed.tripped(&[3000.0, 1.0, 0.9, 150.0]), Some(1.0));
        assert_eq!(
            armed.tripped(&[3000.0, 1.0, 0.9, 80.0]),
            None,
            "not on boost"
        );
        assert_eq!(armed.tripped(&[3000.0, 0.9, 0.9, 150.0]), None);
        assert_eq!(armed.tripped(&[3000.0, f32::NAN, 0.9, 150.0]), None);
        let mut off = lean.clone();
        off.enabled = false;
        assert_eq!(
            Armed::new(&off, &names()).tripped(&[0.0, 1.0, 0.9, 150.0]),
            None
        );
        let mut unknown = lean.clone();
        unknown.limit.channel = "No Such Channel".into();
        assert_eq!(
            Armed::new(&unknown, &names()).tripped(&[0.0, 1.0, 0.9, 150.0]),
            None
        );

        let folder = std::env::temp_dir().join(format!("unitune-watch-{}", std::process::id()));
        let file = folder.join("alarms.txt");
        let low = Alarm {
            enabled: false,
            limit: Limit {
                channel: "Oil Pressure".into(),
                above: false,
                value: 150.0,
            },
            only_when: None,
        };
        save_alarms(&file, &[lean.clone(), low.clone()]);
        assert_eq!(load_alarms(&file), [lean, low]);
        let file = folder.join("calculated.txt");
        assert_eq!(load_calculated(&file), None);
        save_calculated(&file, &usual_calculated());
        assert_eq!(load_calculated(&file), Some(usual_calculated()));
        let _ = std::fs::remove_dir_all(folder);
        assert_eq!(timestamp().len(), 15);
    }
}
