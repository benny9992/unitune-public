//! MoTeC M1 tunes as an ECU adapter.
//!
//! A thin wrapper over the existing readers: [`crate::CalibrationDocument`]
//! and [`crate::CalibrationSession`] own the M1CFG text and its byte-preserving
//! export, and [`crate::package_units`] owns units, active table sizes and
//! value limits from the matching package.
//!
//! A handful of tables are bound to the package through
//! [`crate::package_units`]. Every other table is described from what the
//! package itself declares about it (`TableDeclaration`): the channel each
//! axis follows, its units, the unit M1 Tune shows and the allowed range.
//! Those are shown at the size in use, in the shown unit, and can be
//! edited. A table the package says nothing certain about is shown
//! read-only exactly as stored.

use std::collections::BTreeMap;

use super::{
    AdapterDescriptor, Availability, Axis, AxisRole, AxisRoom, Capabilities, Cell, Detection,
    DocumentIdentity, EcuAdapter, EcuError, EcuResult, EditPolicy, ExportFormat, ExportOutput,
    InputSlot, IoChoice, IoDirection, IoFunction, IoMap, IoPin, NativeValue, PinKind, Reshape,
    Site, SourceBytes, Table, TableDraft, TableId, TableSummary, TuneDocument, check_inputs,
    m1_hardware,
};
use crate::{
    CalibrationCell, CalibrationDocument, CalibrationItem, CalibrationItemKind, CalibrationSession,
    compact_native_number,
    package_units::{DisplayProfile, PackageUnits},
    tune_file::{LoadedTune, build_staged_merge},
};

mod ld_capture;
mod live;
mod recording;

pub use ld_capture::{FromLd, ld_as_capture};

pub const ID: &str = "motec-m1";
const NO_PACKAGE: &str = "Load the matching package to edit. Without it the units, active table sizes and value limits are unknown.";
const NOT_DESCRIBED: &str = "Shown as stored. This app does not yet know this table's units and limits, so it is view only.";
const FORMAT: ExportFormat = ExportFormat {
    key: "m1cfg",
    label: "M1 tune (M1CFG)",
    extension: "m1cfg",
};
/// One table as the CSV that M1 Tune's table Import reads.
pub const TABLE_CSV: ExportFormat = ExportFormat {
    key: "table-csv",
    label: "Table CSV for M1 Tune import",
    extension: "csv",
};
/// The only table whose M1 Tune CSV headings are known so far.
const CSV_TABLE: &str = "Engine.Efficiency.Value";
const INPUTS: [InputSlot; 3] = [
    InputSlot {
        key: "tune",
        label: "M1 tune",
        required: true,
        hint: "An .m1cfg tune, or a package archive that contains one.",
        extensions: &["m1cfg", "m1pkg-archive"],
    },
    InputSlot {
        key: "package",
        label: "M1 package",
        required: false,
        hint: "The package the tune belongs to. Needed for units and editing.",
        extensions: &["m1pkg", "m1pkg-archive"],
    },
    InputSlot {
        key: FROM_ECU,
        label: "values read from an ECU",
        required: false,
        hint: "What unitune read out of an ECU, to open in place of the archive's own values.",
        extensions: &[FROM_ECU_ENDING],
    },
];

/// The input that carries values read out of an ECU, and the ending of
/// the file unitune keeps them in.
const FROM_ECU: &str = super::FROM_ECU_INPUT;
const FROM_ECU_ENDING: &str = "m1mem";

pub struct MotecM1;

impl EcuAdapter for MotecM1 {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: ID,
            brand: "MoTeC",
            profile: "M1",
        }
    }

    fn inputs(&self) -> Vec<InputSlot> {
        INPUTS.to_vec()
    }

    fn detect(&self, file_name: &str, head: &[u8]) -> Detection {
        let name = file_name.to_ascii_lowercase();
        let configuration = String::from_utf8_lossy(head).contains("<Configuration");
        if configuration && name.ends_with(".m1cfg") {
            Detection::Match
        } else if configuration || name.ends_with(".m1cfg") || name.ends_with(".m1pkg-archive") {
            Detection::Possible
        } else {
            Detection::No
        }
    }

    fn open(&self, sources: &[SourceBytes<'_>]) -> EcuResult<Box<dyn TuneDocument>> {
        check_inputs(&INPUTS, sources)?;
        let source = |key| sources.iter().find(|source| source.key == key);
        let tune = source("tune").expect("checked inputs include the tune");
        let unsupported =
            |error: crate::CalibrationError| EcuError::not_supported(error.to_string());
        let mut loaded = match source(FROM_ECU) {
            Some(memory) => {
                LoadedTune::from_bytes_with_memory(tune.bytes, tune.file_name, memory.bytes)
            }
            None => LoadedTune::from_bytes_leaving_out(tune.bytes, tune.file_name),
        }
        .map_err(unsupported)?;
        // Tagged cells are ordinary cells here; the tag is kept as it is.
        loaded.document.unlock_flagged_cells();
        // An archive holds its own package. Another one beside it would
        // describe this tune's tables and live channels from the wrong
        // firmware, so it is turned away here; a package found by itself
        // beside an archive is then simply not used.
        if loaded.archive_source.is_some() && source("package").is_some() {
            return Err(EcuError::not_supported(
                "This archive already holds its own package, so it is opened without a separate one.",
            ));
        }
        let units = match source("package") {
            Some(package) => Some(
                // A table of a firmware not seen before is left to be
                // described from the package, not a reason to refuse it.
                PackageUnits::from_bytes_leaving_out(package.bytes).map_err(unsupported)?,
            ),
            None => loaded.package_units,
        };
        let profile = units
            .map(|units| units.bind(&loaded.document))
            .transpose()
            .map_err(unsupported)?;
        let definition = [source("package"), Some(tune)]
            .into_iter()
            .flatten()
            .find_map(|source| crate::package_units::definition_record(source.bytes).ok());
        // The same file that describes the settings describes where the
        // live channels are.
        let live_source = [source("package"), Some(tune)]
            .into_iter()
            .flatten()
            .find(|source| crate::package_units::definition_record(source.bytes).is_ok())
            .map(|source| std::sync::Arc::<[u8]>::from(source.bytes));
        let Declarations {
            io: io_declared,
            settings,
            tables,
            help,
        } = definition.as_deref().map(declarations).unwrap_or_default();
        let model = definition.as_deref().and_then(target_model);
        Ok(Box::new(M1Tune {
            io_declared,
            settings,
            tables,
            help,
            model,
            live_source,
            archive: loaded.archive_source.is_some(),
            memory: loaded.memory,
            places: loaded.places,
            saved_file: loaded.saved_file,
            from_ecu: source(FROM_ECU).is_some(),
            session: CalibrationSession::new(loaded.document),
            profile,
        }))
    }

    fn live_find(&self, wait: std::time::Duration) -> Vec<(String, String)> {
        on_the_cable(wait)
    }

    fn shelved(&self) -> &'static [&'static str] {
        &["m1pkg-archive"]
    }

    fn live_fetch_whole(
        &self,
        address: &str,
        shelf: &super::Shelf<'_>,
        notes: &mut Vec<String>,
    ) -> EcuResult<(usize, super::Fetched)> {
        let says = live::says_it_runs(address, notes)?;
        if says.is_empty() {
            return Err(EcuError::not_supported(
                "The ECU would not say which package it runs, so no package could be chosen for it. Open a tune saved from this ECU and read it with that open.",
            ));
        }
        // Likeliest first: a file named for more of what the ECU says.
        let mut order: Vec<usize> = (0..shelf.names.len()).collect();
        order.sort_by_key(|index| {
            std::cmp::Reverse(
                says.iter()
                    .filter(|said| shelf.names[*index].contains(said.as_str()))
                    .count(),
            )
        });
        for index in order {
            let Some(bytes) = (shelf.read)(index) else {
                continue;
            };
            let Ok(catalog) = live::catalog(Some(&bytes)) else {
                continue;
            };
            if !live::is_the_one(&catalog, &says) {
                continue;
            }
            let Ok(loaded) = LoadedTune::from_bytes_leaving_out(&bytes, &shelf.names[index]) else {
                continue;
            };
            let Some(held) = loaded.memory else {
                continue;
            };
            let (bytes, withheld, says) = live::fetch(&catalog, address, held.len(), notes)?;
            return Ok((
                index,
                fetched(&held, bytes, &withheld, &says, "the package as it ships"),
            ));
        }
        Err(EcuError::not_supported(format!(
            "The ECU says it runs {}. No package archive for exactly that is in the packages folder. Put MoTeC's package of that version there, or open a tune saved from this ECU and read it with that open.",
            says.join(", ")
        )))
    }
}

/// The one table whose values are written to a running ECU so far: the
/// fuel table. The owner asked for it to be kept to that (1 Dec).
const SENT: &str = "Engine.Efficiency.Value";

/// M1 ECUs that answer on the cables plugged into this computer.
fn on_the_cable(wait: std::time::Duration) -> Vec<(String, String)> {
    super::local_names::find(live::FOUND_AS, wait)
        .into_iter()
        .map(|found| (found.name, super::xcp::typed(&found.address)))
        .collect()
}

/// What was read from an ECU, made ready to open: the places the ECU
/// would not give are left as `held` has them, and the remark counts how
/// the rest differs from it.
fn fetched(
    held: &[u8],
    mut bytes: Vec<u8>,
    withheld: &[(usize, usize)],
    says: &str,
    against: &str,
) -> super::Fetched {
    let mut kept_back = 0;
    for (start, long) in withheld {
        bytes[*start..start + long].copy_from_slice(&held[*start..start + long]);
        kept_back += long.div_ceil(4);
    }
    let differing = bytes
        .chunks(4)
        .zip(held.chunks(4))
        .filter(|(ecu, file)| ecu != file)
        .count();
    let read = format!(
        "Read {} bytes from the ECU, which says it runs {says}.",
        bytes.len()
    );
    let differs = match differing {
        0 => format!("Every value is the same as {against}."),
        1 => format!("One value differs from {against}."),
        many => format!("{many} values differ from {against}."),
    };
    let kept = match kept_back {
        0 => String::new(),
        count => format!(
            " The ECU would not give {count} of its values; those are left as in {against}."
        ),
    };
    super::Fetched {
        input: FROM_ECU,
        ending: FROM_ECU_ENDING,
        bytes,
        remark: format!("{read} {differs}{kept}"),
        earlier: None,
        differing,
    }
}

use m1_hardware::NOT_IN_USE;

/// The ECU model a package was built for, from its `TargetModel` identity.
fn target_model(definition: &[u8]) -> Option<&'static m1_hardware::Model> {
    let head = String::from_utf8_lossy(&definition[..definition.len().min(4096)]);
    let id = head
        .split_once("<TargetModel ID=\"")?
        .1
        .split_once('"')?
        .0
        .to_owned();
    m1_hardware::Model::find(&id)
}

/// What the package says about one hardware assignment setting.
#[derive(Debug, Clone, Default)]
struct IoDeclaration {
    direction: Option<IoDirection>,
    /// What the function needs its input or output to be able to do.
    needs: Vec<String>,
    /// Fixed by the firmware; there is nothing to choose.
    fixed: bool,
}

fn xml_child<'a, 'input>(
    parent: roxmltree::Node<'a, 'input>,
    tag: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    parent.children().find(|node| node.has_tag_name(tag))
}

/// What the package says about one single-value setting.
#[derive(Debug, Clone, Default)]
struct SettingDeclaration {
    /// The unit M1 Tune shows the value in, when it is not the stored one.
    display_unit: Option<String>,
    decimals: Option<usize>,
    /// Allowed range, in the stored unit.
    minimum: Option<f64>,
    maximum: Option<f64>,
    /// The names a choice setting takes.
    choices: Vec<String>,
}

/// One quantity as the package declares it: a table's values, or the
/// points along one of its axes.
#[derive(Debug, Clone, Default, PartialEq)]
struct Quantity {
    /// How it is stored: `f32`, or `enum` for a choice.
    kind: String,
    /// The stored unit.
    unit: String,
    /// The unit M1 Tune shows it in, when it is not the stored one.
    display_unit: Option<String>,
    decimals: Option<usize>,
    /// Allowed range, in the stored unit.
    minimum: Option<f64>,
    maximum: Option<f64>,
    /// For a choice: the number each choice is stored as, and its name.
    choices: Vec<(i64, String)>,
}

/// What the package says about one table.
#[derive(Debug, Clone, Default, PartialEq)]
struct TableDeclaration {
    body: Quantity,
    /// X, Y and Z: the channel the axis follows, and what its points are.
    axes: [Option<(String, Quantity)>; 3],
}

#[derive(Debug, Default)]
struct Declarations {
    io: BTreeMap<String, IoDeclaration>,
    settings: BTreeMap<String, SettingDeclaration>,
    tables: BTreeMap<String, TableDeclaration>,
    /// What the package says each entry is for, in plain text.
    help: BTreeMap<String, String>,
}

/// How a stored number is shown: shown = stored x factor + offset.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shown {
    factor: f64,
    offset: f64,
}

impl Shown {
    const AS_STORED: Self = Self {
        factor: 1.0,
        offset: 0.0,
    };

    fn shown(self, stored: f64) -> f64 {
        stored * self.factor + self.offset
    }

    fn stored(self, shown: f64) -> f64 {
        (shown - self.offset) / self.factor
    }
}

/// How a table's stored unit becomes the unit M1 Tune shows, and that
/// unit's name here. Only pairs that are certain: for anything else the
/// answer is `None` and the table stays as stored.
fn shown_as(stored: &str, display: Option<&str>) -> Option<(Shown, String)> {
    let Some(display) = display.filter(|display| *display != stored) else {
        return Some((Shown::AS_STORED, stored.to_owned()));
    };
    let times = |factor: f64| Shown {
        factor,
        offset: 0.0,
    };
    Some(match (stored, display) {
        // A trim: 1 as stored is no change, and is shown as 0.
        ("ratio", "%Trim") => (
            Shown {
                factor: 100.0,
                offset: -100.0,
            },
            display.to_owned(),
        ),
        // Angles are stored after top dead centre and shown before it.
        ("deg", "dBTDC") => (times(-1.0), "°BTDC".to_owned()),
        // A stored angle counts later as more. MoTeC's own module files
        // (installed with M1 Build) give knock retard, which is never
        // below nought as stored, in dRTD; and an offset to an earlier
        // point, never above nought as stored, in dADV.
        ("deg", "dRTD") => (times(1.0), "° retard".to_owned()),
        ("deg", "dADV") => (times(-1.0), "° advance".to_owned()),
        ("deg", "dATDC") => (times(1.0), "°ATDC".to_owned()),
        ("m/s", "km/h") => (times(3.6), display.to_owned()),
        ("Pa", "MPa") => (times(1e-6), display.to_owned()),
        ("kg/s", "g/s") => (times(1e3), display.to_owned()),
        ("kg/s", "g/min") => (times(6e4), display.to_owned()),
        ("m3/s", "ml/min") => (times(6e7), display.to_owned()),
        _ => (times(display_factor(stored, display)?), display.to_owned()),
    })
}

/// How a stored unit becomes the unit M1 Tune shows: the multiplier. Only
/// pairs that are certain; anything else is shown as stored.
/// A stored angle as a live channel shows it: the same turn and name a
/// table in that display unit gets.
fn angle_shown(display: &str) -> Option<(f32, String)> {
    let (shown, unit) = shown_as("deg", Some(display))?;
    (shown.offset == 0.0 && display != "deg").then_some((shown.factor as f32, unit))
}

fn display_factor(stored: &str, display: &str) -> Option<f64> {
    Some(match (stored, display) {
        ("ratio", "%") => 100.0,
        ("s", "ms") | ("V", "mV") | ("A", "mA") | ("m", "mm") | ("m3", "l") => 1e3,
        ("s", "us") => 1e6,
        ("m3", "ul") => 1e9,
        ("deg/s", "rpm") => 1.0 / 6.0,
        ("Pa", "kPa" | "kPa a") | ("dPa", "kPa g" | "dkPa") => 1e-3,
        ("Pa", "bar") | ("dPa", "dbar") => 1e-5,
        ("m/s/s", "G") => 1.0 / 9.806_65,
        // Control gains: a fraction of output for each pascal, shown as a
        // percentage for each kilopascal or megapascal.
        ("ratio/Pa", "%/kPa") | ("ratio/(Pa.s)", "%/(kPa.s)") | ("ratio/(Pa/s)", "%/(kPa/s)") => {
            1e5
        }
        ("ratio/Pa", "%/MPa") | ("ratio/(Pa.s)", "%/(MPa.s)") | ("ratio/(Pa/s)", "%/(MPa/s)") => {
            1e8
        }
        ("ratio/s", "%/s") | ("ratio/K", "%/C") => 100.0,
        _ => return None,
    })
}

/// A value to six significant figures with trailing zeros dropped, keeping
/// at least `decimals` places.
fn tidy_number(value: f64, decimals: usize) -> String {
    if value == 0.0 || !value.is_finite() {
        return format!("{:.decimals$}", 0.0);
    }
    let magnitude = value.abs().log10().floor() as i32;
    let places = (5 - magnitude).clamp(0, 12) as usize;
    let mut text = format!("{value:.places$}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    let have = text.split_once('.').map_or(0, |(_, part)| part.len());
    if have < decimals {
        if have == 0 {
            text.push('.');
        }
        text.extend(std::iter::repeat_n('0', decimals - have));
    }
    if text == "-0" { "0".to_owned() } else { text }
}

/// What the package says each of its entries is for. The words are kept
/// once in the package's table of strings, written as a web page; an
/// entry points at its own by number.
fn help_declarations(document: &roxmltree::Document<'_>) -> BTreeMap<String, String> {
    let strings: BTreeMap<&str, String> = document
        .descendants()
        .filter(|node| node.has_tag_name("String"))
        .filter_map(|node| {
            let text = plain_words(node.text()?);
            (!text.is_empty()).then_some((node.attribute("ID")?, text))
        })
        .collect();
    document
        .descendants()
        .filter(|node| node.tag_name().name().starts_with("BuiltIn."))
        .filter_map(|node| {
            let id = xml_child(xml_child(node, "Properties")?, "Comment")?.attribute("StringID")?;
            Some((declared_name(node), strings.get(id)?.clone()))
        })
        .collect()
}

/// A piece of a web page as plain text: a line for each paragraph, a dot
/// before each item of a list, a table's cells side by side, and every
/// other mark-up dropped.
fn plain_words(page: &str) -> String {
    let mut out = String::new();
    let mut rest = page;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            rest = "";
            break;
        };
        let tag = rest[open + 1..open + close].trim().to_ascii_lowercase();
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or("");
        match (name, tag.starts_with('/')) {
            ("li", false) => out.push_str("\n\u{2022} "),
            ("td" | "th", true) => out.push_str("   "),
            ("p" | "ul" | "ol" | "tr" | "h1" | "h2" | "h3" | "h4" | "div" | "table", _)
            | ("br" | "figcaption", false) => out.push('\n'),
            _ => {}
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    let out = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&");
    let lines: Vec<String> = out
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        // A name marked up before a full stop leaves a gap in front of it.
        .map(|line| line.replace(" . ", ". ").replace(" , ", ", "))
        .map(|line| match line.strip_suffix(" .") {
            Some(start) => format!("{start}."),
            None => line,
        })
        .filter(|line| !line.is_empty() && line != "\u{2022}")
        .collect();
    lines.join("\n")
}

/// What the package says an entry is for: its own words, or those of the
/// group it is the one value of.
fn help_for<'a>(help: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    help.get(name)
        .or_else(|| help.get(name.rsplit_once('.')?.0))
        .map(String::as_str)
}

/// A package entry's name as a tune writes it: its own name after those
/// of the groups it sits in, joined by dots.
fn declared_name(node: roxmltree::Node<'_, '_>) -> String {
    let mut names: Vec<&str> = node
        .ancestors()
        .filter(|n| n.is_element() && n.tag_name().name().starts_with("BuiltIn."))
        .filter_map(|n| n.attribute("Name"))
        .collect();
    names.reverse();
    names.join(".")
}

/// One end of the range a package allows, when that end is switched on.
fn declared_limit(part: roxmltree::Node<'_, '_>, tag: &str) -> Option<f64> {
    part.children()
        .filter(|n| n.has_tag_name("Validator") && n.attribute("CLSID") == Some("MinMax"))
        .find_map(|validator| xml_child(validator, tag))
        .filter(|limit| limit.attribute("Enabled") == Some("1"))
        .and_then(|limit| limit.attribute("Value")?.trim().parse::<f64>().ok())
}

/// The unit and decimal places M1 Tune shows a value with.
fn declared_locale(properties: roxmltree::Node<'_, '_>) -> (Option<String>, Option<usize>) {
    let locale = xml_child(properties, "DefaultLocale");
    (
        locale
            .and_then(|locale| locale.attribute("DisplayUnit"))
            .map(str::to_owned),
        locale
            .and_then(|locale| locale.attribute("DisplayDPS")?.parse().ok())
            .filter(|places| *places <= 9),
    )
}

/// Every table the package declares, by the name it has in a tune.
fn table_declarations(document: &roxmltree::Document<'_>) -> BTreeMap<String, TableDeclaration> {
    // An axis is shown the way the channel it follows is shown.
    let channels: BTreeMap<String, (Option<String>, Option<usize>)> = document
        .descendants()
        .filter(|node| node.has_tag_name("BuiltIn.Channel"))
        .filter_map(|node| {
            let properties = xml_child(node, "Properties")?;
            Some((declared_name(node), declared_locale(properties)))
        })
        .collect();
    let choices: BTreeMap<&str, Vec<(i64, String)>> = document
        .descendants()
        .filter(|node| node.has_tag_name("Enum"))
        .filter_map(|node| {
            let items = node
                .children()
                .filter(|item| item.has_tag_name("EnumItem"))
                .filter_map(|item| {
                    Some((
                        item.attribute("Value")?.trim().parse().ok()?,
                        item.attribute("Name")?.to_owned(),
                    ))
                })
                .collect();
            Some((node.attribute("ID")?, items))
        })
        .collect();
    let quantity = |part: roxmltree::Node<'_, '_>| -> Option<Quantity> {
        let value = xml_child(part, "Value")?;
        Some(Quantity {
            kind: value.attribute("Type")?.to_owned(),
            unit: value.attribute("Unit").unwrap_or_default().to_owned(),
            display_unit: None,
            decimals: None,
            minimum: declared_limit(part, "Min"),
            maximum: declared_limit(part, "Max"),
            choices: value
                .attribute("EnumID")
                .and_then(|id| choices.get(id))
                .cloned()
                .unwrap_or_default(),
        })
    };
    let mut tables = BTreeMap::new();
    for node in document
        .descendants()
        .filter(|node| node.has_tag_name("BuiltIn.Table"))
    {
        let Some(properties) = xml_child(node, "Properties") else {
            continue;
        };
        let Some(mut body) = xml_child(properties, "Body").and_then(quantity) else {
            continue;
        };
        // The table's own output channel says how its values are shown.
        let output = xml_child(node, "Items")
            .into_iter()
            .flat_map(|items| items.children())
            .find(|item| {
                item.has_tag_name("BuiltIn.Channel") && item.attribute("Name") == Some("Value")
            })
            .and_then(|channel| xml_child(channel, "Properties"));
        if let Some(output) = output {
            (body.display_unit, body.decimals) = declared_locale(output);
        }
        let mut axes = [None, None, None];
        let mut understood = true;
        for (slot, tag) in axes.iter_mut().zip(["X", "Y", "Z"]) {
            let Some(axis) = xml_child(properties, tag) else {
                continue;
            };
            let (Some(input), Some(mut points)) = (axis.attribute("ItemInput"), quantity(axis))
            else {
                understood = false;
                continue;
            };
            if let Some((unit, decimals)) = channels.get(input) {
                (points.display_unit, points.decimals) = (unit.clone(), *decimals);
            }
            *slot = Some((input.to_owned(), points));
        }
        if understood {
            tables.insert(declared_name(node), TableDeclaration { body, axes });
        }
    }
    tables
}

/// Every hardware assignment, single-value setting and table the package
/// declares, by the name it has in a tune.
fn declarations(definition: &[u8]) -> Declarations {
    let mut all = Declarations::default();
    let Some(start) = definition.windows(5).position(|part| part == b"<?xml") else {
        return all;
    };
    let Ok(text) = std::str::from_utf8(&definition[start..]) else {
        return all;
    };
    let Ok(document) = roxmltree::Document::parse(text) else {
        return all;
    };
    let enums: BTreeMap<&str, Vec<String>> = document
        .descendants()
        .filter(|node| node.has_tag_name("Enum"))
        .filter_map(|node| {
            let names = node
                .children()
                .filter(|item| item.has_tag_name("EnumItem"))
                .filter_map(|item| item.attribute("Name"))
                .map(str::to_owned)
                .collect();
            Some((node.attribute("ID")?, names))
        })
        .collect();
    for node in document
        .descendants()
        .filter(|node| node.has_tag_name("BuiltIn.Parameter"))
    {
        let mut names: Vec<&str> = node
            .ancestors()
            .filter(|n| n.is_element() && n.tag_name().name().starts_with("BuiltIn."))
            .filter_map(|n| n.attribute("Name"))
            .collect();
        names.reverse();
        let Some(properties) = xml_child(node, "Properties") else {
            continue;
        };
        let Some(value) = xml_child(properties, "Value") else {
            continue;
        };
        let locale = xml_child(properties, "DefaultLocale");
        let limit = |tag: &str| {
            properties
                .children()
                .filter(|n| n.has_tag_name("Validator") && n.attribute("CLSID") == Some("MinMax"))
                .find_map(|validator| xml_child(validator, tag))
                .filter(|limit| limit.attribute("Enabled") == Some("1"))
                .and_then(|limit| limit.attribute("Value")?.trim().parse::<f64>().ok())
        };
        all.settings.insert(
            names.join("."),
            SettingDeclaration {
                display_unit: locale
                    .and_then(|locale| locale.attribute("DisplayUnit"))
                    .map(str::to_owned),
                decimals: locale
                    .and_then(|locale| locale.attribute("DisplayDPS")?.parse().ok())
                    .filter(|places| *places <= 9),
                minimum: limit("Min"),
                maximum: limit("Max"),
                choices: value
                    .attribute("EnumID")
                    .and_then(|id| enums.get(id))
                    .cloned()
                    .unwrap_or_default(),
            },
        );
    }
    all.tables = table_declarations(&document);
    all.help = help_declarations(&document);
    for node in document.descendants().filter(|node| {
        matches!(
            node.tag_name().name(),
            "BuiltIn.IOResourceParameter" | "BuiltIn.IOResourceConstant"
        )
    }) {
        let mut names: Vec<&str> = node
            .ancestors()
            .filter(|n| n.is_element() && n.tag_name().name().starts_with("BuiltIn."))
            .filter_map(|n| n.attribute("Name"))
            .collect();
        names.reverse();
        let Some(properties) = xml_child(node, "Properties") else {
            continue;
        };
        let tags = xml_child(properties, "Tags")
            .and_then(|tags| tags.text())
            .unwrap_or_default();
        let has = |wanted: &str| tags.split(',').any(|tag| tag.trim() == wanted);
        let direction = match (has("Input"), has("Output")) {
            (true, false) => Some(IoDirection::Input),
            (false, true) => Some(IoDirection::Output),
            _ => None,
        };
        let needs = xml_child(properties, "Value")
            .into_iter()
            .flat_map(|value| value.children())
            .filter(|n| n.has_tag_name("IOMethod"))
            .filter_map(|n| n.attribute("Name"))
            .map(str::to_owned)
            .collect();
        all.io.insert(
            names.join("."),
            IoDeclaration {
                direction,
                needs,
                fixed: node.has_tag_name("BuiltIn.IOResourceConstant"),
            },
        );
    }
    all
}

/// A loaded M1 tune behind the shared interface.
pub struct M1Tune {
    /// Opened from a package archive: exports are a merge file holding only
    /// the changed tables, as the existing archive workflow requires.
    archive: bool,
    /// An archive's values as the ECU holds them, from address 0.
    memory: Option<Vec<u8>>,
    /// Where each table's values sit in `memory`; see `LoadedTune::places`.
    places: BTreeMap<String, (usize, [usize; 3])>,
    /// Whether those values were read from an ECU, not the archive's own.
    from_ecu: bool,
    /// What M1 Tune handed the ECU when this archive's tune was saved in
    /// it; see `LoadedTune::saved_file`.
    saved_file: Option<(Vec<u8>, Option<u32>)>,
    session: CalibrationSession,
    profile: Option<DisplayProfile>,
    /// What the package declares about each hardware assignment setting.
    io_declared: BTreeMap<String, IoDeclaration>,
    /// What the package declares about each single-value setting.
    settings: BTreeMap<String, SettingDeclaration>,
    /// What the package declares about each table.
    tables: BTreeMap<String, TableDeclaration>,
    /// What the package says each entry is for, by the entry's name.
    help: BTreeMap<String, String>,
    /// The file that says where the live channels are in the ECU.
    live_source: Option<std::sync::Arc<[u8]>>,
    /// The ECU model's hardware, when the package names a known one.
    model: Option<&'static m1_hardware::Model>,
}

/// How one table is presented: by the profile when it is bound to the
/// package there, else as the package declares it, else as stored.
struct View<'a> {
    item: &'a CalibrationItem,
    profile: Option<&'a DisplayProfile>,
    described: Option<Described<'a>>,
    /// The channel the package says each axis follows, named as a live
    /// channel is. Known for a table the profile covers too, where the
    /// axis's own name can be shorter than its channel's (the timing
    /// table's `Engine Load` axis follows `Engine Load Normalised`).
    follows: [Option<String>; 3],
    /// Shown extent per axis; `None` when the stored table is not a full grid.
    extent: Option<[usize; 3]>,
}

/// One axis of a table shown as the package declares it.
struct DescribedAxis {
    /// How its points are shown; `None` for an axis of choices.
    shown: Option<Shown>,
    unit: String,
    /// The channel it follows, named as a live channel is.
    name: String,
}

/// A table outside the profile, shown as the package declares it.
struct Described<'a> {
    declared: &'a TableDeclaration,
    /// How the values are shown, and in what unit.
    body: Shown,
    unit: String,
    axes: [Option<DescribedAxis>; 3],
    /// How many leading points of each axis are in use.
    extent: [usize; 3],
}

/// A number with a set count of decimal places, or to six significant
/// figures when the package gives none. Never "-0".
fn shown_number(value: f64, decimals: Option<usize>) -> String {
    let Some(decimals) = decimals else {
        return tidy_number(value, 0);
    };
    let text = format!("{value:.decimals$}");
    match text.strip_prefix('-') {
        Some(rest) if rest.chars().all(|digit| digit == '0' || digit == '.') => rest.to_owned(),
        _ => text,
    }
}

/// A table as the package declares it, when everything declared lines up
/// with what the tune stores and its values are in a unit that is certain.
fn describe<'a>(
    declared: &'a TableDeclaration,
    item: &'a CalibrationItem,
) -> Option<Described<'a>> {
    if declared.body.kind != "f32"
        || item.native_type() != "f32"
        || item.unit() != declared.body.unit
    {
        return None;
    }
    let (body, unit) = shown_as(&declared.body.unit, declared.body.display_unit.as_deref())?;
    let mut axes = [None, None, None];
    let mut extent = [1; 3];
    for (index, name) in ["X", "Y", "Z"].into_iter().enumerate() {
        let stored = item
            .axes()
            .iter()
            .find(|axis| axis.name() == name)
            .filter(|axis| !axis.cells().is_empty());
        let (axis, input, points) = match (stored, &declared.axes[index]) {
            (None, None) => continue,
            (Some(axis), Some((input, points))) => (axis, input, points),
            // Declared one way and stored another.
            _ => return None,
        };
        if axis.native_type() != points.kind || axis.unit() != points.unit {
            return None;
        }
        let mut cells: Vec<_> = axis.cells().iter().collect();
        cells.sort_by_key(|cell| cell.coordinates()[index]);
        let (shown, unit) = match points.kind.as_str() {
            "f32" => {
                // The points in use are the leading ones that keep
                // rising. MoTeC's own table header (`ecu/table.h` in
                // the M1 Build SDK) says so: the ECU stops reading an
                // axis at the first point that does not rise, "so this
                // can be used to mark unused sites". Where the spare
                // ones are parked is seen in real tunes, not written
                // there: the lowest value the axis allows, or "-inf"
                // when it has no lower limit.
                let values: Vec<f32> = cells
                    .iter()
                    .map(|cell| match cell.original_text().trim() {
                        "-inf" => Some(f32::NEG_INFINITY),
                        text => crate::number::parse(text),
                    })
                    .collect::<Option<_>>()?;
                let used = values
                    .windows(2)
                    .position(|pair| pair[1] <= pair[0])
                    .map_or(values.len(), |last| last + 1);
                if values[..used].iter().any(|value| !value.is_finite()) {
                    return None;
                }
                extent[index] = used;
                // An axis in a unit that is not understood is still an
                // axis: it is shown as stored.
                let (shown, unit) = shown_as(&points.unit, points.display_unit.as_deref())
                    .unwrap_or((Shown::AS_STORED, points.unit.clone()));
                (Some(shown), unit)
            }
            "enum" => {
                extent[index] = cells.len();
                (None, String::new())
            }
            _ => return None,
        };
        axes[index] = Some(DescribedAxis {
            shown,
            unit,
            name: live::channel_name(input),
        });
    }
    Some(Described {
        declared,
        body,
        unit,
        axes,
        extent,
    })
}

impl Described<'_> {
    fn value_label(&self, stored: &str) -> String {
        match crate::number::parse(stored.trim()) {
            Some(value) => shown_number(
                self.body.shown(f64::from(value)),
                self.declared.body.decimals,
            ),
            None => stored.trim().to_owned(),
        }
    }

    fn axis_label(&self, index: usize, stored: &str) -> String {
        let shown = self.axes[index].as_ref().and_then(|axis| axis.shown);
        let Some(value) = crate::number::parse(stored.trim()).map(f64::from) else {
            return stored.trim().to_owned();
        };
        match shown {
            Some(shown) => tidy_number(shown.shown(value), 0),
            // A choice is stored as its number; the package has its name.
            None => self.declared.axes[index]
                .iter()
                .flat_map(|(_, points)| &points.choices)
                .find(|(number, _)| *number as f64 == value)
                .map_or_else(|| tidy_number(value, 0), |(_, name)| name.clone()),
        }
    }

    /// The allowed range as shown.
    fn range(&self) -> Option<String> {
        let shown = |limit: f64| tidy_number(self.body.shown(limit), 0);
        let (low, high) = (self.declared.body.minimum, self.declared.body.maximum);
        // A unit shown the other way up swaps the ends.
        let (low, high) = if self.body.factor < 0.0 {
            (high, low)
        } else {
            (low, high)
        };
        Some(match (low, high) {
            (Some(low), Some(high)) => format!("{} to {} {}", shown(low), shown(high), self.unit),
            (Some(low), None) => format!("{} {} or more", shown(low), self.unit),
            (None, Some(high)) => format!("{} {} or less", shown(high), self.unit),
            (None, None) => return None,
        })
    }

    /// The stored text for a typed value, kept inside the declared range.
    fn stored_input(&self, input: &str) -> EcuResult<String> {
        let shown: f64 = input
            .trim()
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())
            .ok_or_else(|| EcuError::invalid("Enter a number."))?;
        let exact = self.body.stored(shown);
        let stored = exact as f32;
        if !stored.is_finite() || (stored == 0.0 && exact != 0.0) {
            return Err(EcuError::invalid(
                "That number is outside what the ECU can store.",
            ));
        }
        // The limits are compared as stored, so a limit itself is allowed.
        let body = &self.declared.body;
        let outside = body.minimum.is_some_and(|low| stored < low as f32)
            || body.maximum.is_some_and(|high| stored > high as f32);
        if outside {
            return Err(EcuError::invalid(format!(
                "The ECU allows {} here.",
                self.range().unwrap_or_default()
            )));
        }
        Ok(crate::number::canonical(stored))
    }
}

fn split_name(name: &str) -> (Vec<String>, String) {
    let mut parts: Vec<String> = name.split('.').map(str::to_owned).collect();
    let last = parts.pop().unwrap_or_default();
    (parts, last)
}

fn axis_cells<'a>(item: &'a CalibrationItem, name: &str) -> &'a [CalibrationCell] {
    item.axes()
        .iter()
        .find(|axis| axis.name() == name)
        .map_or(&[], |axis| axis.cells())
}

fn native(cell: &CalibrationCell) -> Option<NativeValue> {
    (cell.native_type() == "f32")
        .then(|| cell.original_text().trim().parse::<f32>().ok())
        .flatten()
        .map(|value| NativeValue::F32Bits(value.to_bits()))
}

impl M1Tune {
    fn document(&self) -> &CalibrationDocument {
        self.session.document()
    }

    fn tables_iter(&self) -> impl Iterator<Item = &CalibrationItem> {
        self.document()
            .items()
            .iter()
            .filter(|item| item.kind() == CalibrationItemKind::Table)
    }

    fn view(&self, id: &TableId) -> EcuResult<View<'_>> {
        let item = self
            .tables_iter()
            .find(|item| item.id() == id.as_str())
            .ok_or_else(|| EcuError::invalid(format!("This tune has no table \"{id}\".")))?;
        Ok(self.view_of(item))
    }

    /// How the package declares a table. Only with the package this tune
    /// was checked against.
    fn described<'a>(&'a self, item: &'a CalibrationItem) -> Option<Described<'a>> {
        self.profile.as_ref()?;
        describe(self.tables.get(item.name())?, item)
    }

    fn view_of<'a>(&'a self, item: &'a CalibrationItem) -> View<'a> {
        let profile = self
            .profile
            .as_ref()
            .filter(|profile| profile.supports_item(item));
        let stored = ["X", "Y", "Z"].map(|name| axis_cells(item, name).len().max(1));
        let active = profile
            .and_then(|profile| profile.active_shape(self.document(), item.id()))
            .and_then(|shape| {
                let mut extent = stored;
                for (index, axis) in shape.axes.iter().enumerate() {
                    if let Some(axis) = axis {
                        // Active sites are the leading stored sites.
                        let leading = axis.sites.iter().copied().eq(0..axis.sites.len() as u32);
                        if !leading || axis.sites.is_empty() {
                            return None;
                        }
                        extent[index] = axis.sites.len();
                    }
                }
                Some(extent)
            });
        // A profile without a usable active shape is not trusted for editing.
        let profile = profile.filter(|_| active.is_some());
        let described = match profile {
            Some(_) => None,
            None => self.described(item),
        };
        // Every site inside the shown extent must have exactly one stored cell.
        let extent = active
            .or_else(|| described.as_ref().map(|described| described.extent))
            .unwrap_or(stored);
        let expected = extent
            .iter()
            .try_fold(1usize, |total, extent| total.checked_mul(*extent));
        let inside: std::collections::BTreeSet<_> = item
            .cells()
            .iter()
            .map(CalibrationCell::coordinates)
            .filter(|site| {
                site.iter()
                    .zip(extent)
                    .all(|(index, extent)| (*index as usize) < extent)
            })
            .collect();
        let complete = expected.is_some_and(|total| total > 0 && total == inside.len());
        let follows = match self.tables.get(item.name()) {
            Some(declared) => [0, 1, 2].map(|index| {
                declared.axes[index]
                    .as_ref()
                    .map(|(input, _)| live::channel_name(input))
            }),
            None => [None, None, None],
        };
        View {
            item,
            profile,
            follows,
            described: described.filter(|_| complete),
            extent: complete.then_some(extent),
        }
    }

    fn summary(&self, view: &View<'_>) -> TableSummary {
        let (group, name) = split_name(view.item.name());
        let first = view.item.cells().first();
        let unit = match (view.profile, &view.described, first) {
            (Some(profile), _, Some(cell)) => profile.display_unit(cell).to_owned(),
            (None, Some(described), _) => described.unit.clone(),
            _ => view.item.unit().to_owned(),
        };
        let edit = match (&self.profile, view.profile, &view.described) {
            (_, Some(_), _) | (_, None, Some(_)) => EditPolicy::Editable,
            (None, None, None) => EditPolicy::ReadOnly {
                reason: NO_PACKAGE.into(),
            },
            (Some(_), None, None) => EditPolicy::ReadOnly {
                reason: NOT_DESCRIBED.into(),
            },
        };
        TableSummary {
            id: TableId::new(view.item.id()),
            name,
            group,
            unit,
            edit,
            single: false,
        }
    }

    /// A table value as it is shown.
    fn label(view: &View<'_>, cell: &CalibrationCell, text: &str) -> String {
        match (view.profile, &view.described) {
            (Some(profile), _) => profile.table_label(cell, text),
            (None, Some(described)) => described.value_label(text),
            (None, None) if cell.native_type() == "f32" => compact_native_number(text),
            (None, None) => text.trim().to_owned(),
        }
    }

    /// What sending these staged values would write, and what the ECU
    /// would hold after. Nothing is sent.
    fn send_change(&self, drafts: &[TableDraft], holds: Option<&[u8]>) -> EcuResult<super::Change> {
        let own = self
            .memory
            .as_ref()
            .ok_or_else(|| EcuError::not_supported("Open the tune archive to write to the ECU."))?;
        // What the ECU holds now: the tune's own values, or those with
        // what has been sent since laid over them.
        let held = match holds {
            Some(holds) if holds.len() == own.len() => holds,
            Some(_) => {
                return Err(EcuError::invalid(
                    "What the ECU was last sent does not fit this tune. Nothing was written.",
                ));
            }
            None => own.as_slice(),
        };
        let mut words = Vec::new();
        for draft in drafts {
            if !self.can_send(&draft.table) {
                return Err(EcuError::not_supported(
                    "Only the fuel table can be written to the ECU so far. Nothing was written.",
                ));
            }
            let view = self.view(&draft.table)?;
            let (first, sizes) = self.places[SENT];
            for (site, value) in &draft.changes {
                let cell = Self::body_cell(&view, *site)?;
                let stored: f32 = Self::stored_input(&view, cell, value)?
                    .parse()
                    .map_err(|_| EcuError::invalid("That value cannot be stored."))?;
                let [x, y, z] = site.map(|index| index as usize);
                if x >= sizes[0] || y >= sizes[1] || z >= sizes[2] {
                    return Err(EcuError::invalid("That cell is outside the table."));
                }
                let offset = first + 4 * (x + sizes[0] * (y + sizes[1] * z));
                let now: [u8; 4] = held
                    .get(offset..offset + 4)
                    .and_then(|four| four.try_into().ok())
                    .ok_or_else(|| EcuError::invalid("That cell is outside the tune."))?;
                if now != stored.to_be_bytes() {
                    words.push((offset as u32, now, stored.to_be_bytes()));
                }
            }
        }
        if words.is_empty() {
            return Err(EcuError::invalid(
                "Nothing staged in the fuel table differs from what the ECU holds.",
            ));
        }
        let mut bytes = held.to_vec();
        for (offset, _, value) in &words {
            bytes[*offset as usize..][..4].copy_from_slice(value);
        }
        let then = super::Fetched {
            input: FROM_ECU,
            ending: FROM_ECU_ENDING,
            bytes,
            remark: format!(
                "Wrote {} of the fuel table to the running ECU and read each back. They are not saved in the ECU: switching the ignition off puts the old ones back, and disconnecting most likely does too. To keep them, press \"Save in the ECU…\", or save a tune file and load it with M1 Tune.",
                match words.len() {
                    1 => "one value".to_owned(),
                    many => format!("{many} values"),
                }
            ),
            earlier: Some(held.to_vec()),
            differing: words.len(),
        };
        Ok(super::Change {
            places: words,
            then,
        })
    }

    /// What putting the fuel table back as `earlier` has it would write.
    /// Nothing is sent.
    fn put_back_change(&self, earlier: &[u8], holds: Option<&[u8]>) -> EcuResult<super::Change> {
        let own = self
            .memory
            .as_ref()
            .ok_or_else(|| EcuError::not_supported("Open the tune archive to write to the ECU."))?;
        // What the ECU holds now: the tune's own values, or those with
        // what has been sent since laid over them.
        let held = match holds {
            Some(holds) if holds.len() == own.len() => holds,
            Some(_) => {
                return Err(EcuError::invalid(
                    "What the ECU was last sent does not fit this tune. Nothing was written.",
                ));
            }
            None => own.as_slice(),
        };
        let (first, sizes) = *self
            .places
            .get(SENT)
            .ok_or_else(|| EcuError::not_supported("This tune's fuel table was not found."))?;
        let end = first + 4 * sizes.iter().product::<usize>();
        if earlier.len() != held.len() || end > held.len() {
            return Err(EcuError::invalid(
                "What was kept from before does not fit this tune. Nothing was written.",
            ));
        }
        // Only ever the fuel table's own values.
        let words: Vec<_> = (first..end)
            .step_by(4)
            .filter(|offset| held[*offset..offset + 4] != earlier[*offset..offset + 4])
            .map(|offset| {
                let four = |bytes: &[u8]| -> [u8; 4] {
                    bytes[offset..offset + 4].try_into().expect("four bytes")
                };
                (offset as u32, four(held), four(earlier))
            })
            .collect();
        if words.is_empty() {
            return Err(EcuError::invalid(
                "The fuel table is already as it was before.",
            ));
        }
        let mut bytes = held.to_vec();
        bytes[first..end].copy_from_slice(&earlier[first..end]);
        let then = super::Fetched {
            input: FROM_ECU,
            ending: FROM_ECU_ENDING,
            bytes,
            remark: format!(
                "Put {} of the fuel table back as the ECU had {} before, and read each back.",
                match words.len() {
                    1 => "one value".to_owned(),
                    many => format!("{many} values"),
                },
                if words.len() == 1 { "it" } else { "them" }
            ),
            earlier: None,
            differing: words.len(),
        };
        Ok(super::Change {
            places: words,
            then,
        })
    }

    fn body_cell<'a>(view: &View<'a>, site: Site) -> EcuResult<&'a CalibrationCell> {
        let extent = view.extent.unwrap_or([0; 3]);
        let inside = site
            .iter()
            .zip(extent)
            .all(|(index, extent)| usize::try_from(*index).is_ok_and(|index| index < extent));
        inside
            .then(|| {
                view.item
                    .cells()
                    .iter()
                    .find(|cell| cell.coordinates().map(u64::from) == site)
            })
            .flatten()
            .ok_or_else(|| EcuError::invalid("That cell is outside the table."))
    }

    /// The stored text for a proposed display value, validated by the package.
    fn stored_input(view: &View<'_>, cell: &CalibrationCell, input: &str) -> EcuResult<String> {
        if let Some(described) = view.described.as_ref().filter(|_| cell.is_editable()) {
            return described.stored_input(input);
        }
        let profile = view
            .profile
            .filter(|_| cell.is_editable())
            .ok_or_else(|| EcuError::unavailable("This table is view only."))?;
        profile
            .native_input(cell, input)
            .map_err(|error| EcuError::invalid(error.to_string()))
    }
}

const WHOLE_NUMBER: &str = "Open the full tune file (.m1cfg) to change a whole-number setting; it cannot be changed from an archive.";
const NO_CHOICES: &str =
    "Load the matching package to change this. The choices it takes are listed there.";

/// One single-value setting and how it is shown.
struct Setting<'a> {
    item: &'a CalibrationItem,
    cell: &'a CalibrationCell,
    declared: Option<&'a SettingDeclaration>,
    /// Shown value = stored value x this.
    factor: f64,
    unit: String,
    /// Whether a whole-number setting can be written to this kind of file.
    whole_ok: bool,
}

impl Setting<'_> {
    fn number(&self) -> bool {
        self.cell.native_type() == "f32"
    }

    /// A whole number: a count, such as cylinders or teeth.
    fn whole(&self) -> bool {
        matches!(self.cell.native_type(), "s32" | "u32")
    }

    /// The whole number a stored text holds: decimal, or 0x and hex.
    fn whole_value(stored: &str) -> Option<i64> {
        let stored = stored.trim();
        match stored
            .strip_prefix("0x")
            .or_else(|| stored.strip_prefix("0X"))
        {
            Some(hex) => i64::from_str_radix(hex, 16).ok(),
            None => stored.parse().ok(),
        }
    }

    fn decimals(&self) -> usize {
        self.declared
            .and_then(|declared| declared.decimals)
            .unwrap_or(0)
    }

    fn choices(&self) -> &[String] {
        self.declared.map_or(&[], |declared| &declared.choices)
    }

    /// The stored text as it is shown.
    fn label(&self, stored: &str) -> String {
        if self.whole() {
            return Self::whole_value(stored)
                .map_or_else(|| stored.trim().to_owned(), |value| value.to_string());
        }
        if !self.number() {
            return stored.trim().to_owned();
        }
        match stored.trim().parse::<f32>() {
            Ok(value) => tidy_number(f64::from(value) * self.factor, self.decimals()),
            Err(_) => stored.trim().to_owned(),
        }
    }

    fn edit(&self) -> EditPolicy {
        let reason = if self.number() {
            if self.cell.is_editable() {
                return EditPolicy::Editable;
            }
            NOT_DESCRIBED
        } else if self.whole() {
            if self.whole_ok && Self::whole_value(self.cell.original_text()).is_some() {
                return EditPolicy::Editable;
            }
            WHOLE_NUMBER
        } else if self.cell.native_type() != "enum" {
            NOT_DESCRIBED
        } else if self.choices().is_empty() {
            NO_CHOICES
        } else {
            return EditPolicy::Editable;
        };
        EditPolicy::ReadOnly {
            reason: reason.into(),
        }
    }

    fn summary(&self) -> TableSummary {
        let (group, name) = split_name(self.item.name());
        TableSummary {
            id: TableId::new(self.item.id()),
            name,
            group,
            unit: self.unit.clone(),
            edit: self.edit(),
            single: true,
        }
    }

    fn range(&self) -> Option<String> {
        let declared = self.declared.filter(|_| self.number() || self.whole())?;
        let shown = |limit: f64| tidy_number(limit * self.factor, 0);
        Some(match (declared.minimum, declared.maximum) {
            (Some(low), Some(high)) => format!("{} to {} {}", shown(low), shown(high), self.unit),
            (Some(low), None) => format!("{} {} or more", shown(low), self.unit),
            (None, Some(high)) => format!("{} {} or less", shown(high), self.unit),
            (None, None) => return None,
        })
    }

    /// The stored text for a typed or chosen value.
    fn stored_input(&self, input: &str) -> EcuResult<String> {
        if let EditPolicy::ReadOnly { reason } = self.edit() {
            return Err(EcuError::unavailable(reason));
        }
        let input = input.trim();
        if self.whole() {
            let signed = self.cell.native_type() == "s32";
            let value: i64 = input
                .parse()
                .map_err(|_| EcuError::invalid("Enter a whole number."))?;
            let (least, most) = if signed {
                (i64::from(i32::MIN), i64::from(i32::MAX))
            } else {
                (0, i64::from(u32::MAX))
            };
            if value < least || value > most {
                return Err(EcuError::invalid(
                    "That number is outside what the ECU can store.",
                ));
            }
            let outside = self.declared.is_some_and(|declared| {
                declared.minimum.is_some_and(|low| (value as f64) < low)
                    || declared.maximum.is_some_and(|high| value as f64 > high)
            });
            if outside {
                return Err(EcuError::invalid(format!(
                    "The ECU allows {} here.",
                    self.range().unwrap_or_default()
                )));
            }
            // As a tune file writes it: decimal when signed, otherwise 0x
            // and capital hex in whole bytes.
            return Ok(if signed {
                value.to_string()
            } else {
                let hex = format!("{value:X}");
                format!("0x{}{hex}", if hex.len() % 2 == 1 { "0" } else { "" })
            });
        }
        if !self.number() {
            return self
                .choices()
                .iter()
                .find(|choice| choice.eq_ignore_ascii_case(input))
                .filter(|choice| crate::plain_enum_label(choice))
                .cloned()
                .ok_or_else(|| EcuError::invalid("That is not one of this setting's choices."));
        }
        let shown: f64 = input
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())
            .ok_or_else(|| EcuError::invalid("Enter a number."))?;
        let stored = (shown / self.factor) as f32;
        if !stored.is_finite() || (stored == 0.0 && shown != 0.0) {
            return Err(EcuError::invalid(
                "That number is outside what the ECU can store.",
            ));
        }
        // The limits are compared as stored, so a limit itself is allowed.
        let outside = self.declared.is_some_and(|declared| {
            declared.minimum.is_some_and(|low| stored < low as f32)
                || declared.maximum.is_some_and(|high| stored > high as f32)
        });
        if outside {
            return Err(EcuError::invalid(format!(
                "The ECU allows {} here.",
                self.range().unwrap_or_default()
            )));
        }
        Ok(crate::number::canonical(stored))
    }
}

impl M1Tune {
    /// Single-value settings, leaving out the hardware assignments that the
    /// input and output list shows.
    fn settings_iter(&self) -> impl Iterator<Item = Setting<'_>> {
        self.document().items().iter().filter_map(|item| {
            let [cell] = item.cells() else {
                return None;
            };
            if item.kind() != CalibrationItemKind::Parameter || item.name().contains("Resource") {
                return None;
            }
            let declared = self.settings.get(item.name());
            let stored = cell.unit();
            let display = declared
                .and_then(|declared| declared.display_unit.as_deref())
                .and_then(|display| Some((display_factor(stored, display)?, display)));
            let (factor, unit) = display.unwrap_or((1.0, stored));
            Some(Setting {
                item,
                cell,
                declared,
                factor,
                unit: unit.to_owned(),
                whole_ok: !self.archive,
            })
        })
    }

    fn setting(&self, id: &TableId) -> Option<Setting<'_>> {
        self.settings_iter()
            .find(|setting| setting.item.id() == id.as_str())
    }

    /// The hardware assignment setting with this identity.
    fn io_item(&self, function: &str) -> Option<&CalibrationItem> {
        self.document().items().iter().find(|item| {
            item.id() == function
                && item.kind() == CalibrationItemKind::Parameter
                && item.name().contains("Resource")
                && matches!(item.cells(), [cell] if cell.native_type() == "enum")
        })
    }

    /// The whole table, with the draft merged in, in M1 Tune's "M1,v2" CSV:
    /// engine speed across, manifold pressure down from the highest, values
    /// in percent, every number in 17-digit scientific form, ended by a NUL.
    fn table_csv(&self, drafts: &[TableDraft]) -> EcuResult<ExportOutput> {
        let [draft] = drafts else {
            return Err(EcuError::invalid("A table CSV holds exactly one table."));
        };
        let view = self.view(&draft.table)?;
        if view.item.name() != CSV_TABLE {
            return Err(EcuError::not_supported(format!(
                "The M1 Tune table CSV is only known for {CSV_TABLE} so far."
            )));
        }
        let (Some(profile), Some(extent)) = (view.profile, view.extent) else {
            return Err(EcuError::unavailable(
                "The table CSV needs the package that describes this tune.",
            ));
        };
        if extent[2] != 1 {
            return Err(EcuError::not_supported(
                "The M1 Tune table CSV holds one layer, and this table has several.",
            ));
        }
        let scientific = |value: Option<f64>| {
            value
                .ok_or_else(|| EcuError::invalid("A table value is not a number."))
                .and_then(|value| {
                    crate::motec_capture::legacy_scientific_text(value)
                        .map_err(|error| EcuError::invalid(error.to_string()))
                })
                .map(|text| format!("\"{text}\""))
        };
        // Exact axis positions, not their rounded labels.
        let axis = |name: &str, dimension: usize| -> EcuResult<Vec<(u64, f64)>> {
            axis_cells(view.item, name)
                .iter()
                .filter(|cell| (cell.coordinates()[dimension] as usize) < extent[dimension])
                .map(|cell| {
                    profile
                        .axis_numeric_value(cell, cell.original_text())
                        .map(|value| (u64::from(cell.coordinates()[dimension]), value))
                        .ok_or_else(|| EcuError::invalid("A table axis is not a number."))
                })
                .collect()
        };
        let (mut across, mut down) = (axis("X", 0)?, axis("Y", 1)?);
        across.sort_by(|a, b| a.1.total_cmp(&b.1));
        down.sort_by(|a, b| b.1.total_cmp(&a.1));
        for site in draft.changes.keys() {
            Self::body_cell(&view, *site)?;
        }
        let mut changed_cells = 0;
        let mut records = vec![
            "M1,v2".to_owned(),
            "Body,%".to_owned(),
            "Cols,rpm,Eng Speed".to_owned(),
            "Rows,kPa,Inlet Man Pres".to_owned(),
        ];
        let mut heading = vec![String::new()];
        for (_, value) in &across {
            heading.push(scientific(Some(*value))?);
        }
        records.push(heading.join(","));
        for (y, _) in &down {
            let load = down
                .iter()
                .find(|(index, _)| index == y)
                .map(|(_, load)| *load);
            let mut row = vec![scientific(load)?];
            for (x, _) in &across {
                let site = [*x, *y, 0];
                let cell = Self::body_cell(&view, site)?;
                let stored = match draft.changes.get(&site) {
                    Some(value) => {
                        let stored = Self::stored_input(&view, cell, value)?;
                        let changed = stored.trim().parse::<f32>().ok().map(f32::to_bits)
                            != cell
                                .original_text()
                                .trim()
                                .parse::<f32>()
                                .ok()
                                .map(f32::to_bits);
                        changed_cells += usize::from(changed);
                        stored
                    }
                    None => cell.original_text().to_owned(),
                };
                row.push(scientific(profile.display_numeric_value(cell, &stored))?);
            }
            records.push(row.join(","));
        }
        let mut bytes = records.join("\r\n").into_bytes();
        bytes.push(0);
        Ok(ExportOutput {
            format: TABLE_CSV.key,
            bytes,
            changed_cells,
        })
    }
}

impl TuneDocument for M1Tune {
    fn identity(&self) -> DocumentIdentity {
        let profile = match &self.profile {
            Some(profile) => match live::version_of(profile.firmware_id()) {
                Some(version) => format!("{} {version}", profile.project_name()),
                None => format!(
                    "{}, firmware {}",
                    profile.project_name(),
                    profile.firmware_id()
                ),
            },
            None => "M1 tune without its package".into(),
        };
        DocumentIdentity {
            adapter: ID,
            brand: "MoTeC M1".into(),
            profile,
            source_sha256: self.document().source_hash().into(),
        }
    }

    fn capabilities(&self) -> Capabilities {
        let edit = if self.profile.is_some() {
            Availability::Available
        } else {
            Availability::unavailable(NO_PACKAGE)
        };
        Capabilities::files_only(
            edit.clone(),
            Availability::unavailable(
                "Corrections from a log have not been moved into this plugin yet.",
            ),
            edit,
        )
    }

    fn tables(&self) -> Vec<TableSummary> {
        self.tables_iter()
            .map(|item| self.summary(&self.view_of(item)))
            .chain(self.settings_iter().map(|setting| setting.summary()))
            .collect()
    }

    fn choices(&self, id: &TableId) -> Vec<String> {
        self.setting(id)
            .filter(|setting| !setting.number() && setting.edit().is_editable())
            .map(|setting| setting.choices().to_vec())
            .unwrap_or_default()
    }

    fn table(&self, id: &TableId) -> EcuResult<Table> {
        if let Some(setting) = self.setting(id) {
            let summary = setting.summary();
            let mut notes = vec![("stored_name".to_owned(), setting.item.name().to_owned())];
            if let Some(range) = setting.range() {
                notes.push(("range".to_owned(), range));
            }
            if let Some(help) = help_for(&self.help, setting.item.name()) {
                notes.push(("help".to_owned(), help.to_owned()));
            }
            let table = Table {
                cells: vec![Cell {
                    site: [0; 3],
                    text: setting.label(setting.cell.original_text()),
                    native: native(setting.cell),
                    editable: summary.edit.is_editable(),
                }],
                summary,
                axes: Vec::new(),
                notes,
            };
            table.validate()?;
            return Ok(table);
        }
        let view = self.view(id)?;
        let extent = view.extent.ok_or_else(|| {
            EcuError::unavailable(
                "This table is not stored as a complete grid and cannot be shown yet.",
            )
        })?;
        let mut axes = Vec::new();
        for (index, (role, name)) in [(AxisRole::X, "X"), (AxisRole::Y, "Y"), (AxisRole::Z, "Z")]
            .into_iter()
            .enumerate()
        {
            let cells = axis_cells(view.item, name);
            if cells.is_empty() {
                continue;
            }
            let mut ordered: Vec<_> = cells.iter().collect();
            ordered.sort_by_key(|cell| cell.coordinates()[index]);
            let labels = ordered
                .iter()
                .take(extent[index])
                .map(|cell| match (view.profile, &view.described, index) {
                    (Some(profile), _, 2) => profile
                        .slice_label(view.item, cell.coordinates()[index])
                        .unwrap_or_else(|| Self::label(&view, cell, cell.original_text())),
                    (None, Some(described), _) => described.axis_label(index, cell.original_text()),
                    _ => Self::label(&view, cell, cell.original_text()),
                })
                .collect();
            let declared = view
                .described
                .as_ref()
                .and_then(|described| described.axes[index].as_ref());
            let unit = match (view.profile, declared, ordered.first()) {
                (Some(profile), _, Some(cell)) => profile.display_unit(cell).to_owned(),
                (None, Some(axis), _) => axis.unit.clone(),
                (None, None, Some(cell)) => cell.unit().to_owned(),
                _ => String::new(),
            };
            axes.push(Axis {
                role,
                name: match declared {
                    Some(axis) => axis.name.clone(),
                    None => view
                        .profile
                        .and_then(|profile| profile.axis_name(view.item, name))
                        .unwrap_or(name)
                        .to_owned(),
                },
                unit,
                labels,
                // The package names the channel a described axis follows,
                // so a log or the live connection is matched by name.
                channel: match declared {
                    Some(axis) => axis.shown.is_some().then(|| axis.name.clone()),
                    None => view.follows[index].clone(),
                },
            });
        }
        let cells = view
            .item
            .cells()
            .iter()
            .filter(|cell| {
                cell.coordinates()
                    .iter()
                    .zip(extent)
                    .all(|(index, extent)| (*index as usize) < extent)
            })
            .map(|cell| Cell {
                site: cell.coordinates().map(u64::from),
                text: Self::label(&view, cell, cell.original_text()),
                native: native(cell),
                editable: (view.profile.is_some() || view.described.is_some())
                    && cell.is_editable(),
            })
            .collect();
        let stored = ["X", "Y", "Z"].map(|name| axis_cells(view.item, name).len().max(1));
        let mut notes = vec![("stored_name".to_owned(), view.item.name().to_owned())];
        if stored != extent {
            notes.push((
                "stored_size".into(),
                format!("{} x {} x {}", stored[0], stored[1], stored[2]),
            ));
        }
        if let Some(range) = view.described.as_ref().and_then(Described::range) {
            notes.push(("range".to_owned(), range));
        }
        if let Some(help) = help_for(&self.help, view.item.name()) {
            notes.push(("help".to_owned(), help.to_owned()));
        }
        let table = Table {
            summary: self.summary(&view),
            axes,
            cells,
            notes,
        };
        table.validate()?;
        Ok(table)
    }

    fn normalize(&self, id: &TableId, site: Site, input: &str) -> EcuResult<String> {
        if let Some(setting) = self.setting(id) {
            if site != [0; 3] {
                return Err(EcuError::invalid("That cell is outside the table."));
            }
            let stored = setting.stored_input(input)?;
            if setting.number() {
                self.session
                    .preview_many(&[(setting.cell.id(), &stored)])
                    .map_err(|error| EcuError::invalid(error.to_string()))?;
            }
            return Ok(setting.label(&stored));
        }
        let view = self.view(id)?;
        let cell = Self::body_cell(&view, site)?;
        let stored = Self::stored_input(&view, cell, input)?;
        self.session
            .preview_many(&[(cell.id(), &stored)])
            .map_err(|error| EcuError::invalid(error.to_string()))?;
        Ok(Self::label(&view, cell, &stored))
    }

    fn export_formats(&self) -> Vec<ExportFormat> {
        vec![FORMAT, TABLE_CSV]
    }

    fn live_rates(&self) -> Vec<f64> {
        if self.live_source.is_some() {
            live::RATES.to_vec()
        } else {
            Vec::new()
        }
    }

    fn live_connect(
        &self,
        options: &super::live::LiveOptions,
        notes: &mut Vec<String>,
    ) -> EcuResult<Box<dyn super::live::LiveLink>> {
        let catalog = live::catalog(self.live_source.as_deref())?;
        live::connect(&catalog, options, notes)
    }

    fn recording_reader(&self) -> Option<super::RecordingReader> {
        let source = self.live_source.clone()?;
        Some(super::RecordingReader {
            endings: vec!["pcapng"],
            read: Box::new(move |input, name| {
                let catalog = live::catalog(Some(&source))?;
                let found = recording::read(&recording::Layout::of(&catalog), input, name)?;
                let mut remark = found.remark;
                if !catalog.identity().reviewed {
                    remark = format!("{} {remark}", live::not_reviewed(&catalog));
                }
                Ok(super::Recording {
                    capture: found.capture,
                    remark,
                    warning: found.doubt,
                })
            }),
        })
    }

    fn can_fetch(&self) -> bool {
        self.memory.is_some() && self.live_source.is_some()
    }

    fn can_send(&self, table: &TableId) -> bool {
        self.memory.is_some()
            && self.live_source.is_some()
            && self
                .view(table)
                .is_ok_and(|view| view.item.name() == SENT && self.places.contains_key(SENT))
    }

    fn live_look(&self) -> EcuResult<(u32, usize)> {
        let (first, sizes) = *self
            .places
            .get(SENT)
            .filter(|_| self.memory.is_some())
            .ok_or_else(|| EcuError::not_supported("Open the tune archive to read the ECU."))?;
        Ok((first as u32, 4 * sizes.iter().product::<usize>()))
    }

    fn live_seen(&self, seen: &[u8]) -> EcuResult<super::Fetched> {
        let (first, length) = self.live_look()?;
        let held = self.memory.as_ref().expect("checked by live_look");
        let first = first as usize;
        if seen.len() != length || first + length > held.len() {
            return Err(EcuError::invalid(
                "What was read does not fit this tune's fuel table.",
            ));
        }
        let differing = seen
            .as_chunks::<4>()
            .0
            .iter()
            .zip(held[first..first + length].as_chunks::<4>().0)
            .filter(|(ecu, open)| ecu != open)
            .count();
        let mut bytes = held.clone();
        bytes[first..first + length].copy_from_slice(seen);
        Ok(super::Fetched {
            input: FROM_ECU,
            ending: FROM_ECU_ENDING,
            bytes,
            remark: match differing {
                0 => "Read the fuel table from the ECU: it holds what is open here.".to_owned(),
                1 => "Read the fuel table from the ECU: one value was not what was open here. If you had sent it, the ECU has gone back to what it has saved.".to_owned(),
                many => format!(
                    "Read the fuel table from the ECU: {many} values were not what was open here. If you had sent them, the ECU has gone back to what it has saved."
                ),
            },
            earlier: None,
            differing,
        })
    }

    fn live_change(
        &self,
        drafts: &[TableDraft],
        earlier: Option<&[u8]>,
        holds: Option<&[u8]>,
    ) -> EcuResult<super::Change> {
        match earlier {
            Some(earlier) => self.put_back_change(earlier, holds),
            None => self.send_change(drafts, holds),
        }
    }

    fn live_keep(&self) -> EcuResult<super::Keep> {
        // The ECU's own file is read from it at the save; an archive M1
        // Tune exported holds one too, kept for an ECU that will not
        // give its own.
        Ok(super::Keep {
            file: self.saved_file.as_ref().map(|(file, _)| file.clone()),
            serial: self.saved_file.as_ref().and_then(|(_, serial)| *serial),
        })
    }

    fn live_send(
        &self,
        address: &str,
        drafts: &[TableDraft],
        notes: &mut Vec<String>,
    ) -> EcuResult<super::Fetched> {
        let change = self.send_change(drafts, None)?;
        let catalog = live::catalog(self.live_source.as_deref())?;
        live::send(&catalog, address, &change.places, notes)?;
        Ok(change.then)
    }

    fn live_put_back(
        &self,
        address: &str,
        earlier: &[u8],
        notes: &mut Vec<String>,
    ) -> EcuResult<super::Fetched> {
        let change = self.put_back_change(earlier, None)?;
        let catalog = live::catalog(self.live_source.as_deref())?;
        live::send(&catalog, address, &change.places, notes)?;
        Ok(change.then)
    }

    fn live_fetch(&self, address: &str, notes: &mut Vec<String>) -> EcuResult<super::Fetched> {
        let Some(held) = &self.memory else {
            return Err(EcuError::not_supported(
                "Reading a tune from the ECU needs a package archive open, to say what each value is. Export one from M1 Tune and open it.",
            ));
        };
        let catalog = live::catalog(self.live_source.as_deref())?;
        let (bytes, withheld, says) = live::fetch(&catalog, address, held.len(), notes)?;
        let against = if self.from_ecu {
            "what was read before"
        } else {
            "the file"
        };
        Ok(fetched(held, bytes, &withheld, &says, against))
    }

    fn live_find(&self, wait: std::time::Duration) -> Vec<(String, String)> {
        on_the_cable(wait)
    }

    fn live_pretend(&self) -> EcuResult<(String, Box<dyn Send>)> {
        let catalog = live::catalog(self.live_source.as_deref())?;
        let ecu = live::pretend(&catalog, self.memory.clone())?;
        Ok((ecu.address.to_string(), Box::new(ecu)))
    }

    fn io(&self) -> Option<IoMap> {
        let pins: Vec<IoPin> = self
            .model
            .iter()
            .flat_map(|model| model.pins.iter())
            .map(|(connector, position, code, name, kind)| IoPin {
                connector: (*connector).to_owned(),
                position: (*position).to_owned(),
                code: (*code).to_owned(),
                name: (*name).to_owned(),
                kind: *kind,
            })
            .collect();
        let mut functions = Vec::new();
        for item in self.document().items() {
            let [cell] = item.cells() else {
                continue;
            };
            if item.kind() != CalibrationItemKind::Parameter
                || cell.native_type() != "enum"
                || !item.name().contains("Resource")
            {
                continue;
            }
            let assigned = cell.original_text().trim().to_owned();
            let in_use = assigned != NOT_IN_USE;
            // "Boost.Normal Output Resource.Value" reads "Boost Normal Output".
            let name = item
                .name()
                .trim_end_matches(".Value")
                .replace(".Resource", "")
                .replace(" Resource", "")
                .replace('.', " ");
            // "UDIG 3 Hybrid A" is Universal Digital Input 3 in another mode.
            let hybrid = assigned
                .strip_prefix("UDIG ")
                .and_then(|rest| rest.split(' ').next())
                .map(|number| format!("Universal Digital Input {number}"));
            let on = pins
                .iter()
                .find(|pin| pin.name == assigned || Some(&pin.name) == hybrid.as_ref());
            let by_pin = on.and_then(|pin| match pin.kind {
                PinKind::Input => Some(IoDirection::Input),
                PinKind::Output => Some(IoDirection::Output),
                PinKind::Fixed => None,
            });
            let words = name.to_lowercase();
            let by_name = if ["output", "actuator", "pump", "tachometer"]
                .iter()
                .any(|word| words.contains(word))
            {
                Some(IoDirection::Output)
            } else if ["sensor", "switch", "request", "input"]
                .iter()
                .any(|word| words.contains(word))
            {
                Some(IoDirection::Input)
            } else {
                None
            };
            let declared = self.io_declared.get(item.name());
            let direction = declared
                .and_then(|declared| declared.direction)
                .or(by_pin)
                .or(by_name)
                .unwrap_or(IoDirection::Unknown);
            functions.push(IoFunction {
                id: item.id().to_owned(),
                name,
                direction,
                assigned,
                in_use,
                pin: on.map(IoPin::label),
                editable: self.model.is_some()
                    && declared
                        .is_some_and(|declared| !declared.fixed && !declared.needs.is_empty()),
            });
        }
        if functions.is_empty() {
            // An archive's assignments are stored in a raw form this does
            // not decode yet; a tune with none at all has no I/O list.
            return self.archive.then(|| IoMap {
                note: "This archive is for an ECU model whose inputs and outputs this app cannot read yet.".to_owned(),
                ..IoMap::default()
            });
        }
        let (connectors, note) = match self.model {
            Some(model) => (
                model
                    .connectors
                    .iter()
                    .map(|(id, _, rows)| ((*id).to_owned(), rows.to_vec()))
                    .collect(),
                format!(
                    "Pins are the {}'s, from MoTeC's hardware description. Click a function to move it to another input or output.",
                    model.display
                ),
            ),
            None => (
                Vec::new(),
                "Pins need the package for this tune, which says which ECU model it is.".to_owned(),
            ),
        };
        Some(IoMap {
            functions,
            pins,
            connectors,
            note,
        })
    }

    fn export(&self, format: &str, drafts: &[TableDraft]) -> EcuResult<ExportOutput> {
        self.export_io(format, drafts, &BTreeMap::new())
    }

    fn io_choices(&self, function: &str) -> Vec<IoChoice> {
        let (Some(model), Some(item)) = (self.model, self.io_item(function)) else {
            return Vec::new();
        };
        let Some(declared) = self
            .io_declared
            .get(item.name())
            .filter(|declared| !declared.fixed && !declared.needs.is_empty())
        else {
            return Vec::new();
        };
        let unassigned = IoChoice {
            name: NOT_IN_USE.to_owned(),
            kind: String::new(),
            pin: None,
        };
        std::iter::once(unassigned)
            .chain(
                model
                    .choices(&declared.needs)
                    .into_iter()
                    .map(|(name, kind)| IoChoice {
                        name: name.to_owned(),
                        kind: kind.to_owned(),
                        pin: model
                            .pins
                            .iter()
                            .find(|pin| pin.3 == name)
                            .map(|pin| format!("{}{}", pin.0, pin.1)),
                    }),
            )
            .collect()
    }

    fn axis_room(&self, id: &TableId, role: AxisRole) -> Option<AxisRoom> {
        // An archive's merge file carries values only.
        if self.archive || self.profile.is_none() {
            return None;
        }
        let view = self.view(id).ok()?;
        let index = role as usize;
        let declared = self.tables.get(view.item.name())?;
        let described = describe(declared, view.item)?;
        let shown = described.axes[index].as_ref()?.shown?;
        let (_, points) = declared.axes[index].as_ref()?;
        Some(AxisRoom {
            capacity: axis_cells(view.item, ["X", "Y", "Z"][index]).len(),
            fewest: 1,
            minimum: points.minimum.map(|limit| shown.shown(limit)),
            maximum: points.maximum.map(|limit| shown.shown(limit)),
        })
    }

    fn export_reshaped(
        &self,
        format: &str,
        drafts: &[TableDraft],
        reshape: &Reshape,
    ) -> EcuResult<ExportOutput> {
        if format != FORMAT.key {
            return Err(EcuError::invalid("An M1 tune exports as an M1CFG only."));
        }
        if self.archive {
            return Err(EcuError::unavailable(
                "Open the full tune file (.m1cfg) to change axis points; it cannot be done from an archive.",
            ));
        }
        let others: Vec<TableDraft> = drafts
            .iter()
            .filter(|draft| draft.table != reshape.table)
            .cloned()
            .collect();
        let mut session = self.staged_session(&others, &BTreeMap::new())?;
        let invalid = |error: crate::CalibrationError| EcuError::invalid(error.to_string());
        let view = self.view(&reshape.table)?;
        let not_yet = || EcuError::unavailable("This table's axis points cannot be changed yet.");
        let declared = self.tables.get(view.item.name()).ok_or_else(not_yet)?;
        let described = describe(declared, view.item).ok_or_else(not_yet)?;
        // The size the table will be: its present size, with each changed
        // axis at its new count.
        let mut extent = view.extent.ok_or_else(not_yet)?;
        let mut points_staged: Vec<(String, String)> = Vec::new();
        for (index, name) in ["X", "Y", "Z"].into_iter().enumerate() {
            let Some(points) = &reshape.axes[index] else {
                continue;
            };
            let shown = described.axes[index]
                .as_ref()
                .and_then(|axis| axis.shown)
                .ok_or_else(not_yet)?;
            let (_, limits) = declared.axes[index].as_ref().ok_or_else(not_yet)?;
            let mut cells: Vec<&CalibrationCell> = axis_cells(view.item, name).iter().collect();
            cells.sort_by_key(|cell| cell.coordinates()[index]);
            if points.is_empty() || points.len() > cells.len() {
                return Err(EcuError::invalid(format!(
                    "This axis holds 1 to {} points.",
                    cells.len()
                )));
            }
            // A point that reads the same as one the axis has now keeps
            // that point's exact stored value.
            let kept: Vec<(f64, f32)> = cells[..described.extent[index].min(cells.len())]
                .iter()
                .filter_map(|cell| {
                    let label = described.axis_label(index, cell.original_text());
                    Some((
                        label.parse().ok()?,
                        crate::number::parse(cell.original_text().trim())?,
                    ))
                })
                .collect();
            let mut stored = Vec::with_capacity(points.len());
            for text in points {
                let value: f64 = text
                    .trim()
                    .parse()
                    .ok()
                    .filter(|value: &f64| value.is_finite())
                    .ok_or_else(|| EcuError::invalid("An axis point has to be a number."))?;
                let point = kept
                    .iter()
                    .find(|(label, _)| *label == value)
                    .map_or_else(|| shown.stored(value) as f32, |(_, stored)| *stored);
                let outside = !point.is_finite()
                    || limits.minimum.is_some_and(|low| point < low as f32)
                    || limits.maximum.is_some_and(|high| point > high as f32);
                if outside {
                    return Err(EcuError::invalid(format!(
                        "{text} is outside what this axis can hold."
                    )));
                }
                stored.push(point);
            }
            if stored.windows(2).any(|pair| pair[1] <= pair[0]) {
                return Err(EcuError::invalid(
                    "Axis points have to rise from each one to the next.",
                ));
            }
            // Spare points are parked where the ECU parks them: at what a
            // spare point holds now, else the axis's lowest value, else
            // "-inf". It must not be above the last point in use, or it
            // would count as one more.
            let last = *stored.last().expect("at least one point");
            let parked = |text: &str| match text {
                "-inf" => Some(f32::NEG_INFINITY),
                text => crate::number::parse(text),
            };
            let spare = [
                cells
                    .get(described.extent[index])
                    .map(|cell| cell.original_text().trim().to_owned()),
                limits
                    .minimum
                    .map(|low| crate::number::canonical(low as f32)),
                Some("-inf".to_owned()),
            ]
            .into_iter()
            .flatten()
            .find(|text| parked(text).is_some_and(|value| value <= last))
            .expect("-inf is below every point");
            for (place, cell) in cells.iter().enumerate() {
                let text = match stored.get(place) {
                    Some(point) => crate::number::canonical(*point),
                    None => spare.clone(),
                };
                points_staged.push((cell.id().to_owned(), text));
            }
            extent[index] = points.len();
        }
        // Every value of the table at its new size, and nothing outside it.
        let wanted: usize = extent.iter().product();
        if reshape.body.len() != wanted {
            return Err(EcuError::invalid(format!(
                "The table at its new size has {wanted} values, and {} were given.",
                reshape.body.len()
            )));
        }
        let mut values_staged: Vec<(String, String)> = Vec::with_capacity(wanted);
        for (site, text) in &reshape.body {
            let inside = site
                .iter()
                .zip(extent)
                .all(|(place, count)| usize::try_from(*place).is_ok_and(|place| place < count));
            let cell = view
                .item
                .cells()
                .iter()
                .find(|cell| inside && cell.coordinates().map(u64::from) == *site)
                .ok_or_else(|| EcuError::invalid("That cell is outside the table."))?;
            // A value that reads as it does now is left exactly as stored.
            let (now, stored) = match view.profile {
                Some(_) => (
                    Self::label(&view, cell, cell.original_text()),
                    Self::stored_input(&view, cell, text),
                ),
                None => (
                    described.value_label(cell.original_text()),
                    described.stored_input(text),
                ),
            };
            if now != *text {
                values_staged.push((cell.id().to_owned(), stored?));
            }
        }
        let values: Vec<(&str, &str)> = values_staged
            .iter()
            .map(|(id, text)| (id.as_str(), text.as_str()))
            .collect();
        session.stage_many(&values).map_err(invalid)?;
        let points: Vec<(&str, &str)> = points_staged
            .iter()
            .map(|(id, text)| (id.as_str(), text.as_str()))
            .collect();
        session.stage_axis(&points).map_err(invalid)?;
        let bytes = session.build_export().map_err(invalid)?;
        Ok(ExportOutput {
            format: FORMAT.key,
            bytes,
            changed_cells: session.changes().len(),
        })
    }

    fn export_io(
        &self,
        format: &str,
        drafts: &[TableDraft],
        io: &BTreeMap<String, String>,
    ) -> EcuResult<ExportOutput> {
        if format == TABLE_CSV.key {
            return self.table_csv(drafts);
        }
        if format != FORMAT.key {
            return Err(EcuError::invalid("An M1 tune exports as an M1CFG only."));
        }
        let session = self.staged_session(drafts, io)?;
        let invalid = |error: crate::CalibrationError| EcuError::invalid(error.to_string());
        let bytes = if self.archive {
            build_staged_merge(&session).map_err(invalid)?
        } else {
            session.build_export().map_err(invalid)?
        };
        Ok(ExportOutput {
            format: FORMAT.key,
            bytes,
            changed_cells: session.changes().len(),
        })
    }
}

impl M1Tune {
    /// A copy of the session with every draft and changed assignment
    /// staged in it, each checked first.
    fn staged_session(
        &self,
        drafts: &[TableDraft],
        io: &BTreeMap<String, String>,
    ) -> EcuResult<CalibrationSession> {
        let mut proposals = Vec::new();
        let mut labels = Vec::new();
        for draft in drafts {
            if let Some(setting) = self.setting(&draft.table) {
                for (site, value) in &draft.changes {
                    if *site != [0; 3] {
                        return Err(EcuError::invalid("That cell is outside the table."));
                    }
                    let stored = setting.stored_input(value)?;
                    if setting.number() {
                        proposals.push((setting.cell.id(), stored));
                    } else {
                        labels.push((setting.cell.id(), stored));
                    }
                }
                continue;
            }
            let view = self.view(&draft.table)?;
            for (site, value) in &draft.changes {
                let cell = Self::body_cell(&view, *site)?;
                proposals.push((cell.id(), Self::stored_input(&view, cell, value)?));
            }
        }
        let invalid = |error: crate::CalibrationError| EcuError::invalid(error.to_string());
        let mut session = self.session.clone();
        for (function, assigned) in io {
            let item = self
                .io_item(function)
                .ok_or_else(|| EcuError::invalid("That is not an input or output of this tune."))?;
            let allowed = self
                .io_choices(function)
                .iter()
                .any(|choice| choice.name == *assigned);
            if !allowed {
                return Err(EcuError::invalid(format!(
                    "{} cannot be assigned to {assigned}.",
                    item.name()
                )));
            }
            session
                .stage_enum(item.cells()[0].id(), assigned)
                .map_err(invalid)?;
        }
        for (cell, label) in &labels {
            session.stage_enum(cell, label).map_err(invalid)?;
        }
        let borrowed: Vec<_> = proposals
            .iter()
            .map(|(id, value)| (*id, value.as_str()))
            .collect();
        session.stage_many(&borrowed).map_err(invalid)?;
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_shown_tidily_and_units_convert_only_when_certain() {
        assert_eq!(tidy_number(500.0, 0), "500");
        assert_eq!(tidy_number(1.000_000_047, 1), "1.0");
        assert_eq!(tidy_number(1.25, 1), "1.25");
        assert_eq!(tidy_number(-0.0, 0), "0");
        assert_eq!(tidy_number(3.720_000_03, 3), "3.720");
        assert_eq!(tidy_number(0.000_083_333_3, 0), "0.0000833333");
        assert_eq!(display_factor("deg/s", "rpm"), Some(1.0 / 6.0));
        assert_eq!(display_factor("ratio", "%"), Some(100.0));
        assert_eq!(display_factor("ratio", "%Trim"), None);
        assert_eq!(display_factor("deg", "dBTDC"), None);
    }

    const TABLES: &[u8] = br#"<?xml version="1.0"?><Root>
<EnumTable><Enum ID="186" Name="Gear Enumeration"><EnumItem Name="Reverse" Value="-1"/><EnumItem Name="Neutral" Value="0"/><EnumItem Name="First" Value="1"/></Enum></EnumTable>
<BuiltIn.Group Name="Gear"><Items>
<BuiltIn.Channel Name="Value"><Properties><Value Type="enum" EnumID="186"/></Properties></BuiltIn.Channel>
<BuiltIn.Table Name="Ratio"><Properties>
<Body><Value Type="f32" Unit="ratio"/><Validator CLSID="MinMax"><Min Enabled="1" Value="1e-03"/><Max Enabled="0" Value="0"/></Validator></Body>
<X MaxSites="3" ItemInput="Gear.Value"><Value Type="enum" EnumID="186"/></X>
</Properties><Items><BuiltIn.Channel Name="Value"><Properties><Value Type="f32" Unit="ratio"/><DefaultLocale DisplayDPS="3"/></Properties></BuiltIn.Channel></Items></BuiltIn.Table>
</Items></BuiltIn.Group>
<BuiltIn.Group Name="Coolant"><Items><BuiltIn.Group Name="Temperature"><Items>
<BuiltIn.Channel Name="Value"><Properties><Value Type="f32" Unit="C"/><DefaultLocale DisplayDPS="1"/></Properties></BuiltIn.Channel>
<BuiltIn.Table Name="Fuel Volume Compensation"><Properties ItemValue="Coolant.Temperature.Fuel Volume Compensation.Value">
<Body ItemOutput="x"><Value Type="f32" Unit="ratio"/><Validator CLSID="MinMax"><Min Enabled="1" Value="5e-01"/><Max Enabled="1" Value="1.5e+00"/></Validator></Body>
<X MaxSites="4" ItemInput="Coolant.Temperature.Value"><Value Type="f32" Unit="C"/><Validator CLSID="MinMax"><Min Enabled="1" Value="-5e+01"/><Max Enabled="1" Value="2.5e+02"/></Validator></X>
</Properties><Items><BuiltIn.Channel Name="Value"><Properties><Value Type="f32" Unit="ratio"/><DefaultLocale DisplayUnit="%Trim" DisplayDPS="1"/></Properties></BuiltIn.Channel></Items></BuiltIn.Table>
</Items></BuiltIn.Group></Items></BuiltIn.Group>
<BuiltIn.Group Name="Engine"><Items><BuiltIn.Group Name="Speed"><Items><BuiltIn.Group Name="Reference"><Items>
<BuiltIn.Channel Name="Engine Speed"><Properties><Value Type="f32" Unit="deg/s"/><DefaultLocale DisplayUnit="rpm" DisplayDPS="0"/></Properties></BuiltIn.Channel>
</Items></BuiltIn.Group></Items></BuiltIn.Group></Items></BuiltIn.Group>
<BuiltIn.Group Name="Ignition"><Items>
<BuiltIn.Table Name="Overrun"><Properties>
<Body><Value Type="f32" Unit="deg"/><Validator CLSID="MinMax"><Min Enabled="1" Value="-6e+01"/><Max Enabled="1" Value="2e+01"/></Validator></Body>
<X MaxSites="4" ItemInput="Engine.Speed.Reference.Engine Speed"><Value Type="f32" Unit="deg/s"/></X>
</Properties><Items><BuiltIn.Channel Name="Value"><Properties><Value Type="f32" Unit="deg"/><DefaultLocale DisplayUnit="dBTDC" DisplayDPS="1"/></Properties></BuiltIn.Channel></Items></BuiltIn.Table>
<BuiltIn.Table Name="Gain"><Properties>
<Body><Value Type="f32" Unit="deg"/></Body>
<X MaxSites="4" ItemInput="Engine.Speed.Reference.Engine Speed"><Value Type="f32" Unit="deg/s"/></X>
</Properties><Items><BuiltIn.Channel Name="Value"><Properties><Value Type="f32" Unit="deg"/><DefaultLocale DisplayUnit="dUnknown" DisplayDPS="1"/></Properties></BuiltIn.Channel></Items></BuiltIn.Table>
</Items></BuiltIn.Group></Root>"#;

    /// A tune holding the tables above. The first three store four points
    /// along their axis and use fewer.
    const TUNE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Configuration Locale="C" DefaultLocale="C" Synthetic="true">
  <Group Name="">
    <Table Name="Coolant.Temperature.Fuel Volume Compensation">
      <X><Cells Type="f32" Unit="C"><Cell Site="0,0,0">0</Cell><Cell Site="1,0,0">20</Cell><Cell Site="2,0,0">80</Cell><Cell Site="3,0,0">-50</Cell></Cells></X>
      <Body><Cells Type="f32" Unit="ratio"><Cell Site="0,0,0">1.27000010013580322e+00</Cell><Cell Site="1,0,0">1.1</Cell><Cell Site="2,0,0">1</Cell><Cell Site="3,0,0">1</Cell></Cells></Body>
    </Table>
    <Table Name="Ignition.Overrun">
      <X><Cells Type="f32" Unit="deg/s"><Cell Site="0,0,0">6000</Cell><Cell Site="1,0,0">36000</Cell><Cell Site="2,0,0">-inf</Cell><Cell Site="3,0,0">-inf</Cell></Cells></X>
      <Body><Cells Type="f32" Unit="deg"><Cell Site="0,0,0">-10</Cell><Cell Site="1,0,0">5</Cell><Cell Site="2,0,0">0</Cell><Cell Site="3,0,0">0</Cell></Cells></Body>
    </Table>
    <Table Name="Ignition.Gain">
      <X><Cells Type="f32" Unit="deg/s"><Cell Site="0,0,0">6000</Cell><Cell Site="1,0,0">36000</Cell><Cell Site="2,0,0">-inf</Cell><Cell Site="3,0,0">-inf</Cell></Cells></X>
      <Body><Cells Type="f32" Unit="deg"><Cell Site="0,0,0">8</Cell><Cell Site="1,0,0">8</Cell><Cell Site="2,0,0">0</Cell><Cell Site="3,0,0">0</Cell></Cells></Body>
    </Table>
    <Table Name="Gear.Ratio">
      <X><Cells Type="enum" Unit=""><Cell Site="0,0,0">-1.00000000000000000e+00</Cell><Cell Site="1,0,0">0.00000000000000000e+00</Cell><Cell Site="2,0,0">1.00000000000000000e+00</Cell></Cells></X>
      <Body><Cells Type="f32" Unit="ratio"><Cell Site="0,0,0">5</Cell><Cell Site="1,0,0">0.001</Cell><Cell Site="2,0,0">2.79</Cell></Cells></Body>
    </Table>
  </Group>
</Configuration>
"#;

    #[test]
    fn a_package_declares_each_table_with_its_axes_units_and_limits() {
        let found = declarations(TABLES).tables;
        let warm = &found["Coolant.Temperature.Fuel Volume Compensation"];
        assert_eq!(warm.body.unit, "ratio");
        assert_eq!(warm.body.display_unit.as_deref(), Some("%Trim"));
        assert_eq!(warm.body.decimals, Some(1));
        assert_eq!(
            (warm.body.minimum, warm.body.maximum),
            (Some(0.5), Some(1.5))
        );
        let (input, points) = warm.axes[0].as_ref().expect("an X axis");
        assert_eq!(input, "Coolant.Temperature.Value");
        assert_eq!((points.kind.as_str(), points.unit.as_str()), ("f32", "C"));
        assert_eq!(points.display_unit, None);
        assert!(warm.axes[1].is_none() && warm.axes[2].is_none());
        // An axis is shown the way the channel it follows is shown.
        let (_, speed) = found["Ignition.Overrun"].axes[0].as_ref().unwrap();
        assert_eq!(speed.display_unit.as_deref(), Some("rpm"));
    }

    #[test]
    fn the_packages_own_words_about_an_entry_are_read_as_plain_text() {
        let package = br#"<?xml version="1.0"?><Root>
<StringTable>
<String ID="7"><![CDATA[<p class="device_help">How well the cylinder fills.&nbsp;Used for <em class="device_group">Engine Load</em> .</p>
   <ul><li>Below 100% at low speed</li><li>Pressure &gt; 100 kPa</li></ul>
   <table><tr><td>Voltage</td><td>0.0</td></tr></table>]]></String>
<String ID="8"><![CDATA[]]></String>
</StringTable>
<BuiltIn.Group Name="Engine"><Items><BuiltIn.GroupCompound Name="Efficiency"><Properties><Comment StringID="7"/></Properties><Items>
<BuiltIn.Table Name="Value"><Properties><Comment StringID="8"/></Properties></BuiltIn.Table>
</Items></BuiltIn.GroupCompound></Items></BuiltIn.Group></Root>"#;
        let help = declarations(package).help;
        let words = "How well the cylinder fills. Used for Engine Load.\n\
                     \u{2022} Below 100% at low speed\n\
                     \u{2022} Pressure > 100 kPa\n\
                     Voltage 0.0";
        assert_eq!(
            help.get("Engine.Efficiency").map(String::as_str),
            Some(words)
        );
        // A table with no words of its own takes those of its group.
        assert_eq!(help_for(&help, "Engine.Efficiency.Value"), Some(words));
        assert_eq!(help_for(&help, "Engine.Speed"), None);
    }

    #[test]
    fn a_stored_unit_is_shown_as_another_only_when_the_pair_is_certain() {
        let (trim, unit) = shown_as("ratio", Some("%Trim")).unwrap();
        assert_eq!(unit, "%Trim");
        assert!((trim.shown(1.27) - 27.0).abs() < 1e-9);
        assert!((trim.stored(-5.0) - 0.95).abs() < 1e-9);
        let (timing, unit) = shown_as("deg", Some("dBTDC")).unwrap();
        assert_eq!(unit, "°BTDC");
        assert_eq!(timing.shown(-25.0), 25.0);
        assert_eq!(
            shown_as("Pa", Some("kPa")).unwrap().0.shown(101_325.0),
            101.325
        );
        // Nothing to convert: shown as stored.
        assert_eq!(
            shown_as("C", None),
            Some((Shown::AS_STORED, "C".to_owned()))
        );
        // Which way up a retard is shown has not been checked.
        // Retard is shown as stored, advance with its sign turned.
        let (retard, unit) = shown_as("deg", Some("dRTD")).unwrap();
        assert_eq!((retard.shown(8.0), unit.as_str()), (8.0, "° retard"));
        let (advance, unit) = shown_as("deg", Some("dADV")).unwrap();
        assert_eq!((advance.shown(-30.0), unit.as_str()), (30.0, "° advance"));
        // 0.00001 of output for a pascal is 1 % for a kilopascal.
        let (gain, unit) = shown_as("ratio/Pa", Some("%/kPa")).unwrap();
        assert!((gain.shown(0.000_01) - 1.0).abs() < 1e-9);
        assert_eq!(unit, "%/kPa");
        assert_eq!(shown_as("ratio/ratio", Some("M800 DBW P")), None);
    }

    #[test]
    fn a_declared_table_is_shown_at_the_size_in_use_and_edits_stay_in_range() {
        let declared = declarations(TABLES).tables;
        let document = CalibrationDocument::load(TUNE.as_bytes(), "synthetic.m1cfg").unwrap();
        let item = |name: &str| {
            document
                .items()
                .iter()
                .find(|item| item.name() == name)
                .unwrap()
        };
        let name = "Coolant.Temperature.Fuel Volume Compensation";
        let warm = describe(&declared[name], item(name)).expect("described");
        // The fourth point is parked at the axis's lowest value: not in use.
        assert_eq!(warm.extent, [3, 1, 1]);
        assert_eq!(warm.unit, "%Trim");
        assert_eq!(warm.value_label("1.27000010013580322e+00"), "27.0");
        assert_eq!(warm.value_label("1"), "0.0");
        let axis = warm.axes[0].as_ref().unwrap();
        assert_eq!(
            (axis.name.as_str(), axis.unit.as_str()),
            ("Coolant Temperature", "C")
        );
        assert_eq!(warm.axis_label(0, "20"), "20");
        assert_eq!(warm.range().as_deref(), Some("-50 to 50 %Trim"));
        assert_eq!(warm.stored_input("30").unwrap(), "1.3");
        assert_eq!(warm.stored_input(" -5.5 ").unwrap(), "0.945");
        assert_eq!(warm.stored_input("50").unwrap(), "1.5", "a limit itself");
        for refused in ["50.1", "-60", "lots", "inf"] {
            assert!(warm.stored_input(refused).is_err(), "{refused}");
        }

        // Timing is stored after top dead centre and shown before it, so
        // the ends of its range swap. Points parked at "-inf" are spare.
        let overrun = describe(&declared["Ignition.Overrun"], item("Ignition.Overrun")).unwrap();
        assert_eq!(overrun.extent, [2, 1, 1]);
        assert_eq!(overrun.value_label("-10"), "10.0");
        assert_eq!(overrun.value_label("0"), "0.0");
        assert_eq!(overrun.axis_label(0, "36000"), "6000");
        assert_eq!(overrun.axes[0].as_ref().unwrap().unit, "rpm");
        assert_eq!(overrun.range().as_deref(), Some("-20 to 60 °BTDC"));
        assert_eq!(overrun.stored_input("12.5").unwrap(), "-12.5");
        assert!(overrun.stored_input("61").is_err());

        // Along an axis of choices every stored point is in use, and each
        // is named as the package names it.
        let gears = describe(&declared["Gear.Ratio"], item("Gear.Ratio")).unwrap();
        assert_eq!(gears.extent, [3, 1, 1]);
        let names: Vec<String> = ["-1.00000000000000000e+00", "0.00000000000000000e+00", "1"]
            .iter()
            .map(|stored| gears.axis_label(0, stored))
            .collect();
        assert_eq!(names, ["Reverse", "Neutral", "First"]);
        assert_eq!(
            gears.axis_label(0, "7"),
            "7",
            "a choice the package does not name"
        );
        assert_eq!(gears.value_label("2.79"), "2.790");
        assert_eq!(gears.range().as_deref(), Some("0.001 ratio or more"));

        // A unit that is not certain leaves the table as stored.
        assert!(describe(&declared["Ignition.Gain"], item("Ignition.Gain")).is_none());
        // And so does a table declared one way and stored another.
        assert!(describe(&declared["Ignition.Overrun"], item(name)).is_none());
    }

    #[test]
    fn a_table_is_saved_on_new_axis_points_with_the_spare_ones_parked() {
        let document = CalibrationDocument::load(TUNE.as_bytes(), "synthetic.m1cfg").unwrap();
        let tune = M1Tune {
            archive: false,
            memory: None,
            saved_file: None,
            places: BTreeMap::new(),
            from_ecu: false,
            session: CalibrationSession::new(document),
            profile: None,
            io_declared: BTreeMap::new(),
            settings: BTreeMap::new(),
            tables: declarations(TABLES).tables,
            help: BTreeMap::new(),
            live_source: None,
            model: None,
        };
        let id = tune
            .tables()
            .into_iter()
            .find(|summary| summary.name == "Fuel Volume Compensation")
            .unwrap()
            .id;
        let reshape = |points: &[&str], values: &[&str]| Reshape {
            table: id.clone(),
            axes: [
                Some(points.iter().map(|point| (*point).to_owned()).collect()),
                None,
                None,
            ],
            body: values
                .iter()
                .enumerate()
                .map(|(x, value)| ([x as u64, 0, 0], (*value).to_owned()))
                .collect(),
        };
        let saved = |reshape: &Reshape| -> Vec<(String, String)> {
            let output = tune.export_reshaped(FORMAT.key, &[], reshape).unwrap();
            let reopened = CalibrationDocument::load(&output.bytes, "saved.m1cfg").unwrap();
            let item = reopened
                .items()
                .iter()
                .find(|item| item.name() == "Coolant.Temperature.Fuel Volume Compensation")
                .unwrap();
            axis_cells(item, "X")
                .iter()
                .zip(item.cells())
                .map(|(point, value)| {
                    (
                        point.original_text().to_owned(),
                        value.original_text().to_owned(),
                    )
                })
                .collect()
        };
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect()
        };
        // It has three points in use of four: 0, 20 and 80. A fourth is
        // added at 10. The values that read as they did are untouched.
        assert_eq!(
            saved(&reshape(
                &["0", "10", "20", "80"],
                &["27.0", "18.5", "10.0", "0.0"]
            )),
            pairs(&[
                ("0", "1.27000010013580322e+00"),
                ("10", "1.185"),
                ("20", "1.1"),
                ("80", "1")
            ])
        );
        // Taken down to two points, the spare ones are parked where the
        // spare one was, and their values are left alone.
        assert_eq!(
            saved(&reshape(&["0", "60"], &["27.0", "5.0"])),
            pairs(&[
                ("0", "1.27000010013580322e+00"),
                ("60", "1.05"),
                ("-50", "1"),
                ("-50", "1")
            ])
        );
        // Refused: too many points, points that do not rise, a point the
        // axis cannot hold, and values that do not fill the new size.
        for (points, values) in [
            (
                &["0", "10", "20", "30", "40"][..],
                &["0", "0", "0", "0", "0"][..],
            ),
            (&["0", "20", "20"], &["0", "0", "0"]),
            (&["0", "300"], &["0", "0"]),
            (&["0", "20"], &["0", "0", "0"]),
        ] {
            assert!(
                tune.export_reshaped(FORMAT.key, &[], &reshape(points, values))
                    .is_err(),
                "{points:?}"
            );
        }
        // And from an archive, which carries values only.
        let archive = M1Tune {
            archive: true,
            memory: None,
            saved_file: None,
            places: BTreeMap::new(),
            from_ecu: false,
            session: tune.session.clone(),
            profile: None,
            io_declared: BTreeMap::new(),
            settings: BTreeMap::new(),
            tables: tune.tables.clone(),
            help: BTreeMap::new(),
            live_source: None,
            model: None,
        };
        assert!(
            archive
                .export_reshaped(FORMAT.key, &[], &reshape(&["0", "60"], &["27.0", "5.0"]))
                .is_err()
        );
    }

    #[test]
    fn a_package_declares_each_setting_by_its_name_in_a_tune() {
        let definition = br#"<?xml version="1.0"?><Root><EnumTable><Enum ID="7" Name="Mode"><EnumItem Name="Not in Use" Value="0"/><EnumItem Name="Enabled" Value="1"/></Enum></EnumTable>
<BuiltIn.Group Name="Ignition"><Items><BuiltIn.Group Name="Driver"><Items>
<BuiltIn.Parameter Name="Spark Duration"><Properties><Value Type="f32" Unit="s"/><DefaultLocale DisplayUnit="ms" DisplayDPS="1"/><Validator CLSID="MinMax"><Min Enabled="1" Value="1e-4"/><Max Enabled="0" Value="0"/></Validator></Properties></BuiltIn.Parameter>
<BuiltIn.Parameter Name="Mode"><Properties><Value Type="enum" EnumID="7"/></Properties></BuiltIn.Parameter>
</Items></BuiltIn.Group></Items></BuiltIn.Group></Root>"#;
        let found = declarations(definition).settings;
        let spark = &found["Ignition.Driver.Spark Duration"];
        assert_eq!(spark.display_unit.as_deref(), Some("ms"));
        assert_eq!(spark.decimals, Some(1));
        assert_eq!((spark.minimum, spark.maximum), (Some(1e-4), None));
        assert_eq!(
            found["Ignition.Driver.Mode"].choices,
            ["Not in Use", "Enabled"]
        );
    }
}
