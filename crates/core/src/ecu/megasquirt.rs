//! MegaSquirt tunes (TunerStudio `.msq`) for any firmware.
//!
//! A tune file names every table and setting it holds, with its size, unit
//! and decimal places. The firmware's definition file (`mainController.ini`
//! in a TunerStudio project, `ms3.ini` in a firmware release) adds which
//! axes belong to which table, each value's limits and step, and the
//! choices an option takes. With both, every table, curve and single
//! setting is shown and can be changed; the tune alone is shown view only.
//!
//! A saved file is the original with only the changed values rewritten.

use std::collections::BTreeMap;

use super::{
    AdapterDescriptor, Availability, Axis, AxisRole, AxisRoom, Capabilities, Cell, Detection,
    DocumentIdentity, EcuAdapter, EcuError, EcuResult, EditPolicy, ExportFormat, ExportOutput,
    InputSlot, Reshape, Site, SourceBytes, Table, TableDraft, TableId, TableSummary, TuneDocument,
    check_inputs,
};
use super::{
    live::{LiveChannel, LiveLink, LiveOptions},
    ts,
};

pub const ID: &str = "megasquirt";
const NO_DEFINITION: &str = "Add the firmware's definition file (mainController.ini from the TunerStudio project) to edit. It gives each value's limits and each table's axes.";
const OTHER_BUILD: &str =
    ". The definition file is from a build on a different day with the same layout.";
const NO_LIVE_DEFINITION: &str = "Live data needs the firmware's definition file, which says where each live value sits in the ECU.";
const NO_LIVE_LINK: &str = "This ECU's definition file describes a connection this app cannot make yet. Only ECUs reached over a network address in the rusEFI way can be watched live.";
/// The ceilings offered, in samples a second.
const RATES: [f64; 3] = [10.0, 20.0, 50.0];
const NO_CHOICES: &str =
    "The definition file does not list this option's choices in one way, so it is view only.";
const FORMAT: ExportFormat = ExportFormat {
    key: "msq",
    label: "TunerStudio tune (MSQ)",
    extension: "msq",
};
const INPUTS: [InputSlot; 2] = [
    InputSlot {
        key: "tune",
        label: "MSQ tune",
        required: true,
        hint: "A tune saved by TunerStudio.",
        extensions: &["msq"],
    },
    InputSlot {
        key: "definition",
        label: "Definition file",
        required: false,
        hint: "mainController.ini from the TunerStudio project's projectCfg folder, or the ms3.ini that came with the firmware.",
        extensions: &["ini"],
    },
];

pub struct MegaSquirt;

impl EcuAdapter for MegaSquirt {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: ID,
            brand: "MegaSquirt",
            profile: "TunerStudio MSQ",
        }
    }

    fn inputs(&self) -> Vec<InputSlot> {
        INPUTS.to_vec()
    }

    fn detect(&self, file_name: &str, head: &[u8]) -> Detection {
        let root = String::from_utf8_lossy(head).contains("<msq");
        let named = file_name.to_ascii_lowercase().ends_with(".msq");
        match (root, named) {
            (true, true) => Detection::Match,
            (true, false) | (false, true) => Detection::Possible,
            (false, false) => Detection::No,
        }
    }

    fn open(&self, sources: &[SourceBytes<'_>]) -> EcuResult<Box<dyn TuneDocument>> {
        check_inputs(&INPUTS, sources)?;
        let bytes = |key| {
            sources
                .iter()
                .find(|source| source.key == key)
                .map(|source| source.bytes)
        };
        let tune = bytes("tune").expect("checked inputs include the tune");
        Ok(Box::new(MsqTune::open(tune, bytes("definition"))?))
    }
}

/// Text in these files is ISO-8859-1: one byte, one character.
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

// ---------------------------------------------------------------------
// The definition file
// ---------------------------------------------------------------------

/// What the definition says about one numeric value.
#[derive(Debug, Clone, PartialEq)]
struct Number {
    /// Stored value = shown value / scale - translate.
    scale: Option<f64>,
    translate: f64,
    low: Option<f64>,
    high: Option<f64>,
    /// The whole numbers the stored type can hold.
    stored: (f64, f64),
    /// Stored as a decimal (`F32`), so any value in range is held as typed
    /// and nothing is snapped to a whole step.
    decimal: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Declared {
    Number(Number),
    Choice(Vec<String>),
    /// Declared more than once in ways that disagree (the file has
    /// either-or sections this reader does not evaluate).
    Unclear,
}

#[derive(Debug, Clone, PartialEq)]
struct Shaped {
    title: String,
    across: Option<String>,
    down: Option<String>,
    body: String,
    /// The live value the definition names for each axis, across then down.
    pointers: [Option<String>; 2],
}

/// What the definition says about reaching the ECU and its live values.
#[derive(Debug, Default)]
struct LiveParts {
    hello: Option<String>,
    get: Option<String>,
    block_size: Option<usize>,
    chunk: Option<usize>,
    /// Messages go in the length-and-CRC wrapping.
    wrapped: bool,
    little_endian: bool,
    /// Each live value's stored name, unit and place, in file order. No
    /// place when it is declared more than once in ways that disagree.
    outputs: Vec<(String, String, Option<ts::Field>)>,
    /// A live value's stored name to the name a log gives it.
    labels: BTreeMap<String, String>,
}

/// One line of `[OutputChannels]`: a number or a few packed bits. Lists
/// and worked-out values are left out.
fn output(parts: &[String]) -> Option<(String, ts::Field)> {
    let stored = ts::Stored::parse(parts.get(1)?)?;
    let offset = parts.get(2)?.trim().parse().ok()?;
    let number = |text: Option<&String>| text.and_then(|text| text.trim().parse::<f64>().ok());
    match parts.first()?.to_ascii_lowercase().as_str() {
        "scalar" => {
            let unit = parts.get(3).map(|unit| unit.trim()).unwrap_or_default();
            let unit = if unit.starts_with('"') {
                unquoted(unit)
            } else {
                String::new()
            };
            let scale = match parts.get(4) {
                Some(scale) => number(Some(scale)).filter(|scale| *scale != 0.0)?,
                None => 1.0,
            };
            let translate = match parts.get(5) {
                Some(translate) => number(Some(translate))?,
                None => 0.0,
            };
            Some((
                unit,
                ts::Field {
                    offset,
                    stored,
                    bits: None,
                    scale,
                    translate,
                },
            ))
        }
        "bits" => {
            let range = parts.get(3)?.trim().strip_prefix('[')?.strip_suffix(']')?;
            let (first, last) = range.split_once(':')?;
            let (first, last): (u32, u32) = (first.trim().parse().ok()?, last.trim().parse().ok()?);
            (first <= last && last < 8 * stored.size() as u32).then(|| {
                (
                    String::new(),
                    ts::Field {
                        offset,
                        stored,
                        bits: Some((first, last)),
                        scale: 1.0,
                        translate: 0.0,
                    },
                )
            })
        }
        _ => None,
    }
}

/// The name a live value goes by on screen. The handful every ECU has get
/// the same plain names whatever the firmware calls them; the rest use the
/// name the firmware gives them in a log.
fn live_name(stored: &str, label: Option<&String>) -> String {
    let usual = match stored.to_ascii_lowercase().as_str() {
        "rpmvalue" | "rpm" => "Engine Speed",
        "mapvalue" | "map" => "Inlet Manifold Pressure",
        "lambdavalue" => "Exhaust Lambda",
        "targetlambda" => "Fuel Mixture Aim",
        "tpsvalue" | "tps" => "Throttle Position",
        "coolant" | "clt" => "Coolant Temperature",
        "intake" | "mat" => "Inlet Air Temperature",
        "vbatt" => "Battery Voltage",
        _ => "",
    };
    if !usual.is_empty() {
        return usual.to_owned();
    }
    match label {
        Some(label) if !label.trim().is_empty() => label.trim().to_owned(),
        _ => stored.to_owned(),
    }
}

#[derive(Debug, Default)]
struct Definition {
    signature: String,
    live: LiveParts,
    declared: BTreeMap<String, Declared>,
    tables: Vec<Shaped>,
    curves: Vec<Shaped>,
    /// For a setting: the heading of the dialog it appears in and its label.
    labels: BTreeMap<String, (String, String)>,
    /// Live values worked out from others, and values the tuning software
    /// keeps equal to a sum: the name and the sum, without its braces.
    sums: BTreeMap<String, String>,
    /// The maker's own note on a setting or table, by its stored name.
    help: BTreeMap<String, String>,
}

/// A note from a definition file as plain text: without its quotes, and
/// with the line breaks it writes as `\n`.
fn note(written: &str) -> String {
    let text = written.trim();
    let text = text.strip_prefix('"').unwrap_or(text);
    let text = text.strip_suffix('"').unwrap_or(text);
    text.replace("\\n", "\n")
        .replace("\\t", " ")
        .replace("\\\"", "\"")
        .trim()
        .to_owned()
}

/// Work out a sum from a definition file: numbers, names, brackets,
/// `+ - * /`, comparisons, `&& || !` and `a ? b : c`. `None` when it uses
/// anything else or a name `lookup` does not know.
fn work_out(sum: &str, lookup: &dyn Fn(&str) -> Option<f64>) -> Option<f64> {
    #[derive(Debug, Clone, PartialEq)]
    enum Piece {
        Number(f64),
        Name(String),
        Sign(&'static str),
    }
    const SIGNS: [&str; 18] = [
        "==", "!=", "<=", ">=", "&&", "||", "<", ">", "!", "+", "-", "*", "/", "(", ")", "?", ":",
        "%",
    ];
    let mut pieces = Vec::new();
    let mut rest = sum.trim_start();
    while !rest.is_empty() {
        let first = rest.chars().next()?;
        let taken = if first.is_ascii_digit() || first == '.' {
            let end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            pieces.push(Piece::Number(rest[..end].parse().ok()?));
            end
        } else if first.is_ascii_alphabetic() || first == '_' {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            pieces.push(Piece::Name(rest[..end].to_owned()));
            end
        } else {
            let sign = SIGNS.iter().find(|sign| rest.starts_with(**sign))?;
            pieces.push(Piece::Sign(sign));
            sign.len()
        };
        rest = rest[taken..].trim_start();
    }
    struct Reader<'a> {
        pieces: Vec<Piece>,
        at: usize,
        lookup: &'a dyn Fn(&str) -> Option<f64>,
    }
    impl Reader<'_> {
        fn sign(&mut self, wanted: &[&'static str]) -> Option<&'static str> {
            match self.pieces.get(self.at) {
                Some(Piece::Sign(sign)) if wanted.contains(sign) => {
                    self.at += 1;
                    Some(sign)
                }
                _ => None,
            }
        }
        fn choice(&mut self) -> Option<f64> {
            let test = self.either()?;
            if self.sign(&["?"]).is_none() {
                return Some(test);
            }
            let yes = self.choice()?;
            self.sign(&[":"])?;
            let no = self.choice()?;
            Some(if test != 0.0 { yes } else { no })
        }
        fn either(&mut self) -> Option<f64> {
            let mut value = self.both()?;
            while self.sign(&["||"]).is_some() {
                let other = self.both()?;
                value = f64::from(value != 0.0 || other != 0.0);
            }
            Some(value)
        }
        fn both(&mut self) -> Option<f64> {
            let mut value = self.compared()?;
            while self.sign(&["&&"]).is_some() {
                let other = self.compared()?;
                value = f64::from(value != 0.0 && other != 0.0);
            }
            Some(value)
        }
        fn compared(&mut self) -> Option<f64> {
            let left = self.added()?;
            let Some(sign) = self.sign(&["==", "!=", "<=", ">=", "<", ">"]) else {
                return Some(left);
            };
            let right = self.added()?;
            Some(f64::from(match sign {
                "==" => left == right,
                "!=" => left != right,
                "<=" => left <= right,
                ">=" => left >= right,
                "<" => left < right,
                _ => left > right,
            }))
        }
        fn added(&mut self) -> Option<f64> {
            let mut value = self.multiplied()?;
            while let Some(sign) = self.sign(&["+", "-"]) {
                let other = self.multiplied()?;
                value = if sign == "+" {
                    value + other
                } else {
                    value - other
                };
            }
            Some(value)
        }
        fn multiplied(&mut self) -> Option<f64> {
            let mut value = self.single()?;
            while let Some(sign) = self.sign(&["*", "/"]) {
                let other = self.single()?;
                value = if sign == "*" {
                    value * other
                } else {
                    value / other
                };
            }
            Some(value)
        }
        fn single(&mut self) -> Option<f64> {
            if let Some(sign) = self.sign(&["!", "-", "("]) {
                return Some(match sign {
                    "!" => f64::from(self.single()? == 0.0),
                    "-" => -self.single()?,
                    _ => {
                        let inside = self.choice()?;
                        self.sign(&[")"])?;
                        inside
                    }
                });
            }
            let piece = self.pieces.get(self.at)?.clone();
            self.at += 1;
            match piece {
                Piece::Number(value) => Some(value),
                Piece::Name(name) => (self.lookup)(&name),
                Piece::Sign(_) => None,
            }
        }
    }
    let mut reader = Reader {
        pieces,
        at: 0,
        lookup,
    };
    let value = reader.choice()?;
    (reader.at == reader.pieces.len() && value.is_finite()).then_some(value)
}

/// Split on commas that are outside quotes, braces and brackets.
fn fields(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut depth) = (false, 0i32);
    for character in text.chars() {
        match character {
            '"' => quoted = !quoted,
            '{' | '[' if !quoted => depth += 1,
            '}' | ']' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                out.push(current.trim().to_owned());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(character);
    }
    out.push(current.trim().to_owned());
    out
}

/// A line without its comment.
fn uncommented(line: &str) -> &str {
    let mut quoted = false;
    for (at, character) in line.char_indices() {
        match character {
            '"' => quoted = !quoted,
            ';' if !quoted => return &line[..at],
            _ => {}
        }
    }
    line
}

fn unquoted(text: &str) -> String {
    text.trim().trim_matches('"').to_owned()
}

fn stored_range(kind: &str) -> Option<(f64, f64)> {
    Some(match kind.trim().to_ascii_uppercase().as_str() {
        "U08" => (0.0, 255.0),
        "S08" => (-128.0, 127.0),
        "U16" => (0.0, 65_535.0),
        "S16" => (-32_768.0, 32_767.0),
        "U32" => (0.0, 4_294_967_295.0),
        "S32" => (-2_147_483_648.0, 2_147_483_647.0),
        _ => return None,
    })
}

fn declared(parts: &[String]) -> Option<Declared> {
    let number = |text: Option<&String>| text.and_then(|text| text.trim().parse::<f64>().ok());
    let kind = parts.first()?.to_ascii_lowercase();
    match kind.as_str() {
        "bits" => {
            // name = bits, type, offset, [a:b], "choice", "choice", ...
            let from = parts.iter().position(|part| part.starts_with('['))? + 1;
            let choices: Vec<String> = parts[from..].iter().map(|part| unquoted(part)).collect();
            let plain = parts[from..].iter().all(|part| part.starts_with('"'));
            Some(if plain && !choices.is_empty() {
                Declared::Choice(choices)
            } else {
                Declared::Unclear
            })
        }
        "scalar" | "array" => {
            // scalar: type, offset, units, scale, translate, low, high, digits
            // array:  type, offset, [shape], units, ...   (no offset in PcVariables)
            let decimal = parts.get(1)?.trim().eq_ignore_ascii_case("F32");
            let stored = if decimal {
                (f64::from(f32::MIN), f64::from(f32::MAX))
            } else {
                stored_range(parts.get(1)?)?
            };
            let units = parts
                .iter()
                .skip(2)
                .position(|part| part.starts_with('"') || part.starts_with('{'))?
                + 2;
            let (low, high) = (number(parts.get(units + 3)), number(parts.get(units + 4)));
            // Limits written the wrong way round say nothing.
            let sensible = !matches!((low, high), (Some(low), Some(high)) if low > high);
            Some(Declared::Number(Number {
                scale: number(parts.get(units + 1)).filter(|scale| *scale != 0.0),
                translate: number(parts.get(units + 2)).unwrap_or(0.0),
                low: low.filter(|_| sensible),
                high: high.filter(|_| sensible),
                stored,
                decimal,
            }))
        }
        _ => None,
    }
}

impl Definition {
    fn parse(bytes: &[u8]) -> Self {
        // Older definition files are ISO-8859-1, newer ones UTF-8.
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => latin1(bytes),
        };
        let mut definition = Self::default();
        let mut section = String::new();
        let mut dialog = String::new();
        let mut shaped: Option<(bool, Shaped)> = None;
        let finish = |shaped: &mut Option<(bool, Shaped)>, into: &mut Definition| {
            if let Some((curve, done)) = shaped.take()
                && !done.body.is_empty()
            {
                if curve {
                    into.curves.push(done);
                } else {
                    into.tables.push(done);
                }
            }
        };
        // Shared lists: `#define name = "a", "b"`, used later as `$name`.
        let mut shared: Vec<(String, String)> = Vec::new();
        let expand = |line: &str, shared: &[(String, String)]| -> String {
            let mut out = String::new();
            let mut rest = line;
            while let Some(at) = rest.find('$') {
                out.push_str(&rest[..at]);
                let after = &rest[at + 1..];
                let end = after
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(after.len());
                match shared.iter().find(|(name, _)| *name == after[..end]) {
                    Some((_, list)) => out.push_str(list),
                    None => out.push_str(&rest[at..at + 1 + end]),
                }
                rest = &after[end..];
            }
            out.push_str(rest);
            out
        };
        for line in text.lines() {
            let line = uncommented(line).trim();
            if let Some((name, list)) = line
                .strip_prefix("#define")
                .and_then(|rest| rest.split_once('='))
            {
                let list = expand(list.trim(), &shared);
                shared.push((name.trim().to_owned(), list));
                continue;
            }
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let expanded;
            let line = if line.contains('$') {
                expanded = expand(line, &shared);
                expanded.as_str()
            } else {
                line
            };
            if let Some(name) = line
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
            {
                finish(&mut shaped, &mut definition);
                section = name.trim().to_owned();
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let parts = fields(value);
            let braced = |text: &str| -> Option<String> {
                let text = text.split(';').next().unwrap_or_default().trim();
                Some(text.strip_prefix('{')?.strip_suffix('}')?.trim().to_owned())
            };
            if section == "OutputChannels"
                && let Some(sum) = braced(value)
            {
                definition.sums.entry(key.to_owned()).or_insert(sum);
            }
            if key == "maintainConstantValue"
                && let (Some(name), Some(sum)) =
                    (parts.first(), parts.get(1).and_then(|p| braced(p)))
            {
                definition.sums.entry(name.clone()).or_insert(sum);
            }
            match section.as_str() {
                "MegaTune" | "TunerStudio" if key == "signature" => {
                    definition.signature = unquoted(value);
                }
                "MegaTune" | "TunerStudio" if key == "queryCommand" => {
                    definition.live.hello = Some(unquoted(value));
                }
                "Constants" if key == "messageEnvelopeFormat" => {
                    definition.live.wrapped =
                        unquoted(value).eq_ignore_ascii_case("msEnvelope_1.0");
                }
                "Constants" if key == "endianness" => {
                    definition.live.little_endian = unquoted(value).eq_ignore_ascii_case("little");
                }
                "Constants" if key == "blockingFactor" => {
                    definition.live.chunk = value.parse().ok();
                }
                "OutputChannels" => match key {
                    "ochGetCommand" => definition.live.get = Some(unquoted(value)),
                    "ochBlockSize" => definition.live.block_size = value.parse().ok(),
                    _ => {
                        let Some((unit, field)) = output(&parts) else {
                            continue;
                        };
                        let outputs = &mut definition.live.outputs;
                        match outputs.iter_mut().find(|(name, _, _)| name == key) {
                            Some((_, _, known)) => {
                                if known.as_ref() != Some(&field) {
                                    *known = None;
                                }
                            }
                            None => outputs.push((key.to_owned(), unit, Some(field))),
                        }
                    }
                },
                "SettingContextHelp" => {
                    let said = note(value);
                    if !said.is_empty() {
                        definition.help.entry(key.to_owned()).or_insert(said);
                    }
                }
                "Datalog" if key == "entry" => {
                    if let (Some(name), Some(label)) = (parts.first(), parts.get(1)) {
                        definition
                            .live
                            .labels
                            .entry(name.clone())
                            .or_insert_with(|| unquoted(label));
                    }
                }
                "Constants" | "PcVariables" => {
                    let Some(new) = declared(&parts) else {
                        continue;
                    };
                    definition
                        .declared
                        .entry(key.to_owned())
                        .and_modify(|known| {
                            if *known != new {
                                *known = Declared::Unclear;
                            }
                        })
                        .or_insert(new);
                }
                "TableEditor" | "CurveEditor" => match key {
                    "table" | "curve" => {
                        finish(&mut shaped, &mut definition);
                        let title = parts
                            .iter()
                            .find(|part| part.starts_with('"'))
                            .map(|part| unquoted(part))
                            .unwrap_or_default();
                        shaped = Some((
                            key == "curve",
                            Shaped {
                                title,
                                across: None,
                                down: None,
                                body: String::new(),
                                pointers: [None, None],
                            },
                        ));
                    }
                    "xBins" | "yBins" | "zBins" => {
                        let Some((curve, current)) = &mut shaped else {
                            continue;
                        };
                        let name = parts.first().cloned().unwrap_or_default();
                        // The second part names the live value that moves
                        // along this axis.
                        let pointer = parts
                            .get(1)
                            .filter(|part| !part.is_empty() && *part != "readOnly")
                            .cloned();
                        match (key, *curve) {
                            ("xBins", _) => {
                                current.across = Some(name);
                                current.pointers[0] = pointer;
                            }
                            ("yBins", false) => {
                                current.down = Some(name);
                                current.pointers[1] = pointer;
                            }
                            // A curve's values are its yBins.
                            ("yBins", true) | ("zBins", _) => current.body = name,
                            _ => {}
                        }
                    }
                    _ => {}
                },
                "UserDefined" => match key {
                    "dialog" => {
                        dialog = parts.get(1).map(|part| unquoted(part)).unwrap_or_default();
                    }
                    "field" => {
                        if let (Some(label), Some(name)) = (parts.first(), parts.get(1))
                            && !dialog.is_empty()
                            && !name.is_empty()
                        {
                            definition
                                .labels
                                .entry(name.clone())
                                .or_insert_with(|| (dialog.clone(), unquoted(label)));
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        finish(&mut shaped, &mut definition);
        definition
    }
}

// ---------------------------------------------------------------------
// The tune file
// ---------------------------------------------------------------------

/// One `<constant>` of the tune and where its values sit in the file.
#[derive(Debug, Clone)]
struct Constant {
    name: String,
    units: String,
    digits: usize,
    rows: usize,
    columns: usize,
    /// Byte ranges of each value in the file, row by row.
    tokens: Vec<(usize, usize)>,
    /// A quoted choice, not a number.
    choice: bool,
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let end = tag[start..].find('"')? + start;
    Some(
        tag[start..end]
            .replace("&quot;", "\"")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&"),
    )
}

/// Work out how to watch an ECU live from its definition file.
fn live_layout(definition: Option<&Definition>) -> Result<ts::Layout, &'static str> {
    let definition = definition.ok_or(NO_LIVE_DEFINITION)?;
    let live = &definition.live;
    let bytes = |pieces: Vec<ts::Piece>| {
        pieces
            .into_iter()
            .map(|piece| match piece {
                ts::Piece::Byte(byte) => Some(byte),
                _ => None,
            })
            .collect::<Option<Vec<u8>>>()
    };
    let hello = live.hello.as_deref().and_then(ts::pattern).and_then(bytes);
    let get = live.get.as_deref().and_then(ts::pattern);
    let (true, Some(hello), Some(get), Some(block_size)) =
        (live.wrapped, hello, get, live.block_size)
    else {
        return Err(NO_LIVE_LINK);
    };
    if block_size == 0 || block_size > usize::from(u16::MAX) {
        return Err(NO_LIVE_LINK);
    }
    let mut channels = Vec::new();
    let mut fields = Vec::new();
    let mut taken = std::collections::BTreeSet::new();
    for (stored, unit, field) in &live.outputs {
        let Some(field) = field else {
            continue;
        };
        if field.offset + field.stored.size() > block_size {
            continue;
        }
        let mut name = live_name(stored, live.labels.get(stored));
        if !taken.insert(name.to_lowercase()) {
            name = format!("{name} ({stored})");
            taken.insert(name.to_lowercase());
        }
        channels.push(LiveChannel {
            name,
            unit: unit.clone(),
            rate_hz: 0.0,
            states: Vec::new(),
        });
        fields.push(field.clone());
    }
    if fields.is_empty() {
        return Err(NO_LIVE_LINK);
    }
    // One channel that is not zero whenever fuel is cut, under the name
    // other ECUs use. rusEFI reports a cut in two places: a code for the
    // reason (0 is none), and a separate flag for a cut on deceleration,
    // which counts as 100 here so the two can be told apart.
    let mut added = Vec::new();
    let place = |wanted: &str| {
        let mut at = 0;
        for (stored, _, field) in &live.outputs {
            let fits = field
                .as_ref()
                .is_some_and(|field| field.offset + field.stored.size() <= block_size);
            if !fits {
                continue;
            }
            if stored.eq_ignore_ascii_case(wanted) {
                return Some(at);
            }
            at += 1;
        }
        None
    };
    let cut: Vec<(usize, f32)> = [("fuelCutReason", 1.0), ("dfcoActive", 100.0)]
        .into_iter()
        .filter_map(|(stored, counts)| Some((place(stored)?, counts)))
        .collect();
    if !cut.is_empty() && taken.insert("fuel cut state".to_owned()) {
        channels.push(LiveChannel {
            name: "Fuel Cut State".to_owned(),
            unit: String::new(),
            rate_hz: 0.0,
            states: Vec::new(),
        });
        added.push(cut);
    }
    Ok(ts::Layout {
        added,
        signature: definition.signature.clone(),
        hello,
        get,
        block_size,
        chunk: ts::chunk_or_usual(live.chunk, block_size),
        big_endian: !live.little_endian,
        channels,
        fields,
    })
}

/// A signature with any build date taken out. rusEFI names a build
/// `rusEFI master.2026.11.13.uaefi.359119271`: the date changes daily while
/// the board and the layout number after it say what the values mean.
fn without_build_date(signature: &str) -> String {
    let parts: Vec<&str> = signature.trim().split('.').collect();
    let number =
        |part: &str, len: usize| part.len() == len && part.bytes().all(|b| b.is_ascii_digit());
    let mut kept = Vec::new();
    let mut at = 0;
    while at < parts.len() {
        if at + 2 < parts.len()
            && number(parts[at], 4)
            && number(parts[at + 1], 2)
            && number(parts[at + 2], 2)
        {
            at += 3;
        } else {
            kept.push(parts[at]);
            at += 1;
        }
    }
    kept.join(".")
}

fn find(bytes: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + from)
}

fn constants(source: &[u8]) -> EcuResult<Vec<Constant>> {
    let mut found = Vec::new();
    let mut cursor = 0;
    while let Some(open) = find(source, b"<constant ", cursor) {
        let bad = || EcuError::invalid("This tune file is cut short or damaged.");
        let tag_end = find(source, b">", open).ok_or_else(bad)?;
        let close = find(source, b"</constant>", tag_end).ok_or_else(bad)?;
        let tag = latin1(&source[open..tag_end]);
        cursor = close;
        let Some(name) = attribute(&tag, "name") else {
            continue;
        };
        let size = |key| attribute(&tag, key).and_then(|text| text.parse::<usize>().ok());
        let body = &source[tag_end + 1..close];
        let trimmed_start = body.iter().position(|byte| !byte.is_ascii_whitespace());
        let choice = trimmed_start.is_some_and(|at| body[at] == b'"');
        let mut tokens = Vec::new();
        if let Some(first) = trimmed_start {
            let last = body
                .iter()
                .rposition(|byte| !byte.is_ascii_whitespace())
                .unwrap_or(first);
            if choice {
                // The whole quoted text is one value.
                tokens.push((tag_end + 1 + first, tag_end + 2 + last));
            } else {
                let mut start = None;
                for (at, byte) in body.iter().enumerate() {
                    match (byte.is_ascii_whitespace(), start) {
                        (false, None) => start = Some(at),
                        (true, Some(began)) => {
                            tokens.push((tag_end + 1 + began, tag_end + 1 + at));
                            start = None;
                        }
                        _ => {}
                    }
                }
                if let Some(began) = start {
                    tokens.push((tag_end + 1 + began, close));
                }
            }
        }
        let (rows, columns) = (size("rows").unwrap_or(1), size("cols").unwrap_or(1));
        if tokens.len() != rows.saturating_mul(columns) {
            // Not a grid this reader understands; leave it out.
            continue;
        }
        found.push(Constant {
            name,
            units: attribute(&tag, "units").unwrap_or_default(),
            digits: size("digits").unwrap_or(0).min(9),
            rows,
            columns,
            tokens,
            choice,
        });
    }
    Ok(found)
}

/// How one entry of the tree is built from the tune's constants.
#[derive(Debug, Clone)]
struct Entry {
    id: String,
    name: String,
    group: Vec<String>,
    body: usize,
    across: Option<usize>,
    down: Option<usize>,
    /// The live channel for each axis, across then down, when known.
    pointers: [Option<String>; 2],
    /// The ECU's own figure for each axis, when a sensor is used in its
    /// place in `pointers`.
    figures: [Option<String>; 2],
}

pub struct MsqTune {
    source: Vec<u8>,
    /// The tune says it is UTF-8; otherwise it is ISO-8859-1.
    utf8: bool,
    hash: String,
    signature: String,
    firmware: String,
    /// The definition file is the same layout from a build on another day.
    other_build: bool,
    /// How to watch this ECU live, or why that cannot be done.
    live: Result<ts::Layout, &'static str>,
    constants: Vec<Constant>,
    definition: Option<Definition>,
    entries: Vec<Entry>,
}

impl MsqTune {
    fn open(source: &[u8], definition: Option<&[u8]>) -> EcuResult<Self> {
        let head = latin1(&source[..source.len().min(4096)]);
        if !head.contains("<msq") {
            return Err(EcuError::not_supported(
                "This is not a TunerStudio tune file.",
            ));
        }
        // TunerStudio writes this line first; rusEFI's own tools write it
        // last, after every value.
        let version = find(source, b"<versionInfo", 0)
            .and_then(|at| Some(latin1(&source[at..find(source, b">", at)?])))
            .unwrap_or_default();
        let version = version.as_str();
        let signature = attribute(version, "signature").unwrap_or_default();
        let firmware = attribute(version, "firmwareInfo")
            .unwrap_or_default()
            .replace('+', " ")
            .split("  ")
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let definition = definition.map(Definition::parse);
        let other_build = definition.as_ref().is_some_and(|definition| {
            definition.signature.trim() != signature.trim()
                && without_build_date(&definition.signature) == without_build_date(&signature)
        });
        if let Some(definition) = &definition
            && definition.signature.trim() != signature.trim()
            && !other_build
        {
            return Err(EcuError::not_supported(format!(
                "The definition file is for \"{}\" but this tune is \"{}\". Use the mainController.ini from the same TunerStudio project as the tune.",
                definition.signature.trim(),
                signature.trim()
            )));
        }
        let constants = constants(source)?;
        if constants.is_empty() {
            return Err(EcuError::not_supported("This tune file holds no values."));
        }
        let mut tune = Self {
            source: source.to_vec(),
            utf8: head.to_ascii_lowercase().contains("encoding=\"utf-8\""),
            hash: crate::offline_file::hash(source),
            signature,
            firmware,
            other_build,
            live: live_layout(definition.as_ref()),
            constants,
            definition,
            entries: Vec::new(),
        };
        // Units written as a pick from a list are worked out once, here.
        let units: Vec<String> = tune
            .constants
            .iter()
            .map(|constant| tune.unit(&constant.units))
            .collect();
        for (constant, unit) in tune.constants.iter_mut().zip(units) {
            constant.units = unit;
        }
        tune.entries = tune.build_entries();
        // A live value that moves along table axes is in those axes' unit,
        // whatever the definition declares for it, when the axes agree.
        let mut units: BTreeMap<String, Option<String>> = BTreeMap::new();
        for entry in &tune.entries {
            let both = entry.pointers.iter().chain(&entry.figures);
            for (axis, channel) in [entry.across, entry.down].into_iter().cycle().zip(both) {
                let (Some(axis), Some(channel)) = (axis, channel) else {
                    continue;
                };
                let unit = tune.constants[axis].units.clone();
                // "load" says nothing about what the load is measured in.
                if unit.is_empty() || unit.eq_ignore_ascii_case("load") {
                    continue;
                }
                units
                    .entry(channel.clone())
                    .and_modify(|known| {
                        if known
                            .as_ref()
                            .is_some_and(|known| !known.eq_ignore_ascii_case(&unit))
                        {
                            *known = None;
                        }
                    })
                    .or_insert(Some(unit));
            }
        }
        if let Ok(layout) = &mut tune.live {
            for channel in &mut layout.channels {
                if let Some(Some(unit)) = units.get(&channel.name) {
                    channel.unit = unit.clone();
                }
            }
        }
        Ok(tune)
    }

    /// A setting as a number for the definition's sums: a choice counts as
    /// its place in the list, and a value the tuning software maintains is
    /// worked out from its own sum. `depth` stops sums that refer in circles.
    fn number_of(&self, name: &str, depth: usize) -> Option<f64> {
        if depth > 6 {
            return None;
        }
        let definition = self.definition.as_ref()?;
        if let Some(sum) = definition.sums.get(name) {
            return work_out(sum, &|name| self.number_of(name, depth + 1));
        }
        let constant = &self.constants[self.index_of(name)?];
        if constant.tokens.len() != 1 {
            return None;
        }
        let text = self.token(constant, 0);
        if !constant.choice {
            return text.trim().parse().ok();
        }
        match definition.declared.get(name)? {
            Declared::Choice(choices) => choices
                .iter()
                .position(|choice| choice == text.trim().trim_matches('"'))
                .map(|place| place as f64),
            _ => None,
        }
    }

    /// A unit as it should be read. Some are written as a pick from a list,
    /// `{bitStringValue(list, which)}`; those are worked out, and left
    /// blank when they cannot be.
    fn unit(&self, written: &str) -> String {
        let Some(inside) = written
            .trim()
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        else {
            return written.to_owned();
        };
        let picked = || -> Option<String> {
            let inside = inside.trim().strip_prefix("bitStringValue")?.trim();
            let (list, which) = inside
                .strip_prefix('(')?
                .strip_suffix(')')?
                .split_once(',')?;
            let Declared::Choice(choices) = self.definition.as_ref()?.declared.get(list.trim())?
            else {
                return None;
            };
            let which = work_out(which, &|name| self.number_of(name, 0))?;
            choices.get(which.round() as usize).cloned()
        };
        picked().unwrap_or_default()
    }

    /// The live channel the definition says moves along an axis, by the
    /// name the Live screen gives it. A pointer may be a live value itself
    /// or one worked out from a live value; the second counts only when it
    /// comes out as that value unchanged, so the axis and the channel are
    /// in the same unit.
    ///
    /// The owner wants the real sensor wherever there is one: when the axis
    /// is in kPa and the definition points at the ECU's own load figure
    /// (which it declares in some other unit), the manifold pressure sensor
    /// is given instead, and the ECU's figure is returned second.
    fn pointer(
        &self,
        written: Option<&String>,
        axis: Option<usize>,
    ) -> (Option<String>, Option<String>) {
        let Some(name) = self.pointed(written) else {
            return (None, None);
        };
        let Some(definition) = self.definition.as_ref() else {
            return (None, None);
        };
        let shown = |stored: &str| live_name(stored, definition.live.labels.get(stored));
        let output = |wanted: &str| {
            definition
                .live
                .outputs
                .iter()
                .find(|(stored, _, field)| stored == wanted && field.is_some())
        };
        let in_kpa = |unit: &str| unit.eq_ignore_ascii_case("kpa");
        let axis_in_kpa = axis.is_some_and(|axis| in_kpa(&self.constants[axis].units));
        let figure_in_kpa = output(&name).is_some_and(|(_, unit, _)| in_kpa(unit));
        if axis_in_kpa
            && !figure_in_kpa
            && let Some((sensor, ..)) = output("MAPValue")
        {
            return (Some(shown(sensor)), Some(shown(&name)));
        }
        (Some(shown(&name)), None)
    }

    /// The stored name of the live value the definition points an axis at.
    fn pointed(&self, written: Option<&String>) -> Option<String> {
        let definition = self.definition.as_ref()?;
        let written = written?;
        let live = |name: &str| {
            definition
                .live
                .outputs
                .iter()
                .any(|(stored, _, field)| stored == name && field.is_some())
        };
        let stored = if live(written) {
            written.clone()
        } else {
            let sum = definition.sums.get(written)?;
            let source = sum
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .find(|word| live(word))?
                .to_owned();
            // Try it with two values: the same out as in both times means
            // it is passed straight through.
            let through = |value: f64| {
                work_out(sum, &|name| {
                    if name == source {
                        Some(value)
                    } else {
                        self.number_of(name, 0)
                    }
                })
            };
            if through(1.0) != Some(1.0) || through(50.0) != Some(50.0) {
                return None;
            }
            source
        };
        Some(stored)
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.constants
            .iter()
            .position(|constant| constant.name == name)
    }

    fn build_entries(&self) -> Vec<Entry> {
        let mut entries = Vec::new();
        let mut used = std::collections::BTreeSet::new();
        let definition = self.definition.as_ref();
        let shaped = |list: &[Shaped],
                      group: &str,
                      entries: &mut Vec<Entry>,
                      used: &mut std::collections::BTreeSet<usize>| {
            for shape in list {
                let Some(body) = self.index_of(&shape.body) else {
                    continue;
                };
                if used.contains(&body) {
                    continue;
                }
                let axis =
                    |name: &Option<String>| name.as_deref().and_then(|name| self.index_of(name));
                let (across, down) = (axis(&shape.across), axis(&shape.down));
                // The axes must be as long as the body is wide and tall.
                let fits = |axis: Option<usize>, length: usize| {
                    axis.is_none_or(|axis| self.constants[axis].tokens.len() == length)
                };
                let constant = &self.constants[body];
                let (wide, tall) = if down.is_some() || constant.columns > 1 {
                    (constant.columns, constant.rows)
                } else {
                    // A curve's values are stored as one column; show them as one row.
                    (constant.rows, 1)
                };
                if !fits(across, wide) || !fits(down, tall) {
                    continue;
                }
                used.insert(body);
                used.extend(across);
                used.extend(down);
                let pointed = [(across, 0), (down, 1)]
                    .map(|(axis, place)| self.pointer(shape.pointers[place].as_ref(), axis));
                entries.push(Entry {
                    id: format!("{group}:{}", shape.body),
                    name: if shape.title.is_empty() {
                        shape.body.clone()
                    } else {
                        shape.title.clone()
                    },
                    group: vec![group.to_owned()],
                    body,
                    across,
                    down,
                    pointers: [0, 1].map(|axis| pointed[axis].0.clone()),
                    figures: [0, 1].map(|axis| pointed[axis].1.clone()),
                });
            }
        };
        if let Some(definition) = definition {
            shaped(&definition.tables, "Tables", &mut entries, &mut used);
            shaped(&definition.curves, "Curves", &mut entries, &mut used);
        }
        for (index, constant) in self.constants.iter().enumerate() {
            if used.contains(&index) {
                continue;
            }
            let single = constant.tokens.len() == 1;
            let label = definition.and_then(|definition| definition.labels.get(&constant.name));
            let (group, name) = match (single, label) {
                (true, Some((dialog, label))) if !label.is_empty() => {
                    (vec!["Settings".to_owned(), dialog.clone()], label.clone())
                }
                (true, _) => (vec!["Other settings".to_owned()], constant.name.clone()),
                (false, _) => (vec!["Other tables".to_owned()], constant.name.clone()),
            };
            entries.push(Entry {
                id: format!("value:{}", constant.name),
                name,
                group,
                body: index,
                across: None,
                down: None,
                pointers: [None, None],
                figures: [None, None],
            });
        }
        entries
    }

    fn token(&self, constant: &Constant, index: usize) -> String {
        let (start, end) = constant.tokens[index];
        if self.utf8 {
            String::from_utf8_lossy(&self.source[start..end]).into_owned()
        } else {
            latin1(&self.source[start..end])
        }
    }

    /// A stored value as it is shown.
    fn shown(&self, constant: &Constant, index: usize) -> String {
        let text = self.token(constant, index);
        if constant.choice {
            return text.trim_matches('"').to_owned();
        }
        match text.parse::<f64>() {
            Ok(value) => format!("{value:.*}", constant.digits),
            Err(_) => text,
        }
    }

    fn declared(&self, constant: &Constant) -> Option<&Declared> {
        self.definition.as_ref()?.declared.get(&constant.name)
    }

    fn policy(&self, constant: &Constant) -> EditPolicy {
        let reason = match (self.declared(constant), constant.choice) {
            (None, _) => NO_DEFINITION,
            (Some(Declared::Number(_)), false) | (Some(Declared::Choice(_)), true) => {
                return EditPolicy::Editable;
            }
            // An unclear number is still a number: its limits are unknown,
            // which the value check allows for.
            (Some(Declared::Unclear), false) => return EditPolicy::Editable,
            _ => NO_CHOICES,
        };
        EditPolicy::ReadOnly {
            reason: reason.into(),
        }
    }

    fn entry(&self, id: &TableId) -> EcuResult<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.id == id.as_str())
            .ok_or_else(|| EcuError::invalid(format!("This tune has no table \"{id}\".")))
    }

    /// Width and height an entry is shown at.
    fn shape(&self, entry: &Entry) -> (usize, usize) {
        let constant = &self.constants[entry.body];
        if entry.down.is_none() && constant.columns == 1 {
            (constant.rows, 1)
        } else {
            (constant.columns, constant.rows)
        }
    }

    /// The value index behind a site.
    fn value_index(&self, entry: &Entry, site: Site) -> EcuResult<usize> {
        let (wide, tall) = self.shape(entry);
        let (Ok(x), Ok(y)) = (usize::try_from(site[0]), usize::try_from(site[1])) else {
            return Err(EcuError::invalid("That cell is outside the table."));
        };
        if x >= wide || y >= tall || site[2] != 0 {
            return Err(EcuError::invalid("That cell is outside the table."));
        }
        // Values run row by row; a one-column curve shown as a row runs along it.
        Ok(y * wide + x)
    }

    fn summary(&self, entry: &Entry) -> TableSummary {
        let constant = &self.constants[entry.body];
        TableSummary {
            id: TableId::new(entry.id.clone()),
            name: entry.name.clone(),
            group: entry.group.clone(),
            unit: constant.units.clone(),
            edit: self.policy(constant),
            single: constant.tokens.len() == 1,
        }
    }

    /// The text to store for a typed or chosen value.
    fn stored_text(&self, constant: &Constant, input: &str) -> EcuResult<String> {
        if let EditPolicy::ReadOnly { reason } = self.policy(constant) {
            return Err(EcuError::unavailable(reason));
        }
        let input = input.trim();
        match self.declared(constant) {
            Some(Declared::Choice(choices)) => choices
                .iter()
                .find(|choice| choice.eq_ignore_ascii_case(input) && choice.as_str() != "INVALID")
                .filter(|choice| !choice.contains(['"', '<', '&']))
                .map(|choice| format!("\"{choice}\""))
                .ok_or_else(|| EcuError::invalid("That is not one of this setting's choices.")),
            declared => {
                let mut value: f64 = input
                    .parse()
                    .ok()
                    .filter(|value: &f64| value.is_finite())
                    .ok_or_else(|| EcuError::invalid("Enter a number."))?;
                if let Some(Declared::Number(number)) = declared {
                    let unit = if constant.units.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", constant.units)
                    };
                    if number.low.is_some_and(|low| value < low)
                        || number.high.is_some_and(|high| value > high)
                    {
                        return Err(EcuError::invalid(match (number.low, number.high) {
                            (Some(low), Some(high)) => {
                                format!("The ECU allows {low} to {high}{unit} here.")
                            }
                            (Some(low), None) => {
                                format!("The ECU allows {low}{unit} or more here.")
                            }
                            (None, Some(high)) => {
                                format!("The ECU allows {high}{unit} or less here.")
                            }
                            (None, None) => unreachable!("a limit was exceeded"),
                        }));
                    }
                    // Snap to what the ECU can hold, and check it fits.
                    if number.decimal {
                        if value < number.stored.0 || value > number.stored.1 {
                            return Err(EcuError::invalid(
                                "That number is outside what the ECU can store.",
                            ));
                        }
                    } else if let Some(scale) = number.scale {
                        let raw = (value / scale - number.translate).round();
                        if raw < number.stored.0 || raw > number.stored.1 {
                            return Err(EcuError::invalid(
                                "That number is outside what the ECU can store.",
                            ));
                        }
                        value = (raw + number.translate) * scale;
                    }
                }
                Ok(format!("{value:.*}", constant.digits.max(1)))
            }
        }
    }
}

impl TuneDocument for MsqTune {
    fn identity(&self) -> DocumentIdentity {
        DocumentIdentity {
            adapter: ID,
            brand: "MegaSquirt".into(),
            profile: {
                let mut profile = if self.firmware.is_empty() {
                    self.signature.trim().to_owned()
                } else {
                    format!("{} ({})", self.firmware, self.signature.trim())
                };
                if self.other_build {
                    profile.push_str(OTHER_BUILD);
                }
                profile
            },
            source_sha256: self.hash.clone(),
        }
    }

    fn capabilities(&self) -> Capabilities {
        let edit = if self.definition.is_some() {
            Availability::Available
        } else {
            Availability::unavailable(NO_DEFINITION)
        };
        Capabilities::files_only(edit.clone(), Availability::Available, edit)
    }

    fn live_rates(&self) -> Vec<f64> {
        if self.live.is_ok() {
            RATES.to_vec()
        } else {
            Vec::new()
        }
    }

    fn live_connect(
        &self,
        options: &LiveOptions,
        notes: &mut Vec<String>,
    ) -> EcuResult<Box<dyn LiveLink>> {
        let mut layout = self.live.clone().map_err(EcuError::unavailable)?;
        for channel in &mut layout.channels {
            channel.rate_hz = options.max_rate_hz;
        }
        let mine = without_build_date(&layout.signature);
        let link = ts::TsLink::connect(
            &options.address,
            layout,
            options.max_rate_hz,
            &|theirs| without_build_date(theirs) == mine,
            notes,
        )?;
        Ok(Box::new(link))
    }

    fn live_pretend(&self) -> EcuResult<(String, Box<dyn Send>)> {
        #[derive(Clone, Copy)]
        enum Made {
            Speed,
            Manifold,
            Lambda,
            Throttle,
            Steady(f64),
            Wave(f64),
            /// The reason fuel is cut: none, or the rev limit near the top.
            Cut,
        }
        let layout = self.live.clone().map_err(EcuError::unavailable)?;
        let definition = self.definition.as_ref().ok_or(NO_LIVE_DEFINITION);
        let definition = definition.map_err(EcuError::unavailable)?;
        // The same fields the layout holds, each with what to make up.
        let made: Vec<(ts::Field, Made)> = definition
            .live
            .outputs
            .iter()
            .filter_map(|(stored, _, field)| {
                let field = field.clone()?;
                let made = match stored.to_ascii_lowercase().as_str() {
                    _ if field.bits.is_some() => return None,
                    "rpmvalue" | "rpm" => Made::Speed,
                    // The loads the fuel and ignition tables are read at
                    // follow manifold pressure, as on a speed-density tune.
                    "mapvalue"
                    | "map"
                    | "vetableyaxis"
                    | "afrtableyaxis"
                    | "loadforignitiontabledot"
                    | "ignitionload"
                    | "fuelingload" => Made::Manifold,
                    "lambdavalue" => Made::Lambda,
                    "tpsvalue" | "tps" => Made::Throttle,
                    "targetlambda" => Made::Steady(0.9),
                    "coolant" | "clt" => Made::Steady(84.0),
                    "intake" | "mat" => Made::Steady(32.0),
                    "vbatt" => Made::Steady(13.9),
                    // Not trimming, so a review reads the same either way.
                    "stftcorrection1" | "stftcorrection2" => Made::Steady(0.0),
                    "fuelcutreason" => Made::Cut,
                    _ => Made::Wave(f64::from(field.offset as u32 % 97)),
                };
                Some((field, made))
            })
            .collect();
        let (size, big_endian) = (layout.block_size, layout.big_endian);
        let block = move |seconds: f64| -> Vec<u8> {
            // A gentle pull through the revs every twenty seconds.
            let sweep = (seconds / 20.0).fract();
            let pull = (sweep * 2.0).min(2.0 - sweep * 2.0);
            let revs = 900.0 + 5600.0 * pull;
            let mut block = vec![0u8; size];
            for (field, made) in &made {
                let value = match *made {
                    Made::Speed => revs,
                    Made::Manifold => 30.0 + (revs - 900.0) * 0.026,
                    Made::Lambda => 0.9 + 0.05 * (seconds * 3.0).sin(),
                    Made::Throttle => 8.0 + 92.0 * pull,
                    Made::Steady(value) => value,
                    Made::Cut if revs > 6300.0 => 3.0,
                    Made::Cut => 0.0,
                    Made::Wave(phase) => 0.5 + 0.5 * (seconds * 0.7 + phase).sin(),
                };
                field.store(&mut block, big_endian, value);
            }
            block
        };
        let ecu = ts::pretend::PretendEcu::start(layout, Box::new(block))
            .map_err(|error| EcuError::unavailable(error.to_string()))?;
        Ok((ecu.address.to_string(), Box::new(ecu)))
    }

    fn tables(&self) -> Vec<TableSummary> {
        self.entries
            .iter()
            .map(|entry| self.summary(entry))
            .collect()
    }

    fn choices(&self, id: &TableId) -> Vec<String> {
        let Ok(entry) = self.entry(id) else {
            return Vec::new();
        };
        match self.declared(&self.constants[entry.body]) {
            Some(Declared::Choice(choices)) if self.constants[entry.body].choice => choices
                .iter()
                .filter(|choice| choice.as_str() != "INVALID")
                .cloned()
                .collect(),
            _ => Vec::new(),
        }
    }

    fn table(&self, id: &TableId) -> EcuResult<Table> {
        let entry = self.entry(id)?;
        let constant = &self.constants[entry.body];
        let summary = self.summary(entry);
        let (wide, tall) = self.shape(entry);
        let axis = |role, index: Option<usize>, fallback: &str, channel: &Option<String>| {
            let axis = &self.constants[index?];
            Some(Axis {
                role,
                channel: channel.clone(),
                name: self
                    .definition
                    .as_ref()
                    .and_then(|definition| definition.labels.get(&axis.name))
                    .map(|(_, label)| label.clone())
                    .unwrap_or_else(|| fallback.to_owned()),
                unit: axis.units.clone(),
                labels: (0..axis.tokens.len())
                    .map(|index| self.shown(axis, index))
                    .collect(),
            })
        };
        let mut axes = Vec::new();
        // TunerStudio's own names for the usual axes.
        // Failing those, the live channel that moves along it; failing
        // that, no name, which is better than a made-up one.
        let named = |index: Option<usize>, channel: &Option<String>| {
            let unit = index.map(|index| self.constants[index].units.to_lowercase());
            match unit.as_deref() {
                Some("rpm") => "Engine Speed".to_owned(),
                Some("kpa") | Some("psi") => "Manifold Pressure".to_owned(),
                _ => channel.clone().unwrap_or_default(),
            }
        };
        axes.extend(axis(
            AxisRole::X,
            entry.across,
            &named(entry.across, &entry.pointers[0]),
            &entry.pointers[0],
        ));
        axes.extend(axis(
            AxisRole::Y,
            entry.down,
            &named(entry.down, &entry.pointers[1]),
            &entry.pointers[1],
        ));
        // With no axes of its own, a grid still needs headings to be a grid.
        let plain = |role, count: usize| Axis {
            role,
            name: String::new(),
            unit: String::new(),
            labels: (1..=count).map(|number| number.to_string()).collect(),
            channel: None,
        };
        if entry.across.is_none() && wide > 1 {
            axes.push(plain(AxisRole::X, wide));
        }
        if entry.down.is_none() && tall > 1 {
            axes.push(plain(AxisRole::Y, tall));
        }
        let editable = summary.edit.is_editable();
        let cells = (0..tall)
            .flat_map(|y| (0..wide).map(move |x| (x, y)))
            .map(|(x, y)| Cell {
                site: [x as u64, y as u64, 0],
                text: self.shown(constant, y * wide + x),
                native: None,
                editable,
            })
            .collect();
        let mut notes = vec![("stored_name".to_owned(), constant.name.clone())];
        if let Some(Declared::Number(number)) = self.declared(constant)
            && let (Some(low), Some(high)) = (number.low, number.high)
        {
            notes.push((
                "range".to_owned(),
                format!("{low} to {high} {}", constant.units),
            ));
        }
        // The maker's own note on it, for "What this is for".
        if let Some(help) = self
            .definition
            .as_ref()
            .and_then(|definition| definition.help.get(&constant.name))
        {
            notes.push(("help".to_owned(), help.clone()));
        }
        let table = Table {
            summary,
            axes,
            cells,
            notes,
        };
        table.validate()?;
        Ok(table)
    }

    fn normalize(&self, id: &TableId, site: Site, input: &str) -> EcuResult<String> {
        let entry = self.entry(id)?;
        let constant = &self.constants[entry.body];
        self.value_index(entry, site)?;
        let stored = self.stored_text(constant, input)?;
        Ok(if constant.choice {
            stored.trim_matches('"').to_owned()
        } else {
            let value: f64 = stored.parse().expect("a number was just written");
            format!("{value:.*}", constant.digits)
        })
    }

    fn export_formats(&self) -> Vec<ExportFormat> {
        vec![FORMAT]
    }

    fn export(&self, format: &str, drafts: &[TableDraft]) -> EcuResult<ExportOutput> {
        if format != FORMAT.key {
            return Err(EcuError::invalid("A MegaSquirt tune saves as an MSQ only."));
        }
        let mut changes = BTreeMap::new();
        self.gather(drafts, &mut changes)?;
        Ok(self.written(&changes))
    }

    fn axis_room(&self, id: &TableId, role: AxisRole) -> Option<AxisRoom> {
        let entry = self.entry(id).ok()?;
        let axis = match role {
            AxisRole::X => entry.across,
            AxisRole::Y => entry.down,
            _ => None,
        }?;
        let (points, body) = (&self.constants[axis], &self.constants[entry.body]);
        if self.policy(points) != EditPolicy::Editable || self.policy(body) != EditPolicy::Editable
        {
            return None;
        }
        let Some(Declared::Number(number)) = self.declared(points) else {
            return None;
        };
        // A MegaSquirt table is one size for good: points move, and none
        // can be added or taken away.
        Some(AxisRoom {
            capacity: points.tokens.len(),
            fewest: points.tokens.len(),
            minimum: number.low,
            maximum: number.high,
        })
    }

    fn export_reshaped(
        &self,
        format: &str,
        drafts: &[TableDraft],
        reshape: &Reshape,
    ) -> EcuResult<ExportOutput> {
        if format != FORMAT.key {
            return Err(EcuError::invalid("A MegaSquirt tune saves as an MSQ only."));
        }
        let entry = self.entry(&reshape.table)?;
        let mut others: Vec<TableDraft> = drafts
            .iter()
            .filter(|draft| draft.table != reshape.table)
            .cloned()
            .collect();
        others.push(TableDraft {
            table: reshape.table.clone(),
            changes: reshape.body.clone(),
        });
        let mut changes = BTreeMap::new();
        self.gather(&others, &mut changes)?;
        for (axis, points) in [entry.across, entry.down].into_iter().zip(&reshape.axes) {
            let Some(points) = points else {
                continue;
            };
            let constant = &self.constants[axis.ok_or_else(|| {
                EcuError::invalid("This table has no axis that way to give new points.")
            })?];
            if points.len() != constant.tokens.len() {
                return Err(EcuError::invalid(format!(
                    "This table always has {} points along that axis; {} were given.",
                    constant.tokens.len(),
                    points.len()
                )));
            }
            let mut last: Option<f64> = None;
            for (index, point) in points.iter().enumerate() {
                let stored = self.stored_text(constant, point)?;
                let value = stored.parse::<f64>().ok();
                if last.zip(value).is_some_and(|(last, value)| value <= last) {
                    return Err(EcuError::invalid(
                        "Each axis point has to be higher than the one before it, once rounded to what the ECU can hold.",
                    ));
                }
                last = value;
                if value != self.token(constant, index).parse::<f64>().ok() {
                    changes.insert(constant.tokens[index], stored);
                }
            }
        }
        Ok(self.written(&changes))
    }
}

impl MsqTune {
    /// Every change in the drafts as (where in the file, new text), each
    /// validated first.
    fn gather(
        &self,
        drafts: &[TableDraft],
        changes: &mut BTreeMap<(usize, usize), String>,
    ) -> EcuResult<()> {
        for draft in drafts {
            let entry = self.entry(&draft.table)?;
            let constant = &self.constants[entry.body];
            for (site, value) in &draft.changes {
                let index = self.value_index(entry, *site)?;
                let stored = self.stored_text(constant, value)?;
                let same = if constant.choice {
                    stored == self.token(constant, index)
                } else {
                    stored.parse::<f64>().ok() == self.token(constant, index).parse::<f64>().ok()
                };
                if !same {
                    changes.insert(constant.tokens[index], stored);
                }
            }
        }
        Ok(())
    }

    /// The tune with the changes written in.
    fn written(&self, changes: &BTreeMap<(usize, usize), String>) -> ExportOutput {
        let mut bytes = self.source.clone();
        // From the end back, so earlier positions stay where they are.
        for ((start, end), text) in changes.iter().rev() {
            let replacement: Vec<u8> = if self.utf8 {
                text.as_bytes().to_vec()
            } else {
                text.chars()
                    .map(|character| u8::try_from(u32::from(character)).unwrap_or(b'?'))
                    .collect()
            };
            bytes.splice(*start..*end, replacement);
        }
        ExportOutput {
            format: FORMAT.key,
            bytes,
            changed_cells: changes.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INI: &str = r#"
[MegaTune]
   signature = "MS3 Format 0001.00 " ; comment, with "quotes"
[Constants]
   page = 1
#if CELSIUS
      fanTemp   = scalar, S16, 10, "C", 0.05555, -320, -40, 150, 1
#else
      fanTemp   = scalar, S16, 10, "F", 0.1, 0, -40, 300, 1
#endif
      reqFuel   = scalar, U16, 0, "ms", 0.001, 0, 0, 65.0, 2
      algorithm = bits, U08, 2, [0:2], "INVALID", "Speed Density", "Alpha-N", "MAF"
      veTable1  = array, U16, 100, [2x3], "%", 0.1, 0, 0, {vehigh}, 1
      frpm      = array, U16, 200, [3], "RPM", 1, 0, 0, 15000, 0
      fmap      = array, S16, 210, [2], { bitStringValue(units, algorithm) }, 0.1, 0, 0, 400, 1
      warm_x    = array, S16, 300, [3], "C", 1, 0, -40, 200, 0
      warm_y    = array, U08, 310, [3], "%", 1, 0, 100, 255, 0
[TableEditor]
   table = veTable1Tbl, veTable1Map, "Fuel VE Table 1", 4
      xBins = frpm, rpm
      yBins = fmap, fuelload
      zBins = veTable1
[CurveEditor]
   curve = warmup, "Warmup Enrichment"
      xBins = warm_x, coolant
      yBins = warm_y
[UserDefined]
   dialog = engine, "Engine and Sequential Settings"
      field = "Required Fuel", reqFuel
      field = "Control Algorithm", algorithm, { 1 }
"#;

    const MSQ: &str = r#"<?xml version="1.0" encoding="ISO-8859-1"?>
<msq xmlns="http://www.msefi.com/:msq">
<versionInfo fileFormat="5.0" firmwareInfo="MS3+1.9.9+release+++++20200101" nPages="2" signature="MS3 Format 0001.00 "/>
<page>
<pcVariable name="tsCanId">"CAN ID 0"</pcVariable>
</page>
<page number="0">
<constant digits="2" name="reqFuel" units="ms">11.7</constant>
<constant name="algorithm">"Speed Density"</constant>
<constant digits="1" name="fanTemp" units="C">90.0</constant>
<constant cols="3" digits="1" name="veTable1" rows="2" units="%">
         42.0 43.5 44.0 
         50.0 51.5 52.0 
      </constant>
<constant cols="1" digits="0" name="frpm" rows="3" units="RPM">
         700.0 
         2000.0 
         6000.0 
      </constant>
<constant cols="1" digits="1" name="fmap" rows="2" units="kPa">
         30.0 
         100.0 
      </constant>
<constant cols="1" digits="0" name="warm_x" rows="3" units="C">
         -40.0 
         20.0 
         80.0 
      </constant>
<constant cols="1" digits="0" name="warm_y" rows="3" units="%">
         180.0 
         130.0 
         100.0 
      </constant>
<constant cols="2" digits="0" name="spare" rows="2">
         1.0 2.0 
         3.0 4.0 
      </constant>
</page>
</msq>
"#;

    #[test]
    fn the_version_line_is_found_at_the_end_of_the_file() {
        let line = MSQ
            .lines()
            .find(|line| line.contains("<versionInfo"))
            .unwrap();
        let moved = MSQ
            .replace(&format!("{line}\n"), "")
            .replace("</msq>", &format!("{}{line}\n</msq>", " ".repeat(5000)));
        assert!(moved.find("<versionInfo").unwrap() > 4096);
        let tune = MsqTune::open(moved.as_bytes(), Some(INI.as_bytes())).unwrap();
        assert_eq!(tune.signature, "MS3 Format 0001.00 ");
        assert!(tune.capabilities().edit_tables.is_available());
    }

    #[test]
    fn a_definition_from_another_day_with_the_same_layout_opens_with_a_note() {
        let msq = MSQ.replace(
            "MS3 Format 0001.00 ",
            "rusEFI master.2026.11.13.uaefi.359119271",
        );
        let ini = |signature: &str| INI.replace("MS3 Format 0001.00 ", signature);
        let same = ini("rusEFI master.2026.11.13.uaefi.359119271");
        let tune = MsqTune::open(msq.as_bytes(), Some(same.as_bytes())).unwrap();
        assert!(!tune.identity().profile.contains("different day"));

        let other_day = ini("rusEFI master.2026.11.12.uaefi.359119271");
        let tune = MsqTune::open(msq.as_bytes(), Some(other_day.as_bytes())).unwrap();
        assert!(tune.identity().profile.ends_with(OTHER_BUILD));
        assert!(tune.capabilities().edit_tables.is_available());

        for different in [
            "rusEFI master.2026.11.13.uaefi.111111111",
            "rusEFI master.2026.11.13.proteus_f4.359119271",
            "rusEFI lts.2026.11.13.uaefi.359119271",
        ] {
            let ini = ini(different);
            assert!(MsqTune::open(msq.as_bytes(), Some(ini.as_bytes())).is_err());
        }
    }

    #[test]
    fn only_a_build_date_is_taken_out_of_a_signature() {
        assert_eq!(
            without_build_date("rusEFI master.2026.11.13.uaefi.359119271"),
            "rusEFI master.uaefi.359119271"
        );
        assert_eq!(
            without_build_date("MS3 Format 0523.15 "),
            "MS3 Format 0523.15"
        );
        assert_eq!(without_build_date("speeduino 202402"), "speeduino 202402");
    }

    #[test]
    fn sums_from_a_definition_are_worked_out() {
        let known = |name: &str| match name {
            "mode" => Some(0.0),
            "algorithm" => Some(0.0),
            "metric" => Some(1.0),
            "load" => Some(80.0),
            _ => None,
        };
        let sum =
            "!(mode == 1 || (mode == 0 && algorithm == 0)) || metric ? load : load * 0.145038";
        assert_eq!(work_out(sum, &known), Some(80.0));
        assert_eq!(work_out("(mode == 1) ? 3 : -2 + 4 * 2", &known), Some(6.0));
        assert_eq!(work_out("load / 4 >= 20 && !mode", &known), Some(1.0));
        assert_eq!(work_out("missing + 1", &known), None);
        assert_eq!(work_out("load +", &known), None);
        assert_eq!(work_out("table(load, 3)", &known), None);
    }

    /// A cut-down rusEFI definition: the load axis's unit is a pick from a
    /// list, kept right by a sum, and its live channel is named through a
    /// worked-out value.
    const AXIS_INI: &str = r#"
#define load_modes = "Speed Density", "MAF", "Alpha-N"
[TunerStudio]
   queryCommand = "S"
   signature = "rusEFI test"
[Constants]
   messageEnvelopeFormat = msEnvelope_1.0
   endianness = little
   blockingFactor = 6
   page = 1
   metric    = bits, U32, 0, [1:1], "Imperial", "Metric"
   algorithm = bits, U08, 4, [0:2], $load_modes
   override  = bits, U08, 5, [0:1], "None", "MAP", "TPS"
   veTable   = array, U16, 100, [2x2], "%", 0.1, 0, 0, 999, 1
   veRpm     = array, U16, 200, [2], "RPM", 1, 0, 0, 18000, 0
   veLoad    = array, U16, 210, [2], {bitStringValue(loadUnits, loadUnit)}, 1, 0, 0, 650, 0
[PcVariables]
   loadUnits = bits, U08, [0:1], "psi", "kPa", "%", "Lua"
   loadUnit  = scalar, U08, "", 1, 0, 0, 3, 0, noMsqSave
[ConstantsExtensions]
   maintainConstantValue = loadUnit, { (override == 1 || (override == 0 && algorithm == 0)) ? metric : 2 }
[OutputChannels]
   ochGetCommand = "O%2o%2c"
   ochBlockSize = 16
   RPMValue = scalar, U16, 4, "RPM", 1, 0
   veAxis   = scalar, U16, 6, "%", 0.01, 0
   MAPValue = scalar, U16, 10, "kPa", 0.03, 0
   fuelCutReason = scalar, S08, 8, "code", 1, 0
   dfcoActive = bits, U32, 0, [2:2]
   veAxisShown = { !(override == 1 || (override == 0 && algorithm == 0)) || metric ? veAxis : veAxis * 0.145038 }
[Datalog]
   entry = veAxis, "VE: load axis", float, "%.1f"
[TableEditor]
   table = veTbl, veMap, "VE Table", 1
      xBins = veRpm, RPMValue
      yBins = veLoad, veAxisShown
      zBins = veTable
"#;

    fn axis_tune(metric: &str, algorithm: &str) -> MsqTune {
        let msq = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<msq xmlns="http://www.msefi.com/:msq">
<page number="0">
<constant name="metric">"{metric}"</constant>
<constant name="algorithm">"{algorithm}"</constant>
<constant name="override">"None"</constant>
<constant cols="2" digits="1" name="veTable" rows="2" units="%">
 50.0 60.0
 70.0 80.0
</constant>
<constant cols="1" digits="0" name="veRpm" rows="2" units="RPM">
 1000.0
 6000.0
</constant>
<constant cols="1" digits="0" name="veLoad" rows="2" units="{{bitStringValue(loadUnits, loadUnit)}}">
 30.0
 100.0
</constant>
</page>
<versionInfo fileFormat="5.0" firmwareInfo="rusEFI" nPages="1" signature="rusEFI test"/>
</msq>"#
        );
        MsqTune::open(msq.as_bytes(), Some(AXIS_INI.as_bytes())).unwrap()
    }

    #[test]
    fn a_load_axis_gets_its_unit_and_its_live_channel_from_the_definition() {
        let tune = axis_tune("Metric", "Speed Density");
        let table = tune.table(&id(&tune, "VE Table")).unwrap();
        let (across, down) = (&table.axes[0], &table.axes[1]);
        assert_eq!(
            (across.name.as_str(), across.channel.as_deref()),
            ("Engine Speed", Some("Engine Speed"))
        );
        assert_eq!(
            (
                down.name.as_str(),
                down.unit.as_str(),
                down.channel.as_deref()
            ),
            ("Manifold Pressure", "kPa", Some("Inlet Manifold Pressure")),
            "the real sensor, not the ECU's own load figure"
        );
        // The live value takes the axis's unit, and the two ways rusEFI
        // reports a fuel cut become one channel.
        let layout = tune.live.as_ref().unwrap();
        let unit_of = |name: &str| {
            let found = layout.channels.iter().find(|channel| channel.name == name);
            found.map(|channel| channel.unit.clone())
        };
        assert_eq!(unit_of("VE: load axis").as_deref(), Some("kPa"));
        assert_eq!(layout.channels.last().unwrap().name, "Fuel Cut State");
        assert_eq!(layout.channels.len(), layout.fields.len() + 1);
        let place = |name: &str| {
            let found = layout
                .channels
                .iter()
                .position(|channel| channel.name == name);
            found.unwrap()
        };
        assert_eq!(
            layout.added,
            vec![vec![
                (place("fuelCutReason"), 1.0),
                (place("dfcoActive"), 100.0)
            ]]
        );
        // The shared list was filled in, so the option can be edited.
        assert_eq!(tune.choices(&id(&tune, "algorithm")).len(), 3);

        // In psi the axis and the live value are in different units, so no
        // channel is claimed.
        let tune = axis_tune("Imperial", "Speed Density");
        let down = &tune.table(&id(&tune, "VE Table")).unwrap().axes[1];
        assert_eq!((down.unit.as_str(), down.channel.as_deref()), ("psi", None));

        // Another load source: a percentage, straight from the live value.
        let tune = axis_tune("Imperial", "Alpha-N");
        let down = &tune.table(&id(&tune, "VE Table")).unwrap().axes[1];
        assert_eq!(
            (
                down.name.as_str(),
                down.unit.as_str(),
                down.channel.as_deref()
            ),
            ("VE: load axis", "%", Some("VE: load axis"))
        );
    }

    const LIVE_INI: &str = r#"
[TunerStudio]
   queryCommand = "S"
   signature = "rusEFI master.2026.11.12.uaefi.359119271"
[Constants]
   messageEnvelopeFormat = msEnvelope_1.0
   endianness = little
   blockingFactor = 6 ; max chunk size
   page = 1
   reqFuel = scalar, U16, 0, "ms", 0.001, 0, 0, 65.0, 2
[OutputChannels]
   ochGetCommand = "O%2o%2c"
   ochBlockSize = 16
   needBurn = bits, U32, 0, [6:6]
   RPMValue = scalar, U16, 4, "RPM", 1, 0
   coolant = scalar, S16, 6, "deg C", 0.01, 0
   MAPValue = scalar, U16, 8, "kPa", 0.03333333333333333, 0
   lambdaValue = scalar, U16, 10, "", 1.0E-4, 0
   m_knockLevel = scalar, F32, 12, "Volts", 1, 0
   pastTheEnd = scalar, U16, 16, "V", 1, 0
   eitherOr = scalar, U08, 1, "C", 1, 0
   eitherOr = scalar, U08, 1, "F", 1.8, 17.78
   time = { timeNow }
   speedy = { RPMValue * 2 }
[Datalog]
   entry = m_knockLevel, "Knock: Current level", float, "%.3f"
   entry = needBurn, "needBurn", int, "%d"
"#;

    #[test]
    fn a_definition_with_live_values_can_be_watched_through_a_stand_in_ecu() {
        let msq = MSQ.replace(
            "MS3 Format 0001.00 ",
            "rusEFI master.2026.11.13.uaefi.359119271",
        );
        let tune = MsqTune::open(msq.as_bytes(), Some(LIVE_INI.as_bytes())).unwrap();
        assert_eq!(tune.live_rates(), RATES);
        let (address, _ecu) = tune.live_pretend().unwrap();
        let mut notes = Vec::new();
        let options = LiveOptions {
            address,
            max_rate_hz: 50.0,
        };
        let mut link = tune.live_connect(&options, &mut notes).unwrap();
        assert!(notes.iter().any(|note| note.contains("It answered")));
        let names: Vec<&str> = link
            .channels()
            .iter()
            .map(|channel| channel.name.as_str())
            .collect();
        // Not the value past the end of the block, the one declared two
        // ways, or the worked-out ones.
        assert_eq!(
            names,
            [
                "needBurn",
                "Engine Speed",
                "Coolant Temperature",
                "Inlet Manifold Pressure",
                "Exhaust Lambda",
                "Knock: Current level"
            ]
        );
        assert_eq!(link.channels()[1].unit, "RPM");
        assert_eq!(link.channels()[1].rate_hz, 50.0);
        let mut seen = Vec::new();
        let began = std::time::Instant::now();
        while seen.len() < 3 {
            assert!(began.elapsed() < std::time::Duration::from_secs(10));
            link.read(
                std::time::Duration::from_millis(25),
                &mut |_, first, values| {
                    assert_eq!(first, 0);
                    seen.push(values.to_vec());
                },
            )
            .unwrap();
        }
        let values = &seen[2];
        assert_eq!(values[0], 0.0);
        assert!((900.0..=6500.0).contains(&values[1]), "{}", values[1]);
        assert!((values[2] - 84.0).abs() < 0.006);
        assert!((30.0..=176.0).contains(&values[3]), "{}", values[3]);
        assert!((0.849..=0.951).contains(&values[4]), "{}", values[4]);
        assert!((0.0..=1.0).contains(&values[5]));
        link.close();
    }

    #[test]
    fn a_tune_that_cannot_be_watched_says_why() {
        // A definition with no live values, as the plain one here.
        let plain = open(true);
        assert!(plain.live_rates().is_empty());
        assert_eq!(plain.live_pretend().err().unwrap().message, NO_LIVE_LINK);
        // No definition at all.
        let alone = open(false);
        assert!(alone.live_rates().is_empty());
        let options = LiveOptions {
            address: "127.0.0.1".to_owned(),
            max_rate_hz: 10.0,
        };
        let refused = alone.live_connect(&options, &mut Vec::new());
        assert_eq!(refused.err().unwrap().message, NO_LIVE_DEFINITION);
        // A way of asking this app does not speak, as a MegaSquirt's.
        let msq = MSQ.replace(
            "MS3 Format 0001.00 ",
            "rusEFI master.2026.11.12.uaefi.359119271",
        );
        let serial = LIVE_INI.replace("O%2o%2c", r"r\$tsCanId\x07%2o%2c");
        let tune = MsqTune::open(msq.as_bytes(), Some(serial.as_bytes())).unwrap();
        assert!(tune.live_rates().is_empty());
        let unwrapped = LIVE_INI.replace("msEnvelope_1.0", "none");
        let tune = MsqTune::open(msq.as_bytes(), Some(unwrapped.as_bytes())).unwrap();
        assert!(tune.live_rates().is_empty());
    }

    fn open(with_definition: bool) -> MsqTune {
        MsqTune::open(MSQ.as_bytes(), with_definition.then_some(INI.as_bytes())).unwrap()
    }

    fn id(tune: &MsqTune, name: &str) -> TableId {
        tune.tables()
            .into_iter()
            .find(|table| table.name == name)
            .unwrap_or_else(|| panic!("no entry named {name}"))
            .id
    }

    #[test]
    fn a_tune_and_its_definition_give_tables_curves_and_settings() {
        let tune = open(true);
        assert_eq!(
            tune.identity().profile,
            "MS3 1.9.9 release (MS3 Format 0001.00)"
        );
        let tables = tune.tables();
        let named: Vec<(&str, &str, bool)> = tables
            .iter()
            .map(|table| (table.group[0].as_str(), table.name.as_str(), table.single))
            .collect();
        assert_eq!(
            named,
            [
                ("Tables", "Fuel VE Table 1", false),
                ("Curves", "Warmup Enrichment", false),
                ("Settings", "Required Fuel", true),
                ("Settings", "Control Algorithm", true),
                ("Other settings", "fanTemp", true),
                ("Other tables", "spare", false),
            ],
            "axes are part of their table, not listed again"
        );
        let ve = tune.table(&id(&tune, "Fuel VE Table 1")).unwrap();
        assert_eq!(ve.shape(), [3, 2, 1]);
        assert_eq!(ve.axes[0].name, "Engine Speed");
        assert_eq!(ve.axes[0].labels, ["700", "2000", "6000"]);
        assert_eq!(ve.axes[1].labels, ["30.0", "100.0"]);
        assert_eq!(ve.cell([1, 1, 0]).unwrap().text, "51.5");
        let warm = tune.table(&id(&tune, "Warmup Enrichment")).unwrap();
        assert_eq!(warm.shape(), [3, 1, 1], "a curve is one row");
        assert_eq!(warm.cell([2, 0, 0]).unwrap().text, "100");
        assert_eq!(
            tune.choices(&id(&tune, "Control Algorithm")),
            ["Speed Density", "Alpha-N", "MAF"]
        );
        let spare = tune.table(&id(&tune, "spare")).unwrap();
        assert_eq!(spare.shape(), [2, 2, 1]);
        assert!(
            !spare.summary.edit.is_editable(),
            "the definition does not describe it"
        );
    }

    #[test]
    fn the_makers_note_on_a_setting_is_passed_on_as_help() {
        // Made-up notes, laid out as a definition file writes them.
        let ini = format!(
            "{INI}[SettingContextHelp]\n   reqFuel = \"How long one squirt is; set it first.\\nSecond line, with \\\"quotes\\\".\" ; a comment\n   veTable1 = \"The main table = fuel.\"\n   nothingHere = \"\"\n"
        );
        let tune = MsqTune::open(MSQ.as_bytes(), Some(ini.as_bytes())).unwrap();
        let help = |name: &str| {
            tune.table(&id(&tune, name))
                .unwrap()
                .notes
                .into_iter()
                .find(|(key, _)| key == "help")
                .map(|(_, help)| help)
        };
        assert_eq!(
            help("Required Fuel").as_deref(),
            Some("How long one squirt is; set it first.\nSecond line, with \"quotes\".")
        );
        assert_eq!(
            help("Fuel VE Table 1").as_deref(),
            Some("The main table = fuel.")
        );
        // No note in the file, no button.
        assert_eq!(help("Control Algorithm"), None);
        // And none without the definition file.
        let alone = open(false);
        assert!(alone.tables().iter().all(|summary| {
            alone
                .table(&summary.id)
                .unwrap()
                .notes
                .iter()
                .all(|(key, _)| key != "help")
        }));
    }

    #[test]
    fn values_are_checked_snapped_and_written_in_place() {
        let tune = open(true);
        let ve = id(&tune, "Fuel VE Table 1");
        assert_eq!(tune.normalize(&ve, [0, 0, 0], " 45.26 ").unwrap(), "45.3");
        assert!(
            tune.normalize(&ve, [0, 0, 0], "-1").is_err(),
            "below its limit"
        );
        assert!(
            tune.normalize(&ve, [0, 0, 0], "70000").is_err(),
            "more than it can store"
        );
        assert!(tune.normalize(&ve, [3, 0, 0], "45").is_err());
        let fuel = id(&tune, "Required Fuel");
        let error = tune.normalize(&fuel, [0, 0, 0], "70").unwrap_err();
        assert_eq!(error.message, "The ECU allows 0 to 65 ms here.");
        let mode = id(&tune, "Control Algorithm");
        assert_eq!(tune.normalize(&mode, [0, 0, 0], "maf").unwrap(), "MAF");
        assert!(tune.normalize(&mode, [0, 0, 0], "INVALID").is_err());
        // Declared two ways: still a number, with no limit to hold it to.
        let fan = id(&tune, "fanTemp");
        assert_eq!(tune.normalize(&fan, [0, 0, 0], "95").unwrap(), "95.0");

        let draft = |table: &TableId, site, value: &str| TableDraft {
            table: table.clone(),
            changes: BTreeMap::from([(site, value.to_owned())]),
        };
        let output = tune
            .export(
                "msq",
                &[
                    draft(&ve, [1, 1, 0], "60"),
                    draft(&mode, [0, 0, 0], "Alpha-N"),
                    draft(&fuel, [0, 0, 0], "11.7"),
                ],
            )
            .unwrap();
        assert_eq!(output.changed_cells, 2, "an unchanged value is left alone");
        assert_eq!(
            String::from_utf8(output.bytes.clone()).unwrap(),
            MSQ.replace("51.5", "60.0")
                .replace("\"Speed Density\"", "\"Alpha-N\"")
        );
        let again = MsqTune::open(&output.bytes, Some(INI.as_bytes())).unwrap();
        assert_eq!(
            again.table(&ve).unwrap().cell([1, 1, 0]).unwrap().text,
            "60.0"
        );
        assert_eq!(tune.export("msq", &[]).unwrap().bytes, MSQ.as_bytes());
    }

    #[test]
    fn a_value_stored_as_a_decimal_can_be_changed_and_is_not_snapped() {
        // rusEFI stores many values as decimals (F32), where MS3 stores
        // whole steps.
        let ini = INI.replace(
            "reqFuel   = scalar, U16, 0, \"ms\", 0.001, 0, 0, 65.0, 2",
            "reqFuel   = scalar, F32, 0, \"ms\", 1, 0, 0, 65.0, 2",
        );
        assert_ne!(ini, INI);
        let tune = MsqTune::open(MSQ.as_bytes(), Some(ini.as_bytes())).unwrap();
        let fuel = id(&tune, "Required Fuel");
        let summary = tune
            .tables()
            .into_iter()
            .find(|summary| summary.id == fuel)
            .unwrap();
        assert_eq!(summary.edit, EditPolicy::Editable);
        assert_eq!(tune.normalize(&fuel, [0, 0, 0], "12.345").unwrap(), "12.35");
        let error = tune.normalize(&fuel, [0, 0, 0], "70").unwrap_err();
        assert_eq!(error.message, "The ECU allows 0 to 65 ms here.");
        let output = tune
            .export(
                "msq",
                &[TableDraft {
                    table: fuel.clone(),
                    changes: BTreeMap::from([([0, 0, 0], "12.345".to_owned())]),
                }],
            )
            .unwrap();
        assert_eq!(
            String::from_utf8(output.bytes).unwrap(),
            MSQ.replace(">11.7<", ">12.35<")
        );
    }

    #[test]
    fn a_tables_axis_points_can_be_moved_but_not_added_or_taken_away() {
        let tune = MsqTune::open(MSQ.as_bytes(), Some(INI.as_bytes())).unwrap();
        let ve = id(&tune, "Fuel VE Table 1");
        let room = tune.axis_room(&ve, AxisRole::X).unwrap();
        assert_eq!((room.capacity, room.fewest), (3, 3));
        assert_eq!((room.minimum, room.maximum), (Some(0.0), Some(15000.0)));
        // The middle engine speed point moves from 2,000 to 3,000 rpm, and
        // the values under it are given as re-worked.
        let reshape = |points: &[&str]| Reshape {
            table: ve.clone(),
            axes: [
                Some(points.iter().map(|point| (*point).to_owned()).collect()),
                None,
                None,
            ],
            body: BTreeMap::from([
                ([1, 0, 0], "43.8".to_owned()),
                ([1, 1, 0], "51.8".to_owned()),
            ]),
        };
        let output = tune
            .export_reshaped("msq", &[], &reshape(&["700", "3000", "6000"]))
            .unwrap();
        assert_eq!(output.changed_cells, 3);
        assert_eq!(
            String::from_utf8(output.bytes.clone()).unwrap(),
            MSQ.replace("2000.0", "3000.0")
                .replace("43.5", "43.8")
                .replace("51.5", "51.8")
        );
        let again = MsqTune::open(&output.bytes, Some(INI.as_bytes())).unwrap();
        assert_eq!(again.table(&ve).unwrap().axes[0].labels[1], "3000");
        // A point more or fewer is refused, and so are points out of order.
        let error = tune
            .export_reshaped("msq", &[], &reshape(&["700", "6000"]))
            .unwrap_err();
        assert!(
            error.message.contains("always has 3 points"),
            "{}",
            error.message
        );
        assert!(
            tune.export_reshaped("msq", &[], &reshape(&["700", "6500", "6000"]))
                .is_err()
        );
    }

    #[test]
    fn the_tune_alone_is_view_only_and_a_wrong_definition_is_refused() {
        let tune = open(false);
        let tables = tune.tables();
        assert!(tables.iter().all(|table| !table.edit.is_editable()));
        assert!(tables.iter().any(|table| table.name == "veTable1"));
        let ve = id(&tune, "veTable1");
        assert_eq!(tune.table(&ve).unwrap().shape(), [3, 2, 1]);
        assert!(tune.normalize(&ve, [0, 0, 0], "45").is_err());

        let other = INI.replace("0001.00", "0002.00");
        let error = MsqTune::open(MSQ.as_bytes(), Some(other.as_bytes()))
            .err()
            .unwrap();
        assert!(error.message.contains("0002.00") && error.message.contains("0001.00"));
        assert!(MsqTune::open(b"<Configuration/>", None).is_err());
    }
}
