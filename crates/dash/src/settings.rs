//! The dash's settings: a plain text file, `dash.conf`, in the data folder.
//! One `name = value` per line; `#` starts a note. Written with defaults
//! the first time the dash starts, so it can be edited on the card.

use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "dash.conf";

/// The dash screen's places, each showing the channel found by its words.
pub const SLOTS: [(&str, &str); 21] = [
    ("rpm", "engine speed"),
    ("water", "coolant temperature"),
    ("oil temp", "engine oil temperature"),
    ("oil pressure", "engine oil pressure"),
    ("lambda", "exhaust lambda"),
    ("lambda aim", "fuel mixture aim"),
    ("boost", "inlet manifold pressure"),
    ("boost aim", "boost pressure aim"),
    ("intake", "inlet air temperature"),
    ("fuel pressure", "fuel pressure"),
    ("battery", "battery voltage"),
    ("fuel temp", "fuel temperature"),
    ("ethanol", "fuel composition"),
    ("speed", "gps speed"),
    ("ecu speed", "vehicle speed"),
    ("egt 1", "exhaust temperature cylinder 1"),
    ("egt 2", "exhaust temperature cylinder 2"),
    ("egt 3", "exhaust temperature cylinder 3"),
    ("egt 4", "exhaust temperature cylinder 4"),
    ("egt 5", "exhaust temperature cylinder 5"),
    ("egt 6", "exhaust temperature cylinder 6"),
];

/// Where the road speed on the dash comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedFrom {
    /// The dash's own GPS.
    Gps,
    /// The ECU's speed channel ("show ecu speed").
    Ecu,
    /// The ECU's, and the GPS's while the ECU's has none.
    EcuThenGps,
}

/// `warn water = 100, 110`: the gauge's number turns amber at the first
/// level and red at the second, in the unit shown. `warn oil pressure = <
/// 20, 10` is the same for a gauge where low is bad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Warn {
    pub low: bool,
    pub amber: f64,
    pub red: f64,
}

/// The gauges a `warn` line can name: the dash's places, and the two
/// worked out from several channels.
pub const WARN_GAUGES: [&str; 11] = [
    "water",
    "oil temp",
    "oil pressure",
    "intake",
    "fuel pressure",
    "battery",
    "fuel temp",
    "ethanol",
    "lambda",
    "egt",
    "knock",
];

/// `alarm = Coolant Temperature > 110`: the limit is in the unit shown.
#[derive(Debug, Clone, PartialEq)]
pub struct AlarmRule {
    pub words: String,
    pub above: bool,
    pub limit: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The DBC that says what each CAN frame holds.
    pub dbc: Option<PathBuf>,
    /// Name for this car's setup, used in file names.
    pub profile: String,
    pub can: String,
    /// Serial port of the GPS; `None` when there is none.
    pub gps: Option<String>,
    pub record: bool,
    pub shift_lights: [f64; 4],
    pub rpm_max: f64,
    pub rpm_red: f64,
    /// Above this GPS speed (km/h) the dash screen cannot be swiped away.
    pub lock_swipe_above: Option<f64>,
    pub speed_from: SpeedFrom,
    /// Which optional sensors the car has; a gauge for one it lacks is
    /// left off the dash, and its alarms are skipped.
    pub has_knock: bool,
    /// The engine's cylinders: knock and exhaust temperatures for higher
    /// cylinder numbers are left out.
    pub cylinders: usize,
    /// Exhaust banks (a straight engine has one): bank temperatures past
    /// this are left out.
    pub egt_banks: usize,
    pub has_egt: bool,
    pub has_fuel_temp: bool,
    pub has_ethanol: bool,
    /// Amber and red levels for each gauge that has them.
    pub warns: Vec<(String, Warn)>,
    /// Engine speed a gauge's colours start at (0 or missing: any speed).
    pub warn_rpm: Vec<(String, f64)>,
    pub alarms: Vec<AlarmRule>,
    /// Slot name and the words of the channel it shows.
    pub slots: Vec<(String, String)>,
    /// Channel words and the unit to show it in.
    pub units: Vec<(String, String)>,
    /// Lines that could not be understood, to show on the settings screen.
    pub problems: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::parse(DEFAULT_FILE, None)
    }
}

pub const DEFAULT_FILE: &str = "\
# unitune dash settings. One \"name = value\" a line; # starts a note.
# Paths are from this file's folder unless they start with /.

# The DBC that says what each CAN frame holds: the one unitune uses for
# the car, copied onto the card.
dbc = car.dbc
profile = car

# CAN interface (brought up at 1 Mbit/s by the card's setup) and GPS port.
# gps = none turns the GPS off.
can = can0
gps = /dev/ttyAMA0
record = yes

# Shift lights: the engine speed each of the four lights comes on at.
shift lights = 3000, 5500, 5500, 7500
rpm max = 10000
rpm red = 7500

# Above this GPS speed (km/h) the dash screen cannot be swiped away.
# lock swipe above = 5

# Where the road speed comes from: gps (the dash's GPS), ecu (the ECU's
# speed channel, picked with show ecu speed), or ecu then gps (the
# ECU's, and the GPS's whenever the ECU's has none).
speed from = gps

# Alarms, in the unit the channel is shown in: channel words, > or <, limit.
alarm = coolant temperature > 115
alarm = engine speed > 10000

# How many cylinders the engine has. Knock and exhaust temperatures for
# cylinders above this are left out (an M1 sends channels for 12).
cylinders = 6
# Exhaust banks: 1 for a straight engine, 2 for a V. Used when the ECU
# sends exhaust temperature per bank.
egt banks = 1

# Which of these sensors the car has. no leaves the gauge off the dash
# (the others widen to fill the row) and skips its alarms.
has knock = yes
has egt = yes
has fuel temp = yes
has ethanol = yes

# Warning colours. Every car is different, so set these to suit yours.
# The number turns amber at the first level and red at the second, in the
# unit shown on the dash. Put < in front where low is bad. Write off for no
# colours. A sensor that is not fitted shows out of range in the normal colour.
warn water = 110, 115
warn oil temp = 90, 100
warn fuel temp = off
warn fuel pressure = < 10, 5
warn fuel pressure from rpm = 0
warn battery = < 11, 10
# lambda: % away from the ECU's lambda aim (no colour without an aim).
warn lambda = 10, 15
# knock: the highest cylinder's knock as a % of the knock threshold.
warn knock = 90, 95
# Oil and fuel pressure colour at any engine speed; set from rpm to an
# engine speed to colour them only above it (0 is any speed).
warn oil pressure = < 10, 5
warn oil pressure from rpm = 0
# A starting guess, not checked against the engine yet:
warn intake = 55, 70
# egt: the hottest exhaust temperature.
warn egt = off
warn ethanol = off

# Which channel each place on the dash shows (words of its name).
# show water = coolant temperature
# show oil pressure = engine oil pressure

# The unit a channel is shown in: psi, kPa, bar, °C, F, km/h, mph.
# unit fuel pressure = kPa
";

/// A settings file's text with one setting changed. The first line that
/// sets `key` takes the new value; failing that, a "# key = …" note line
/// becomes the setting; failing that, the setting goes at the end. Every
/// other line, notes included, stays as it was.
pub fn with_line(text: &str, key: &str, value: &str) -> String {
    let sets = |line: &str| {
        line.split_once('=')
            .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case(key))
    };
    let new = format!("{key} = {value}");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let place = lines
        .iter()
        .position(|line| !line.trim_start().starts_with('#') && sets(line))
        .or_else(|| {
            lines
                .iter()
                .position(|line| line.trim_start().strip_prefix('#').is_some_and(sets))
        });
    match place {
        Some(index) => lines[index] = new,
        None => lines.push(new),
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// Change one setting in the settings file, written so that a power cut
/// at any moment leaves either the old file or the new one whole.
/// Returns the new text.
pub fn save_line(path: &Path, key: &str, value: &str) -> std::io::Result<String> {
    let old = std::fs::read_to_string(path)
        .ok()
        .filter(|old| !old.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FILE.to_owned());
    let text = with_line(&old, key, value);
    write_whole(path, &text)?;
    Ok(text)
}

/// Writes a file so that a power cut at any moment leaves either the old
/// file or the new one whole, flushed to the card before it returns.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let fresh = path.with_extension("conf.new");
    {
        let mut file = std::fs::File::create(&fresh)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&fresh, path)?;
    #[cfg(unix)]
    if let Some(folder) = path.parent()
        && let Ok(folder) = std::fs::File::open(folder)
    {
        let _ = folder.sync_all();
    }
    Ok(())
}

/// A number as a settings line writes it: no ".0" on whole numbers.
pub fn number(value: f64) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        format!("{rounded}")
    }
}

impl Warn {
    /// The value of a "warn" line for these levels.
    pub fn line(&self) -> String {
        let low = if self.low { "< " } else { "" };
        format!("{low}{}, {}", number(self.amber), number(self.red))
    }
}

impl SpeedFrom {
    /// The value of a "speed from" line.
    pub fn line(self) -> &'static str {
        match self {
            SpeedFrom::Gps => "gps",
            SpeedFrom::Ecu => "ecu",
            SpeedFrom::EcuThenGps => "ecu then gps",
        }
    }
}

impl Settings {
    /// Read the settings file, writing the default one first if there is
    /// none. Anything unreadable comes back as defaults with a problem noted.
    ///
    /// An empty file counts as none: the dash loses power at key off, and a
    /// file written moments before can come back empty. The default file is
    /// written whole and flushed to the card before it is used.
    pub fn load_or_create(path: &Path) -> Self {
        let blank = std::fs::read_to_string(path).is_ok_and(|text| text.trim().is_empty());
        if !path.exists() || blank {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = write_whole(path, DEFAULT_FILE);
        }
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text, path.parent()),
            Err(error) => {
                let mut settings = Self::default();
                settings
                    .problems
                    .push(format!("{} could not be read: {error}", path.display()));
                settings
            }
        }
    }

    pub fn parse(text: &str, folder: Option<&Path>) -> Self {
        let mut settings = Self {
            dbc: None,
            profile: "car".into(),
            can: "can0".into(),
            gps: None,
            record: true,
            shift_lights: [3000.0, 5500.0, 5500.0, 7500.0],
            rpm_max: 10000.0,
            rpm_red: 7500.0,
            lock_swipe_above: None,
            speed_from: SpeedFrom::Gps,
            warns: Vec::new(),
            warn_rpm: Vec::new(),
            has_knock: true,
            cylinders: 6,
            egt_banks: 1,
            has_egt: true,
            has_fuel_temp: true,
            has_ethanol: true,
            alarms: Vec::new(),
            slots: SLOTS
                .iter()
                .map(|(slot, words)| ((*slot).to_owned(), (*words).to_owned()))
                .collect(),
            units: Vec::new(),
            problems: Vec::new(),
        };
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let problem = |what: &str| format!("Line {}: {what} ({line})", number + 1);
            let Some((name, value)) = line.split_once('=') else {
                settings.problems.push(problem("no ="));
                continue;
            };
            let (name, value) = (name.trim().to_lowercase(), value.trim());
            let number_value = value.parse::<f64>().ok().filter(|v| v.is_finite());
            match name.as_str() {
                "dbc" => {
                    let path = PathBuf::from(value);
                    settings.dbc = Some(match folder {
                        Some(folder) if path.is_relative() => folder.join(path),
                        _ => path,
                    });
                }
                "profile" => settings.profile = value.to_owned(),
                "can" => settings.can = value.to_owned(),
                "gps" => {
                    settings.gps = (!value.eq_ignore_ascii_case("none") && !value.is_empty())
                        .then(|| value.to_owned())
                }
                "record" => settings.record = !matches!(value, "no" | "off" | "false" | "0"),
                "cylinders" => match value.parse::<usize>() {
                    Ok(count) if (1..=16).contains(&count) => settings.cylinders = count,
                    _ => settings
                        .problems
                        .push(problem("needs a number from 1 to 16")),
                },
                "egt banks" => match value.parse::<usize>() {
                    Ok(count) if (1..=2).contains(&count) => settings.egt_banks = count,
                    _ => settings.problems.push(problem("needs 1 or 2")),
                },
                "has knock" | "has egt" | "has fuel temp" | "has ethanol" => {
                    let yes = match value.to_lowercase().as_str() {
                        "yes" | "on" | "true" | "1" => true,
                        "no" | "off" | "false" | "0" => false,
                        _ => {
                            settings.problems.push(problem("needs yes or no"));
                            continue;
                        }
                    };
                    match name.as_str() {
                        "has knock" => settings.has_knock = yes,
                        "has egt" => settings.has_egt = yes,
                        "has fuel temp" => settings.has_fuel_temp = yes,
                        _ => settings.has_ethanol = yes,
                    }
                }
                "shift lights" => {
                    let numbers: Vec<f64> = value
                        .split(',')
                        .filter_map(|part| part.trim().parse().ok())
                        .collect();
                    match <[f64; 4]>::try_from(numbers) {
                        Ok(lights) => settings.shift_lights = lights,
                        Err(_) => settings.problems.push(problem("needs four numbers")),
                    }
                }
                "rpm max" | "rpm red" | "lock swipe above" | "knock warn" => match number_value {
                    Some(number) if name == "rpm max" => settings.rpm_max = number.max(1.0),
                    // An older dash.conf's knock limit: red from there.
                    Some(number) if name == "knock warn" => set_warn(
                        &mut settings.warns,
                        "knock",
                        Warn {
                            low: false,
                            amber: number,
                            red: number,
                        },
                    ),
                    Some(number) if name == "rpm red" => settings.rpm_red = number,
                    Some(number) => settings.lock_swipe_above = Some(number),
                    None => settings.problems.push(problem("needs a number")),
                },
                "speed from" => {
                    match value.to_lowercase().split_whitespace().collect::<Vec<_>>()[..] {
                        ["gps"] => settings.speed_from = SpeedFrom::Gps,
                        ["ecu"] => settings.speed_from = SpeedFrom::Ecu,
                        ["ecu", "then", "gps"] => settings.speed_from = SpeedFrom::EcuThenGps,
                        _ => settings
                            .problems
                            .push(problem("speed from is gps, ecu, or ecu then gps")),
                    }
                }
                "alarm" => match parse_alarm(value) {
                    Some(rule) => settings.alarms.push(rule),
                    None => settings
                        .problems
                        .push(problem("an alarm is words, > or <, then a number")),
                },
                _ => {
                    if let Some(gauge) = name
                        .strip_prefix("warn ")
                        .and_then(|rest| rest.strip_suffix(" from rpm"))
                    {
                        let gauge = gauge.trim();
                        match value.trim().parse::<f64>() {
                            _ if !WARN_GAUGES.contains(&gauge) => {
                                settings.problems.push(problem("no such gauge to colour"))
                            }
                            Ok(rpm) if rpm.is_finite() && rpm >= 0.0 => {
                                settings.warn_rpm.retain(|(name, _)| name != gauge);
                                settings.warn_rpm.push((gauge.to_owned(), rpm));
                            }
                            _ => settings
                                .problems
                                .push(problem("from rpm needs an engine speed, or 0 for any")),
                        }
                    } else if let Some(gauge) = name.strip_prefix("warn ") {
                        let gauge = gauge.trim();
                        if !WARN_GAUGES.contains(&gauge) {
                            settings.problems.push(problem("no such gauge to colour"));
                        } else if matches!(value.trim(), "off" | "none" | "no") {
                            settings.warns.retain(|(name, _)| name != gauge);
                        } else if let Some(warn) = parse_warn(value) {
                            set_warn(&mut settings.warns, gauge, warn);
                        } else {
                            settings.problems.push(problem(
                                "a warn line is two numbers, amber then red, with < first if low is bad, or off",
                            ));
                        }
                    } else if let Some(slot) = name.strip_prefix("show ") {
                        let slot = slot.trim().to_owned();
                        if let Some(entry) = settings.slots.iter_mut().find(|(s, _)| *s == slot) {
                            entry.1 = value.to_owned();
                        } else {
                            settings.problems.push(problem("no such place on the dash"));
                        }
                    } else if let Some(words) = name.strip_prefix("unit ") {
                        settings
                            .units
                            .push((words.trim().to_owned(), value.to_owned()));
                    } else {
                        settings.problems.push(problem("not a setting"));
                    }
                }
            }
        }
        settings
    }

    pub fn slot(&self, slot: &str) -> Option<&str> {
        self.slots
            .iter()
            .find(|(name, _)| name == slot)
            .map(|(_, words)| words.as_str())
    }
}

fn set_warn(warns: &mut Vec<(String, Warn)>, gauge: &str, warn: Warn) {
    warns.retain(|(name, _)| name != gauge);
    warns.push((gauge.to_owned(), warn));
}

fn parse_warn(value: &str) -> Option<Warn> {
    let value = value.trim();
    let (low, value) = match value.strip_prefix('<') {
        Some(rest) => (true, rest),
        None => (false, value.strip_prefix('>').unwrap_or(value)),
    };
    let numbers: Vec<f64> = value
        .split(',')
        .map(|part| part.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect::<Option<_>>()?;
    let [amber, red] = <[f64; 2]>::try_from(numbers).ok()?;
    Some(Warn { low, amber, red })
}

impl Settings {
    /// The engine speed a gauge's colours start at; 0 for any speed.
    pub fn warn_from_rpm(&self, gauge: &str) -> f64 {
        self.warn_rpm
            .iter()
            .find(|(name, _)| name == gauge)
            .map_or(0.0, |(_, rpm)| *rpm)
    }

    pub fn warn(&self, gauge: &str) -> Option<Warn> {
        self.warns
            .iter()
            .find(|(name, _)| name == gauge)
            .map(|(_, warn)| *warn)
    }
}

impl std::fmt::Display for Warn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let low = if self.low { "< " } else { "" };
        write!(f, "{low}{} amber, {} red", self.amber, self.red)
    }
}

impl Warn {
    /// 0 for fine, 1 for amber, 2 for red.
    pub fn level(&self, value: f64) -> u8 {
        let past = |limit: f64| {
            if self.low {
                value <= limit
            } else {
                value >= limit
            }
        };
        if past(self.red) {
            2
        } else if past(self.amber) {
            1
        } else {
            0
        }
    }
}

fn parse_alarm(value: &str) -> Option<AlarmRule> {
    let (index, above) = value.char_indices().find_map(|(index, c)| match c {
        '>' => Some((index, true)),
        '<' => Some((index, false)),
        _ => None,
    })?;
    let words = value[..index].trim();
    let limit = value[index + 1..].trim().parse::<f64>().ok()?;
    (!words.is_empty() && limit.is_finite()).then(|| AlarmRule {
        words: words.to_owned(),
        above,
        limit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_reads_back_without_problems() {
        let settings = Settings::parse(DEFAULT_FILE, Some(Path::new("/data")));
        assert!(settings.problems.is_empty(), "{:?}", settings.problems);
        assert_eq!(settings.dbc, Some(PathBuf::from("/data/car.dbc")));
        assert_eq!(settings.gps.as_deref(), Some("/dev/ttyAMA0"));
        assert_eq!(settings.shift_lights, [3000.0, 5500.0, 5500.0, 7500.0]);
        assert_eq!(settings.alarms.len(), 2);
        let water = settings.warn("water").unwrap();
        assert_eq!(
            (water.level(105.0), water.level(111.0), water.level(115.0)),
            (0, 1, 2)
        );
        let oil = settings.warn("oil pressure").unwrap();
        assert!(oil.low);
        assert_eq!((oil.level(40.0), oil.level(8.0), oil.level(5.0)), (0, 1, 2));
        assert_eq!(settings.warn("fuel temp"), None);
        assert_eq!(settings.warn("egt"), None);
        assert_eq!(settings.warn("oil pressure").unwrap().level(7.0), 1);
        assert_eq!(settings.warn_from_rpm("oil pressure"), 0.0);
        let own = Settings::parse(
            &format!(
                "{DEFAULT_FILE}\nwarn fuel temp = 50, 60\nwarn water = off\nwarn oil pressure from rpm = 1500\n"
            ),
            None,
        );
        assert!(own.problems.is_empty(), "{:?}", own.problems);
        assert_eq!(own.warn("fuel temp").unwrap().level(55.0), 1);
        assert_eq!(own.warn("water"), None);
        assert_eq!(own.warn_from_rpm("oil pressure"), 1500.0);
        let old = Settings::parse("knock warn = 70\nwarn nothing = 1, 2\nwarn water = 1", None);
        assert_eq!(old.warn("knock").unwrap().red, 70.0);
        assert_eq!(old.problems.len(), 2);
        assert_eq!(settings.cylinders, 6);
        assert_eq!(settings.egt_banks, 1);
        assert!(
            settings.has_knock
                && settings.has_egt
                && settings.has_fuel_temp
                && settings.has_ethanol
        );
        let bare = Settings::parse("has knock = no\nhas egt = No\nhas ethanol = maybe", None);
        assert!(!bare.has_knock && !bare.has_egt && bare.has_fuel_temp && bare.has_ethanol);
        assert_eq!(bare.problems.len(), 1);
        assert_eq!(settings.speed_from, SpeedFrom::Gps);
        let ecu = Settings::parse("speed from = ECU then GPS", None);
        assert_eq!(ecu.speed_from, SpeedFrom::EcuThenGps);
        assert!(ecu.problems.is_empty());
        assert_eq!(
            settings.alarms[0],
            AlarmRule {
                words: "coolant temperature".into(),
                above: true,
                limit: 115.0
            }
        );
    }

    #[test]
    fn settings_change_places_units_and_report_mistakes() {
        let settings = Settings::parse(
            "show water = Engine Coolant Temp\nunit fuel pressure = kPa\ngps = none\nalarm = oil pressure < 15\nwhat\nshow nowhere = x\nshift lights = 1,2\n",
            None,
        );
        assert_eq!(settings.slot("water"), Some("Engine Coolant Temp"));
        assert_eq!(settings.units, [("fuel pressure".into(), "kPa".into())]);
        assert_eq!(settings.gps, None);
        assert!(!settings.alarms[0].above);
        assert_eq!(settings.problems.len(), 3);
    }

    #[test]
    fn a_change_keeps_the_rest_of_the_file() {
        let text = "# notes\ncylinders = 6\n# unit fuel pressure = kPa\nhas egt = yes\n";
        assert_eq!(
            with_line(text, "cylinders", "4"),
            "# notes\ncylinders = 4\n# unit fuel pressure = kPa\nhas egt = yes\n"
        );
        assert_eq!(
            with_line(text, "unit fuel pressure", "bar"),
            "# notes\ncylinders = 6\nunit fuel pressure = bar\nhas egt = yes\n"
        );
        assert_eq!(
            with_line(text, "warn egt", "850, 950"),
            "# notes\ncylinders = 6\n# unit fuel pressure = kPa\nhas egt = yes\nwarn egt = 850, 950\n"
        );
        // Every setting the screen can change reads back from the default file.
        let mut text = DEFAULT_FILE.to_owned();
        for (key, value) in [
            ("cylinders", "4"),
            ("egt banks", "2"),
            ("speed from", SpeedFrom::EcuThenGps.line()),
            ("has knock", "no"),
            ("warn water", "< 1.5, 0.5"),
            ("warn fuel temp", "50, 60"),
            ("warn oil pressure from rpm", "1500"),
            ("unit coolant temperature", "F"),
            ("shift lights", "3000, 4000, 5000, 6000"),
            ("rpm red", "7000"),
            ("record", "no"),
        ] {
            text = with_line(&text, key, value);
        }
        let read = Settings::parse(&text, None);
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        assert_eq!((read.cylinders, read.egt_banks), (4, 2));
        assert_eq!(read.speed_from, SpeedFrom::EcuThenGps);
        assert!(!read.has_knock && !read.record);
        assert_eq!(read.warn("water").unwrap().line(), "< 1.5, 0.5");
        assert_eq!(read.warn("fuel temp").unwrap().line(), "50, 60");
        assert_eq!(read.warn_from_rpm("oil pressure"), 1500.0);
        assert_eq!(read.shift_lights, [3000.0, 4000.0, 5000.0, 6000.0]);
        assert_eq!(read.rpm_red, 7000.0);
        assert!(
            read.units
                .contains(&("coolant temperature".into(), "F".into()))
        );
    }

    #[test]
    fn an_empty_settings_file_is_written_again_with_the_defaults() {
        let folder = std::env::temp_dir().join(format!("dash-empty-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(FILE_NAME);
        std::fs::write(&path, "").unwrap();
        let settings = Settings::load_or_create(&path);
        assert_eq!(settings.dbc, Some(folder.join("car.dbc")));
        assert_eq!(settings.gps.as_deref(), Some("/dev/ttyAMA0"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_FILE);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_saved_change_replaces_the_file_whole() {
        let folder = std::env::temp_dir().join(format!("dash-save-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(FILE_NAME);
        std::fs::write(&path, DEFAULT_FILE).unwrap();
        let text = save_line(&path, "cylinders", "8").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert_eq!(Settings::parse(&text, None).cylinders, 8);
        assert!(!path.with_extension("conf.new").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
