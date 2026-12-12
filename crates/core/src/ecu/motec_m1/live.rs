//! Live data from an M1: every channel the package describes, each at its
//! own rate or the chosen ceiling, whichever is slower.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use super::display_factor;
use crate::{
    ecu::{
        EcuError, EcuResult,
        live::{LiveChannel, LiveLink, LiveOptions, Said},
        xcp::{self, List, XcpError, XcpLink},
    },
    motec_capture::xcp::XcpCatalog,
};

/// The ceilings offered, in samples a second.
pub(super) const RATES: [f64; 4] = [10.0, 20.0, 50.0, 100.0];
/// Longest stretch of memory asked for in one entry when the ECU does not
/// say what it allows.
const USUAL_RUN: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// A number, shown as stored value x factor.
    Number(f32),
    Signed,
    Unsigned,
}

impl Kind {
    /// What four bytes from the ECU read as. A number the ECU marks as
    /// not a reading is NaN.
    pub(super) fn shown(self, bytes: [u8; 4]) -> f32 {
        let word = u32::from_be_bytes(bytes);
        match self {
            Kind::Number(factor) => {
                let value = f32::from_bits(word);
                if value.is_finite() {
                    value * factor
                } else {
                    f32::NAN
                }
            }
            // The M130 sends the same "no value" in a whole number's
            // place as in a decimal's.
            Kind::Signed | Kind::Unsigned if word == NO_VALUE => f32::NAN,
            Kind::Signed => word as i32 as f32,
            Kind::Unsigned => word as f32,
        }
    }
}

pub(super) struct Wanted {
    pub(super) extension: u8,
    pub(super) address: u32,
    pub(super) channel: LiveChannel,
    pub(super) kind: Kind,
    /// The values the package lists, for a channel that holds one of a few
    /// named states.
    pub(super) allowed: Option<Allowed>,
    event: u16,
}

/// The values a state channel may hold.
pub(super) type Allowed = std::sync::Arc<std::collections::BTreeSet<i64>>;

/// What an M1 sends in place of a value it does not have.
pub(super) const NO_VALUE: u32 = 0x7fc0_0000;
/// How many samples of each kind of data packet are checked against the
/// states the package allows.
pub(super) const CHECKED: usize = 20;
/// The share of state readings that may fall outside the package's states
/// before the package is said not to fit.
pub(super) const MAY_MISS: f64 = 0.05;
/// The longest list of named states handed on with a channel.
const MOST_STATES_NAMED: usize = 12;
/// Fewer state readings than this prove nothing either way.
pub(super) const ENOUGH: usize = 50;

/// What the tuner is told when the ECU's numbers are not this package's.
pub(super) fn does_not_fit(strays: usize, states: usize, what: &str) -> String {
    format!(
        "These numbers do not fit this tune's package: {strays} of {states} readings that should be one of a few named states hold something else. {what}"
    )
}

/// The ECU's text as the screens are given it.
pub(super) fn said(line: String) -> Said {
    match xcp::from_the_tune(&line) {
        Some(plain) => Said {
            text: plain.to_owned(),
            for_tuner: true,
        },
        None => Said {
            text: line,
            for_tuner: false,
        },
    }
}

/// "Inlet.Manifold.Pressure.Value" reads "Inlet Manifold Pressure".
/// "Engine.Speed.Reference.Engine Speed" reads "Engine Speed": a last part
/// that repeats the start of the path is the channel's whole name.
pub(super) fn channel_name(path: &str) -> String {
    let path = path.trim_end_matches(".Value");
    let spaced = path.replace('.', " ");
    match path.rsplit_once('.') {
        Some((_, last)) if spaced.starts_with(&format!("{last} ")) => last.to_owned(),
        _ => spaced,
    }
}

/// What an M1 calls itself when a PC asks the cable who is there. Read
/// from recordings of M1 Tune finding a real M130.
pub const FOUND_AS: &str = "_motec-15._udp.local";

/// The version MoTeC gives a package, by the firmware ID the package
/// carries. A package only holds the ID; these pairs come from opening
/// each version MoTeC Online publishes (28 Nov 2026) and reading its ID,
/// with the version taken from the page it was downloaded from.
const VERSIONS: &[(&str, &str)] = &[
    // GPR (M130)
    ("27893B004C06A74A9954FF05D7AE8106", "1.07.0005"),
    ("41E22FD0A2F38C46B85D8E1CE5E33F31", "1.10.0010"),
    ("A8D02CFC602C2245B588935A6C9C10BF", "1.10.0024"),
    ("2E2E68090362C5438B7091FF3816FA45", "1.10.0042"),
    ("760A1090FF6703459F939B96789B728B", "1.10.0075"),
    ("7F9528088237CB41B4B3194BEBE74B91", "1.10.0077"),
    ("39D9A63AE757B043B2B6FC66609CD9FC", "1.11.0000"),
    ("FF8D23BB9C9AD640AEB3DD267BD4F733", "1.11.0018"),
    ("04BA4A035D680D44BD1896E93542A521", "1.11.0099"),
    ("8A6C81C961AC5D478AC7D9BD01DD8819", "1.11.0122"),
    ("9D16A70E79642F428E80C70B48393E31", "1.11.0163"),
    ("7DDB9A004EE5824DAB0DB07DF00D7D31", "1.11.0203"),
    ("52E88242F457CA46BB65224762EBA373", "1.11.0230"),
    // Nissan Patrol 1997 TB48DE (M130)
    ("F2A51B8557D5B94CA012140CAEBF1BE2", "1.00.0015"),
    ("6E7C94C10AD20A478F9CD6F51A861E05", "1.00.0016"),
    ("8548DB23E6BB2C4BA2ADAE30C849AA0D", "1.00.0017"),
    ("30DC19AEF964DB43BBB550BF908AF803", "1.11.0030"),
    ("13E975EEF4F59B4988FC5828062C3E92", "1.11.0041"),
    ("9517985FE922024A89E814F870AF23F4", "1.11.0099"),
    ("70E1E52EA75A454E9CA11E5170E8C600", "1.11.0170"),
    ("B40A51BC9DD46D488379FEC9EBBF3C11", "1.11.0230"),
];

/// MoTeC's version for a firmware ID, when it is one of the known ones.
pub(super) fn version_of(firmware_id: &str) -> Option<&'static str> {
    VERSIONS
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(firmware_id))
        .map(|(_, version)| *version)
}

/// Said once when the open package is not the one whose live channels
/// have been checked against a real ECU's data.
pub(super) fn not_reviewed(catalog: &XcpCatalog) -> String {
    let identity = catalog.identity();
    let which = match version_of(&identity.firmware_id) {
        Some(version) => format!("{} {version}", identity.project),
        None => format!("{}, a version with no name here", identity.project),
    };
    format!(
        "unitune has not been checked against this tune's package ({which}); only GPR (M130) \
         1.11.0203 has. The channels are read as the package describes them; if the numbers \
         look wrong for their names, do not trust them."
    )
}

fn unavailable(error: impl std::fmt::Display) -> EcuError {
    EcuError::unavailable(error.to_string())
}

pub(super) fn catalog(source: Option<&[u8]>) -> EcuResult<XcpCatalog> {
    let source = source.ok_or_else(|| {
        EcuError::unavailable(
            "Live data needs the package for this tune, which says where each channel lives in the ECU.",
        )
    })?;
    XcpCatalog::from_any_package_with(source, &|| false).map_err(|error| {
        EcuError::unavailable(format!(
            "The package does not describe the ECU's live channels: {error}"
        ))
    })
}

/// Every channel the ECU updates on a clock, with the rate it will be asked
/// for: its own, or the fastest the ceiling allows.
pub(super) fn wanted(catalog: &XcpCatalog, ceiling: f64) -> Vec<Wanted> {
    let events = catalog.events();
    let rate_of = |id: &str| events.iter().find(|event| event.event_id == id);
    // The fastest rate the ceiling allows, for channels that run faster.
    let capped = events
        .iter()
        .filter(|event| event.rate_hz <= ceiling + 1e-9)
        .max_by(|a, b| a.rate_hz.total_cmp(&b.rate_hz));
    let mut found = Vec::new();
    for entry in catalog.entries() {
        let [candidate] = entry.candidates.as_slice() else {
            continue;
        };
        let Some(own) = candidate.update_event_id.as_deref().and_then(rate_of) else {
            continue;
        };
        if candidate.storage_bytes != Some(4) {
            continue;
        }
        let event = match capped {
            Some(capped) if own.rate_hz > capped.rate_hz => capped,
            _ => own,
        };
        let stored = candidate.raw_unit.as_str();
        let (kind, unit) = match candidate.semantic_type.as_str() {
            "f32" => {
                let (factor, unit) = number_shown(stored, &candidate.display_unit);
                (Kind::Number(factor), unit)
            }
            "s32" | "enum" => (Kind::Signed, stored.to_owned()),
            "u32" => (Kind::Unsigned, stored.to_owned()),
            _ => continue,
        };
        // What each value means, where the package names only a few: a
        // long list (every pin, every unit) would swamp a recording's
        // header and is no use on a graph.
        let states: Vec<(i64, String)> = candidate
            .enum_id
            .and_then(|id| catalog.enums().get(&id))
            .filter(|listed| listed.values.len() <= MOST_STATES_NAMED)
            .map(|listed| {
                listed
                    .values
                    .iter()
                    .map(|value| (value.value, value.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let allowed = candidate
            .enum_id
            .and_then(|id| catalog.enums().get(&id))
            .map(|listed| {
                listed
                    .values
                    .iter()
                    .map(|value| value.value)
                    .collect::<std::collections::BTreeSet<i64>>()
            })
            .filter(|allowed| !allowed.is_empty())
            .map(std::sync::Arc::new);
        found.push(Wanted {
            extension: entry.base,
            address: entry.offset,
            allowed,
            channel: LiveChannel {
                name: channel_name(&candidate.source_path),
                unit,
                rate_hz: event.rate_hz,
                states,
            },
            kind,
            event: event.index,
        });
    }
    found
}

/// What a stored decimal is multiplied by to read as M1 Tune shows it,
/// and that unit's name. An angle is turned the way the tables turn it:
/// stored after top dead centre, shown before it.
fn number_shown(stored: &str, display: &str) -> (f32, String) {
    if let Some(factor) = display_factor(stored, display) {
        return (factor as f32, display.to_owned());
    }
    match (stored, display) {
        // Pressure with no stated unit: kPa, as the tables show it.
        ("Pa" | "dPa", "") => (1e-3, "kPa".to_owned()),
        ("deg", _) => super::angle_shown(display).unwrap_or((1.0, stored.to_owned())),
        _ => (1.0, stored.to_owned()),
    }
}

struct Plan {
    channels: Vec<LiveChannel>,
    kinds: Vec<Kind>,
    /// For each channel, the states the package lists for it, if any.
    allowed: Vec<Option<Allowed>>,
    lists: Vec<List>,
    /// For each list and packet: its first channel and how many it carries.
    blocks: BTreeMap<(u16, u8), (usize, usize)>,
}

fn plan(wanted: Vec<Wanted>, largest_packet: usize, longest_run: usize) -> EcuResult<Plan> {
    let mut by_event: BTreeMap<u16, Vec<Wanted>> = BTreeMap::new();
    for channel in wanted {
        by_event.entry(channel.event).or_default().push(channel);
    }
    let mut plan = Plan {
        channels: Vec::new(),
        kinds: Vec::new(),
        allowed: Vec::new(),
        lists: Vec::new(),
        blocks: BTreeMap::new(),
    };
    // Fastest first, so the channels a tuner watches lead the list.
    for (event, group) in by_event.into_iter().rev() {
        let addresses: Vec<(u8, u32)> = group
            .iter()
            .map(|channel| (channel.extension, channel.address))
            .collect();
        let packets = xcp::lay_out(&addresses, largest_packet, longest_run);
        if packets.len() > 0xfb {
            return Err(EcuError::unavailable(
                "The ECU's packets are too small to carry every channel.",
            ));
        }
        let list = plan.lists.len() as u16;
        let mut first = plan.channels.len();
        for (number, packet) in packets.iter().enumerate() {
            let count: usize = packet.iter().map(|entry| usize::from(entry.words)).sum();
            plan.blocks.insert((list, number as u8), (first, count));
            first += count;
        }
        for channel in group {
            plan.channels.push(channel.channel);
            plan.kinds.push(channel.kind);
            plan.allowed.push(channel.allowed);
        }
        plan.lists.push(List { event, packets });
    }
    if plan.channels.is_empty() {
        return Err(EcuError::unavailable(
            "The package lists no live channels for this ECU.",
        ));
    }
    Ok(plan)
}

pub(super) struct M1Live {
    link: XcpLink,
    plan: Plan,
    began: Instant,
    scratch: Vec<f32>,
    odd_packets: usize,
    /// How many samples of each data packet have been checked against the
    /// package's states, and what that found.
    checked: BTreeMap<(u16, u8), usize>,
    states: usize,
    strays: usize,
    judged: bool,
    /// Said once, if the ECU's numbers turn out not to be this package's.
    doubt: Option<String>,
    /// Whether the ECU named this very package when it was connected to:
    /// values are written to no other. Otherwise, why not.
    named: Result<(), String>,
}

/// Connect, ask for every channel and start the stream. `notes` receives
/// the conversation with the ECU whether or not it worked.
/// Where an M1 keeps the record that names the package it runs, as M1
/// Tune reads it on connecting to a real M130.
const NAMES_ITSELF: (u8, u32) = (0x26, 4);

/// Read the `size` bytes of values an ECU holds from address 0, having
/// checked that it says it runs this package. Nothing in the ECU is
/// changed. Returns the bytes and what the ECU calls its package.
pub(super) fn fetch(
    catalog: &XcpCatalog,
    address: &str,
    size: usize,
    notes: &mut Vec<String>,
) -> EcuResult<(Vec<u8>, crate::ecu::xcp::Withheld, String)> {
    let address = xcp::resolve(address).map_err(unavailable)?;
    let mut link = match XcpLink::connect(address) {
        Ok(link) => link,
        Err((error, said)) => {
            notes.extend(said);
            return Err(unavailable(error));
        }
    };
    let result = (|| {
        let project = &catalog.identity().project;
        let named = link
            .read_record(NAMES_ITSELF.0, NAMES_ITSELF.1)
            .map(|record| names_in(&record));
        let says = match named {
            Ok(names) if names.iter().any(|name| name == project) => names.join(", "),
            Ok(names) if !names.is_empty() => {
                return Err(EcuError::not_supported(format!(
                    "The ECU says it runs {}, and the open tune is for {project}. Open a tune saved from this ECU first.",
                    names.join(", ")
                )));
            }
            // It would not say: the size and the values still have to fit.
            _ => "a package it did not name".to_owned(),
        };
        // As M1 Tune reads it when it retrieves a package: the tuning
        // data as one file, with nothing refused. An ECU that will not
        // give it so, or gives something that does not fit this tune,
        // has its memory read piece by piece as before.
        let whole = link
            .read_file(xcp::TUNING_DATA.0, xcp::TUNING_DATA.1, MOST_TUNING_DATA)
            .map_err(|error| error.to_string())
            .and_then(|file| {
                crate::tune_file::values_in_ecu_file(&file).map_err(|error| error.to_string())
            })
            .and_then(|(values, firmware)| {
                if values.len() != size {
                    Err(format!("{} bytes of values, not {size}", values.len()))
                } else if !firmware.eq_ignore_ascii_case(&catalog.identity().firmware_id) {
                    Err(format!("values for firmware {firmware}"))
                } else {
                    Ok(values)
                }
            });
        match whole {
            Ok(values) => {
                link.notes
                    .push("The values came as one file, as M1 Tune reads them".to_owned());
                return Ok((values, xcp::Withheld::new(), says));
            }
            Err(why) => link.notes.push(format!(
                "The values did not come as one file ({why}); reading the ECU's memory instead"
            )),
        }
        match link.read_memory(0, 0, size) {
            Ok((values, withheld)) => Ok((values, withheld, says)),
            Err(error) => {
                // Find out which reads this ECU allows and where, for the
                // notes: the start and the middle of the tune's values,
                // and the memory the live channels are read from.
                link.try_reads(0, 0);
                link.try_reads(0, (size as u32 / 2) & !3);
                link.try_reads(1, 4);
                Err(unavailable(error))
            }
        }
    })();
    link.close();
    notes.append(&mut link.notes);
    result
}

/// Change values in a running ECU: each word is where it sits, what the
/// ECU should hold there now, and what to put there. Refused unless the
/// ECU names this very package and version. See
/// [`XcpLink::write_words`]; nothing is saved in the ECU.
pub(super) fn send(
    catalog: &XcpCatalog,
    address: &str,
    words: &[(u32, [u8; 4], [u8; 4])],
    notes: &mut Vec<String>,
) -> EcuResult<()> {
    let address = xcp::resolve(address).map_err(unavailable)?;
    let mut link = match XcpLink::connect(address) {
        Ok(link) => link,
        Err((error, said)) => {
            notes.extend(said);
            return Err(unavailable(error));
        }
    };
    let names = link
        .read_record(NAMES_ITSELF.0, NAMES_ITSELF.1)
        .map(|record| names_in(&record))
        .unwrap_or_default();
    let outcome = match named_as(catalog, &names) {
        Err(why) => Err(EcuError::unavailable(why)),
        Ok(()) => link.write_words(0, words).map_err(unwritten),
    };
    link.close();
    notes.append(&mut link.notes);
    outcome
}

/// Whether an ECU that names itself in `names` runs this very package
/// and version, or why values will not be written to it.
fn named_as(catalog: &XcpCatalog, names: &[String]) -> Result<(), String> {
    if is_the_one(catalog, names) {
        return Ok(());
    }
    let says = match names.is_empty() {
        true => "The ECU would not say which package it runs".to_owned(),
        false => format!("The ECU says it runs {}", names.join(", ")),
    };
    Err(format!(
        "{says}, and values are only written to an ECU that names this tune's own package and version. Nothing was written."
    ))
}

/// A write that stopped, in words for the tuner.
fn unwritten(stopped: xcp::Unwritten) -> EcuError {
    let so_far = match stopped.written {
        0 => "Nothing was written.".to_owned(),
        1 => "One value had been written by then.".to_owned(),
        many => format!("{many} values had been written by then."),
    };
    EcuError::unavailable(format!(
        "{} {so_far} Read the tune from the ECU again to see what it holds.",
        stopped.why
    ))
}

/// What an ECU says it runs: the readable words of the record in which
/// it names its package. Empty when it will not say. Nothing in the ECU
/// is changed.
/// The longest tuning data file worth reading. A real one was 270,232
/// bytes.
const MOST_TUNING_DATA: usize = 16 << 20;

/// The longest file a save is expected to hand over. A real one was
/// 11,472 bytes.
const MOST_OF_A_SAVED_FILE: usize = 1 << 20;

pub(super) fn says_it_runs(address: &str, notes: &mut Vec<String>) -> EcuResult<Vec<String>> {
    let address = xcp::resolve(address).map_err(unavailable)?;
    let mut link = match XcpLink::connect(address) {
        Ok(link) => link,
        Err((error, said)) => {
            notes.extend(said);
            return Err(unavailable(error));
        }
    };
    let names = link
        .read_record(NAMES_ITSELF.0, NAMES_ITSELF.1)
        .map(|record| names_in(&record))
        .unwrap_or_default();
    link.close();
    notes.append(&mut link.notes);
    Ok(names)
}

/// Whether a package is the very one an ECU says it runs: the same
/// project and the same version. A package whose version is not known
/// (see `VERSIONS`) is never taken for it.
pub(super) fn is_the_one(catalog: &XcpCatalog, says: &[String]) -> bool {
    let identity = catalog.identity();
    let Some(version) = version_of(&identity.firmware_id) else {
        return false;
    };
    // The ECU writes 01.11.0203 where MoTeC's site writes 1.11.0203.
    let plain = |text: &str| text.trim_start_matches('0').to_owned();
    says.contains(&identity.project) && says.iter().any(|said| plain(said) == plain(version))
}

/// The readable words in one of the ECU's records.
fn names_in(record: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for run in record.split(|byte| !(0x20..0x7f).contains(byte)) {
        let name = String::from_utf8_lossy(run).trim().to_owned();
        if name.len() >= 5 && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

pub(super) fn connect(
    catalog: &XcpCatalog,
    options: &LiveOptions,
    notes: &mut Vec<String>,
) -> EcuResult<Box<dyn LiveLink>> {
    let address = xcp::resolve(&options.address).map_err(unavailable)?;
    let mut link = match XcpLink::connect(address) {
        Ok(link) => link,
        Err((error, said)) => {
            notes.extend(said);
            return Err(unavailable(error));
        }
    };
    if !catalog.identity().reviewed {
        notes.push(not_reviewed(catalog));
    }
    // Asked before the stream starts, as M1 Tune does on connecting.
    let names = link
        .read_record(NAMES_ITSELF.0, NAMES_ITSELF.1)
        .map(|record| names_in(&record))
        .unwrap_or_default();
    let named = named_as(catalog, &names);
    let result = start(&mut link, catalog, options);
    notes.append(&mut link.notes);
    match result {
        Ok(plan) => Ok(Box::new(M1Live {
            link,
            plan,
            began: Instant::now(),
            scratch: Vec::new(),
            odd_packets: 0,
            checked: BTreeMap::new(),
            states: 0,
            strays: 0,
            judged: false,
            doubt: None,
            named,
        })),
        Err(error) => {
            link.close();
            notes.append(&mut link.notes);
            Err(error)
        }
    }
}

fn start(link: &mut XcpLink, catalog: &XcpCatalog, options: &LiveOptions) -> EcuResult<Plan> {
    let limits = link.limits;
    let run = limits.longest_run.unwrap_or(USUAL_RUN);
    let first = plan(
        wanted(catalog, options.max_rate_hz),
        limits.largest_packet,
        run,
    )?;
    match link.start(&first.lists) {
        Ok(()) => return Ok(first),
        // A refusal may be about how the addresses were grouped: try again
        // with one value to an entry, the plainest form there is.
        Err(XcpError::Refused { doing, code }) if run > 1 => link.notes.push(format!(
            "Refused while {doing} ({}). Trying again with one value per entry.",
            xcp::refusal(code)
        )),
        Err(error) => return Err(unavailable(error)),
    }
    let plain = plan(
        wanted(catalog, options.max_rate_hz),
        limits.largest_packet,
        1,
    )?;
    link.start(&plain.lists).map_err(unavailable)?;
    Ok(plain)
}

impl LiveLink for M1Live {
    fn channels(&self) -> &[LiveChannel] {
        &self.plan.channels
    }

    fn read(&mut self, wait: Duration, sink: &mut dyn FnMut(f64, usize, &[f32])) -> EcuResult<()> {
        for data in self.link.receive(wait).map_err(unavailable)? {
            let Some(&(first, count)) = self.plan.blocks.get(&(data.list, data.packet)) else {
                self.odd_packets += 1;
                continue;
            };
            if data.values.len() != count * 4 {
                self.odd_packets += 1;
                continue;
            }
            self.check(&data, first, count);
            self.scratch.clear();
            for (bytes, kind) in data
                .values
                .as_chunks::<4>()
                .0
                .iter()
                .zip(&self.plan.kinds[first..first + count])
            {
                self.scratch.push(kind.shown(*bytes));
            }
            let seconds = data.at.saturating_duration_since(self.began).as_secs_f64();
            sink(seconds, first, &self.scratch);
        }
        Ok(())
    }

    fn close(&mut self) {
        self.link.close();
    }

    fn holds(&mut self, first: u32, length: usize, notes: &mut Vec<String>) -> EcuResult<Vec<u8>> {
        let read = self.link.read_memory(0, first, length);
        notes.append(&mut self.link.notes);
        match read.map_err(unavailable)? {
            (bytes, withheld) if withheld.is_empty() => Ok(bytes),
            _ => Err(EcuError::unavailable(
                "The ECU would not give all of those values just now.",
            )),
        }
    }

    fn change(&mut self, places: &[crate::ecu::Place], notes: &mut Vec<String>) -> EcuResult<()> {
        if let Err(why) = &self.named {
            return Err(EcuError::unavailable(why.clone()));
        }
        let outcome = self.link.write_words(0, places).map_err(unwritten);
        notes.append(&mut self.link.notes);
        outcome
    }

    fn keep(
        &mut self,
        keep: &crate::ecu::Keep,
        notes: &mut Vec<String>,
    ) -> EcuResult<crate::ecu::Kept> {
        if let Err(why) = &self.named {
            return Err(EcuError::unavailable(why.clone()));
        }
        // What the ECU counts as not saved, before and after. It is
        // asked, never relied on: an ECU that will not say is still saved.
        // The file to hand over: the ECU's own, read back from it as M1
        // Tune reads it, or failing that the one the open tune holds.
        let its_own = self
            .link
            .read_file(xcp::KEPT_FILE.0, xcp::KEPT_FILE.1, MOST_OF_A_SAVED_FILE)
            .ok()
            .filter(|file| XcpLink::is_a_saved_file(file));
        let its_own_file = its_own.is_some();
        let Some(file) = its_own.or_else(|| keep.file.clone()) else {
            notes.append(&mut self.link.notes);
            return Err(EcuError::unavailable(
                "The ECU did not give the file a save has to hand back to it, and the open tune holds none. Nothing was saved. Open an archive of this ECU's tune exported from M1 Tune and try again.",
            ));
        };
        self.link.notes.push(
            if its_own_file {
                "The file handed over is the ECU's own, read from it just now"
            } else {
                "The ECU did not give its own file; the open tune's is handed over"
            }
            .to_owned(),
        );
        let before = self.link.unsaved().ok();
        let saved = self.link.save(&file);
        let after = match &saved {
            Ok(()) => self.link.unsaved().ok(),
            Err(_) => None,
        };
        notes.append(&mut self.link.notes);
        saved.map_err(unavailable)?;
        Ok(crate::ecu::Kept {
            before,
            after,
            its_own_file,
        })
    }

    fn said(&mut self) -> Vec<Said> {
        let doubt = self.doubt.take().map(|text| Said {
            text,
            for_tuner: true,
        });
        doubt
            .into_iter()
            .chain(std::mem::take(&mut self.link.said).into_iter().map(said))
            .collect()
    }
}

impl M1Live {
    /// Look at the first few samples of each data packet: a channel the
    /// package says holds one of a few named states should hold one. When
    /// the ECU is running a different package or firmware its memory is
    /// laid out differently, other numbers sit in those places, and every
    /// channel name on the screen is wrong. Say so, once.
    fn check(&mut self, data: &xcp::Data, first: usize, count: usize) {
        if self.judged {
            return;
        }
        let seen = self.checked.entry((data.list, data.packet)).or_insert(0);
        if *seen < CHECKED {
            *seen += 1;
            for (bytes, allowed) in data
                .values
                .as_chunks::<4>()
                .0
                .iter()
                .zip(&self.plan.allowed[first..first + count])
            {
                let Some(allowed) = allowed else {
                    continue;
                };
                let raw = u32::from_be_bytes(*bytes);
                if raw == NO_VALUE {
                    continue;
                }
                self.states += 1;
                if !allowed.contains(&i64::from(raw as i32)) {
                    self.strays += 1;
                }
            }
        }
        // Judge once every kind of packet has been looked at enough.
        if self.checked.len() == self.plan.blocks.len()
            && self.checked.values().all(|seen| *seen >= CHECKED)
        {
            self.judged = true;
            if self.states >= ENOUGH && self.strays as f64 > self.states as f64 * MAY_MISS {
                self.doubt = Some(does_not_fit(
                    self.strays,
                    self.states,
                    "The ECU is most likely running a different package or firmware from the one that is open, so the channel names on this screen cannot be trusted. Open the tune and package that are in the ECU.",
                ));
            }
        }
    }
}

/// A stand-in ECU on this computer that answers like the real one and
/// sends made-up engine data for the package's channels.
/// The stand-in ECU for this package. With `holds`, a tune's values, it
/// holds those as a real ECU holds its tune and names this package as
/// the one it runs, so reading the tune from it and sending values to it
/// can be tried at a desk.
pub(super) fn pretend(
    catalog: &XcpCatalog,
    holds: Option<Vec<u8>>,
) -> EcuResult<xcp::pretend::PretendEcu> {
    // The record a real M130 names its package in: each word in a small
    // record of its own.
    let identity = catalog.identity();
    let mut naming = vec![0u8; 28];
    naming[..2].copy_from_slice(b"Mo");
    for word in [
        Some(identity.project.as_str()),
        version_of(&identity.firmware_id),
    ]
    .into_iter()
    .flatten()
    {
        naming.extend(b"Mo\x00\x00\x00\x01\x00\x00\x00\x00");
        naming.extend((word.len() as u16).to_be_bytes());
        naming.extend(word.as_bytes());
        naming.extend([0, 0]);
    }
    let word_of = |bytes: &[u8], at: usize| {
        let mut four = [0u8; 4];
        for (place, byte) in four.iter_mut().enumerate() {
            *byte = bytes.get(at + place).copied().unwrap_or(0);
        }
        u32::from_be_bytes(four)
    };
    #[derive(Clone, Copy)]
    enum Made {
        Speed,
        Manifold,
        Lambda,
        Steady(f32),
        Wave,
        Count,
        /// A channel that holds one of a few named states: it steps
        /// between two the package lists, as a real one would.
        State(i32, i32),
        /// A fuel cut state: none, except at the rev limit near the top
        /// of the sweep, so a review has both to work with.
        Cut,
    }
    let mut made = BTreeMap::new();
    for entry in catalog.entries() {
        let Some(candidate) = entry.candidates.first() else {
            continue;
        };
        let name = candidate.source_path.as_str();
        let kind = if candidate.semantic_type != "f32"
            && name.contains("Fuel")
            && name.contains("Cut")
            && name.contains("State")
        {
            Made::Cut
        } else if let Some(listed) = candidate
            .enum_id
            .and_then(|id| catalog.enums().get(&id))
            .filter(|listed| !listed.values.is_empty())
        {
            let first = listed.values[0].value as i32;
            let second = listed
                .values
                .get(1)
                .map_or(first, |value| value.value as i32);
            Made::State(first, second)
        } else if candidate.semantic_type != "f32" {
            Made::Count
        } else if name.ends_with("Reference.Engine Speed") {
            Made::Speed
        } else if name.starts_with("Inlet.Manifold.Pressure") && candidate.raw_unit == "Pa" {
            Made::Manifold
        } else if name.starts_with("Exhaust.Lambda") && candidate.raw_unit == "LA" {
            Made::Lambda
        } else if candidate.raw_unit == "LA" {
            Made::Steady(0.9)
        } else if candidate.raw_unit == "C" {
            Made::Steady(84.0)
        } else {
            Made::Wave
        };
        made.insert((entry.base, entry.offset), kind);
    }
    let periods = catalog
        .events()
        .iter()
        .map(|event| event.period_seconds)
        .collect();
    let memory = move |extension: u8, address: u32, seconds: f64| -> u32 {
        // What it runs. The stand-in reads on from where the last read
        // ended; a real ECU gives a record's start, then all of it.
        if extension == NAMES_ITSELF.0 && holds.is_some() {
            return match address as usize {
                12 => naming.len() as u32,
                at if at < 16 => word_of(&naming, at.saturating_sub(4)),
                at => word_of(&naming, at - 16),
            };
        }
        // The tune it holds, wherever no live channel lives.
        if extension == 0
            && !made.contains_key(&(extension, address))
            && let Some(held) = holds
                .as_ref()
                .filter(|held| (address as usize) < held.len())
        {
            return word_of(held, address as usize);
        }
        // A gentle pull through the revs every twenty seconds.
        let sweep = (seconds / 20.0).fract();
        let revs = 900.0 + 5600.0 * (sweep * 2.0).min(2.0 - sweep * 2.0);
        let value = match made.get(&(extension, address)).copied() {
            Some(Made::Speed) => revs * 6.0,
            Some(Made::Manifold) => 30_000.0 + (revs - 900.0) * 26.0,
            Some(Made::Lambda) => 0.9 + 0.05 * (seconds * 3.0).sin(),
            Some(Made::Steady(value)) => f64::from(value),
            Some(Made::Count) => return (seconds as u32) % 4,
            Some(Made::State(first, second)) => {
                return if (seconds as u32 / 2).is_multiple_of(2) {
                    first as u32
                } else {
                    second as u32
                };
            }
            Some(Made::Cut) => return u32::from(revs > 6300.0),
            Some(Made::Wave) | None => {
                let phase = f64::from(address % 97);
                0.5 + 0.5 * (seconds * 0.7 + phase).sin()
            }
        };
        (value as f32).to_bits()
    };
    xcp::pretend::PretendEcu::start(Box::new(memory), periods, 1400, false).map_err(unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_bytes_read_as_the_channel_says_and_no_value_is_no_reading() {
        assert_eq!(Kind::Number(0.5).shown(8.0f32.to_bits().to_be_bytes()), 4.0);
        assert_eq!(Kind::Signed.shown((-2i32).to_be_bytes()), -2.0);
        assert_eq!(Kind::Unsigned.shown(7u32.to_be_bytes()), 7.0);
        // What a recorded M130 sent where it had nothing to send.
        for kind in [Kind::Number(1.0), Kind::Signed, Kind::Unsigned] {
            assert!(kind.shown(NO_VALUE.to_be_bytes()).is_nan());
        }
    }

    #[test]
    fn a_live_angle_reads_the_way_its_table_does() {
        assert_eq!(number_shown("deg", "dBTDC"), (-1.0, "°BTDC".to_owned()));
        assert_eq!(number_shown("deg", "dRTD"), (1.0, "° retard".to_owned()));
        assert_eq!(number_shown("deg", "deg"), (1.0, "deg".to_owned()));
        assert_eq!(number_shown("deg", "odd"), (1.0, "deg".to_owned()));
        assert_eq!(number_shown("Pa", "kPa"), (1e-3, "kPa".to_owned()));
        assert_eq!(number_shown("Pa", ""), (1e-3, "kPa".to_owned()));
        assert_eq!(number_shown("ratio", "%Trim"), (1.0, "ratio".to_owned()));
    }

    fn channel(event: u16, address: u32) -> Wanted {
        Wanted {
            extension: 1,
            address,
            channel: LiveChannel {
                name: format!("c{address}"),
                unit: String::new(),
                rate_hz: f64::from(event),
                states: Vec::new(),
            },
            kind: Kind::Signed,
            allowed: None,
            event,
        }
    }

    #[test]
    fn channels_are_listed_in_the_order_their_packets_carry_them() {
        assert_eq!(
            channel_name("Inlet.Manifold.Pressure.Value"),
            "Inlet Manifold Pressure"
        );
        assert_eq!(
            channel_name("Engine.Speed.Reference.Engine Speed"),
            "Engine Speed"
        );
        assert_eq!(
            channel_name("Engine.Speed.Limit.Value"),
            "Engine Speed Limit"
        );
        let wanted = vec![
            channel(3, 0),
            channel(6, 8),
            channel(3, 4),
            channel(6, 12),
            channel(6, 40),
        ];
        // Room for two values a packet.
        let plan = plan(wanted, xcp::DATA_HEADER + 8, 60).unwrap();
        let names: Vec<&str> = plan.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["c8", "c12", "c40", "c0", "c4"],
            "fastest rate first"
        );
        assert_eq!(plan.lists.len(), 2);
        assert_eq!(plan.lists[0].event, 6);
        assert_eq!(plan.blocks[&(0, 0)], (0, 2));
        assert_eq!(plan.blocks[&(0, 1)], (2, 1));
        assert_eq!(plan.blocks[&(1, 0)], (3, 2));
        assert!(super::plan(Vec::new(), 1400, 60).is_err());
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn words_are_picked_out_of_what_the_ecu_says_it_runs() {
        // Laid out as a real M130's answer is: each word in a small
        // record of its own.
        let mut record = Vec::new();
        for word in ["GPR (M130)", "01.11.0203", "July 2019"] {
            record.extend(b"Mo\x00\x00\x00\x01\x00\x00\x00\x00\x00\x0a");
            record.extend(word.as_bytes());
            record.extend([0, 0]);
        }
        assert_eq!(names_in(&record), ["GPR (M130)", "01.11.0203", "July 2019"]);
    }

    #[test]
    fn a_known_firmware_id_is_named_by_its_version() {
        assert_eq!(
            version_of("7DDB9A004EE5824DAB0DB07DF00D7D31"),
            Some("1.11.0203")
        );
        assert_eq!(
            version_of("7ddb9a004ee5824dab0db07df00d7d31"),
            Some("1.11.0203")
        );
        assert_eq!(version_of("SYNTHETIC-OTHER-FIRMWARE"), None);
        // No ID is listed twice: the same number in two packages is two IDs.
        let mut ids: Vec<_> = VERSIONS.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), VERSIONS.len());
    }
}
