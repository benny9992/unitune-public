//! The channel list: every signal of every message the DBC can decode,
//! named as unitune names them when it opens a CAN dump with that DBC,
//! then the GPS channels. Each message's signals sit side by side, so one
//! CAN frame is one block in the `.unilog`.

use std::collections::{BTreeMap, HashMap};

use ecuworkbench_core::ecu::live::LiveChannel;
use ecuworkbench_core::log::can::{CanMessageKey, DbcDocument};

use crate::frame::Frame;
use crate::settings::Settings;
use crate::units;

/// The GPS channels, in the order they are recorded.
pub const GPS_CHANNELS: [(&str, &str); 7] = [
    ("GPS Speed", "km/h"),
    ("GPS Latitude", "deg"),
    ("GPS Longitude", "deg"),
    ("GPS Heading", "deg"),
    ("GPS Altitude", "m"),
    ("GPS Satellites", ""),
    ("GPS Fix", ""),
];

/// What other ECUs' DBCs call a channel the dash asks for, as unitune's
/// Logs screen has it. Tried in order, only when the words find nothing.
const OTHER_NAMES: [(&[&str], &[&[&str]]); 18] = [
    (&["engine", "speed"], &[&["rpm"]]),
    (
        &["inlet", "manifold", "pressure"],
        &[&["manifold", "pressure"], &["map"]],
    ),
    (
        &["coolant", "temperature"],
        &[&["coolant", "temp"], &["clt"]],
    ),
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
        &[
            &["lambda", "target"],
            &["target", "lambda"],
            &["lambda", "aim"],
        ],
    ),
    (
        &["battery", "voltage"],
        &[&["battery", "v"], &["vbatt"], &["battery"]],
    ),
    (
        &["engine", "oil", "pressure"],
        &[&["oil", "pressure"], &["oil", "press"]],
    ),
    (
        &["engine", "oil", "temperature"],
        &[&["oil", "temperature"], &["oil", "temp"]],
    ),
    (&["fuel", "pressure"], &[&["fuel", "press"]]),
    (
        &["boost", "pressure", "aim"],
        &[&["boost", "aim"], &["boost", "target"]],
    ),
    (
        &["gps", "speed"],
        &[&["vehicle", "speed"], &["wheel", "speed"]],
    ),
    (&["knock", "level"], &[&["knock"]]),
    (&["fuel", "temperature"], &[&["fuel", "temp"]]),
    (
        &["fuel", "composition"],
        &[&["ethanol"], &["flex", "fuel"], &["fuel", "ethanol"]],
    ),
    // An M1 General DBC has exhaust temperatures per bank, not per cylinder.
    (
        &["exhaust", "temperature", "cylinder", "1"],
        &[&["exhaust", "temperature", "bank", "1"]],
    ),
    (
        &["exhaust", "temperature", "cylinder", "2"],
        &[&["exhaust", "temperature", "bank", "2"]],
    ),
    (&["coolant", "temp"], &[&["clt"]]),
];

pub fn words(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Clone)]
pub struct ChannelMap {
    pub channels: Vec<LiveChannel>,
    /// Unit and scale each channel is shown in.
    pub shown: Vec<Shown>,
    /// The value each channel has when the ECU sends all ones, its way of
    /// saying "not fitted" or "no reading" (an M1 sends 6553.5 °C for an
    /// exhaust temperature it has no sensor for); `None` for channels too
    /// narrow or signed.
    pub not_sent: Vec<Option<(f64, f64)>>,
    dbc: Option<DbcDocument>,
    /// Each decodable message and where its signals start in `channels`.
    first: HashMap<CanMessageKey, usize>,
    /// Where the GPS channels start.
    pub gps_first: usize,
    /// The channel count from CAN alone.
    pub can_channels: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub unit: String,
    pub scale: f64,
    pub offset: f64,
}

impl Shown {
    pub fn apply(&self, base: f64) -> f64 {
        base * self.scale + self.offset
    }
    /// A limit typed in the shown unit, back in the recorded unit.
    pub fn to_base(&self, shown: f64) -> f64 {
        (shown - self.offset) / self.scale
    }
}

impl ChannelMap {
    pub fn new(dbc: Option<DbcDocument>, settings: &Settings) -> Self {
        let mut channels = Vec::new();
        let mut not_sent = Vec::new();
        let mut first = HashMap::new();
        if let Some(dbc) = &dbc {
            let supported: BTreeMap<_, _> = dbc
                .messages()
                .iter()
                .filter(|(_, message)| message.supported() && !message.signals.is_empty())
                .collect();
            let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
            for message in supported.values() {
                for signal in &message.signals {
                    *seen.entry(signal.name.as_str()).or_default() += 1;
                }
            }
            for (key, message) in &supported {
                first.insert(**key, channels.len());
                for signal in &message.signals {
                    let plain = signal.name.replace('_', " ");
                    let name = if seen[signal.name.as_str()] > 1 {
                        format!("{plain} ({:#X})", key.frame_id)
                    } else {
                        plain
                    };
                    not_sent.push((!signal.signed && (8..=32).contains(&signal.width)).then(
                        || {
                            let ones = ((1u64 << signal.width) - 1) as f64;
                            (
                                ones * signal.factor + signal.offset,
                                signal.factor.abs() / 2.0,
                            )
                        },
                    ));
                    channels.push(LiveChannel {
                        name,
                        unit: signal.unit.clone(),
                        // Unknown: unitune then lays readings out at the
                        // pace they came.
                        rate_hz: 0.0,
                        states: Vec::new(),
                    });
                }
            }
        }
        let can_channels = channels.len();
        let gps_first = channels.len();
        for (name, unit) in GPS_CHANNELS {
            channels.push(LiveChannel {
                name: name.into(),
                unit: unit.into(),
                rate_hz: 0.0,
                states: if name == "GPS Fix" {
                    vec![
                        (0, "No fix".into()),
                        (1, "Fix".into()),
                        (2, "Differential fix".into()),
                    ]
                } else {
                    Vec::new()
                },
            });
        }
        not_sent.resize(channels.len(), None);
        let mut map = Self {
            not_sent,
            shown: Vec::new(),
            channels,
            dbc,
            first,
            gps_first,
            can_channels,
        };
        map.set_units(settings);
        map
    }

    /// Set the unit each channel is shown in: its default, or the one the
    /// settings pick for it.
    pub fn set_units(&mut self, settings: &Settings) {
        self.shown = self
            .channels
            .iter()
            .map(|channel| {
                let unit = units::default_shown(&channel.name, &channel.unit);
                let (scale, offset) = units::conversion(&channel.unit, &unit).unwrap_or((1.0, 0.0));
                Shown {
                    unit,
                    scale,
                    offset,
                }
            })
            .collect();
        for (wanted, unit) in &settings.units {
            if let Some(index) = self.find(wanted)
                && let Some((scale, offset)) = units::conversion(&self.channels[index].unit, unit)
            {
                self.shown[index] = Shown {
                    unit: unit.clone(),
                    scale,
                    offset,
                };
            }
        }
    }

    /// Whether this value is the ECU's "not sent" (all ones).
    pub fn is_not_sent(&self, channel: usize, value: f64) -> bool {
        self.not_sent
            .get(channel)
            .copied()
            .flatten()
            .is_some_and(|(ones, near)| (value - ones).abs() <= near.max(1e-6))
    }

    /// Decode a frame into `values`; returns where they start in the
    /// channel list, or `None` for a frame the DBC does not describe.
    /// A signal that cannot be read from this frame is NaN.
    pub fn decode(&self, frame: &Frame, values: &mut Vec<f32>) -> Option<usize> {
        let dbc = self.dbc.as_ref()?;
        let key = CanMessageKey {
            frame_id: frame.id,
            extended: frame.extended,
        };
        let first = *self.first.get(&key)?;
        let message = dbc.messages().get(&key)?;
        values.clear();
        values.extend(message.signals.iter().map(|signal| {
            dbc.decode_number(frame.payload(), message, signal)
                .map_or(f32::NAN, |value| value as f32)
        }));
        Some(first)
    }

    /// The channel named by these words, as unitune's Logs screen finds
    /// one: the exact name, then a name holding every word, then the
    /// names other ECUs use for it.
    pub fn find(&self, wanted: &str) -> Option<usize> {
        let wanted = words(wanted);
        if wanted.is_empty() {
            return None;
        }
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
                    named
                        .iter()
                        .enumerate()
                        .filter(|(_, name)| {
                            wanted
                                .iter()
                                .all(|word| name.iter().any(|part| part == word))
                        })
                        .min_by_key(|(_, name)| name.len())
                        .map(|(index, _)| index)
                })
        };
        let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
        look(&wanted).or_else(|| {
            OTHER_NAMES
                .iter()
                .filter(|(full, _)| *full == wanted.as_slice())
                .flat_map(|(_, others)| others.iter())
                .find_map(|other| match other {
                    [one] => named
                        .iter()
                        .position(|name| name.len() == 1 && name[0] == *one),
                    several => look(several),
                })
        })
    }

    pub fn messages(&self) -> usize {
        self.first.len()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A DBC shaped like an M1's, with two messages sharing a signal name.
    pub(crate) const DBC: &[u8] = b"VERSION \"SYNTHETIC dash\"\n\
BO_ 1600 Engine: 8 ECU\n SG_ Engine_Speed : 7|16@0+ (1,0) [0|65535] \"rpm\" ECU\n SG_ Inlet_Manifold_Pressure : 23|16@0+ (0.1,0) [0|6553.5] \"kPa\" ECU\n SG_ Coolant_Temperature : 39|16@0- (0.1,0) [-50|200] \"C\" ECU\n SG_ Diagnostic : 55|8@0+ (1,0) [0|255] \"\" ECU\n\
BO_ 1601 Fluids: 8 ECU\n SG_ Engine_Oil_Pressure : 7|16@0+ (0.1,0) [0|6553.5] \"kPa\" ECU\n SG_ Fuel_Pressure : 23|16@0+ (0.1,0) [0|6553.5] \"kPa\" ECU\n SG_ Exhaust_Lambda : 39|16@0+ (0.001,0) [0|65.535] \"LA\" ECU\n SG_ Diagnostic : 55|8@0+ (1,0) [0|255] \"\" ECU\n";

    pub(crate) fn map() -> ChannelMap {
        ChannelMap::new(
            Some(DbcDocument::from_bytes(DBC).unwrap()),
            &Settings::default(),
        )
    }

    #[test]
    fn channels_are_named_as_unitune_names_them() {
        let map = map();
        let names: Vec<&str> = map.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            &names[..8],
            [
                "Engine Speed",
                "Inlet Manifold Pressure",
                "Coolant Temperature",
                "Diagnostic (0x640)",
                "Engine Oil Pressure",
                "Fuel Pressure",
                "Exhaust Lambda",
                "Diagnostic (0x641)",
            ]
        );
        assert_eq!(map.gps_first, 8);
        assert_eq!(map.channels[8].name, "GPS Speed");
        assert_eq!(map.shown[4].unit, "psi");
        assert_eq!(map.shown[1].unit, "kPa");
    }

    #[test]
    fn a_frame_decodes_to_one_block() {
        let map = map();
        let mut values = Vec::new();
        let frame = Frame::new(1600, false, &[0x1b, 0x58, 0x03, 0xe8, 0xff, 0xf6, 7, 0]);
        assert_eq!(map.decode(&frame, &mut values), Some(0));
        assert_eq!(values, [7000.0, 100.0, -1.0, 7.0]);
        assert_eq!(
            map.decode(&Frame::new(1602, false, &[0; 8]), &mut values),
            None
        );
        // The wrong length is not guessed at.
        assert_eq!(
            map.decode(&Frame::new(1600, false, &[0; 4]), &mut values),
            Some(0)
        );
        assert!(values.iter().all(|v| v.is_nan()));
    }

    #[test]
    fn find_uses_words_and_other_names() {
        let map = map();
        assert_eq!(map.find("engine speed"), Some(0));
        assert_eq!(map.find("Engine_Oil_Pressure"), Some(4));
        assert_eq!(map.find("oil pressure"), Some(4));
        assert_eq!(map.find("coolant temp"), None);
        assert_eq!(map.find("coolant temperature"), Some(2));
        assert_eq!(map.find("gps speed"), Some(8));
        assert_eq!(map.find("inlet air temperature"), None);
    }
}
