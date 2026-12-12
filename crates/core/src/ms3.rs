//! Offline exact non-Pro MS3 1.4.0 MSQ inspection and bounded token export.
//!
//! No hardware, native application, filesystem, network or Python dependency.
//! Native save/reopen and complete source-state acceptance remain separate.
use crate::{Result, fail};
use quick_xml::{Reader, events::Event};
use roxmltree::{Document, Node};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

pub const INI_SHA256: &str = "27391a0a90bca03c73ac34d6b2d01be1b272c7fd42da350c00785d3ff1dfdf22";
pub const SIGNATURE: &str = "MS3 Format 0523.15 ";
pub const NAMESPACE: &str = "http://www.msefi.com/:msq";
pub const TABLE_NAMES: [&str; 6] = [
    "veTable1",
    "veTable2",
    "veTable3",
    "veTable4",
    "afrTable1",
    "afrTable2",
];
pub const ROW_ORDER: &str =
    "XML order aligned with stored increasing load axis; native visual orientation unverified";
pub const SOURCE_STATE_LIMITATION: &str = "Native TunerStudio saves may omit original PC settings; 17 unresolved omissions were observed in the scoped offline case. This byte-preserving writer does not grant complete native source-state or ECU acceptance.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ms3Definition {
    pub name: String,
    pub ts_page: usize,
    pub xml_page: usize,
    pub internal_page: u8,
    pub offset: usize,
    pub storage: String,
    pub bytes: usize,
    pub digits: usize,
    pub ini_line: usize,
    pub scale: String,
    pub translate: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ms3Axis {
    pub name: String,
    pub unit: String,
    pub values: Vec<String>,
    pub definition: Ms3Definition,
    /// Exact INI load selector; RPM axes have no selector.
    pub selector: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ms3Table {
    pub name: String,
    pub units: String,
    /// [XML rows, XML columns]; values[row][column].
    pub shape: [usize; 2],
    pub values: Vec<Vec<String>>,
    pub x: Ms3Axis,
    pub y: Ms3Axis,
    pub definition: Ms3Definition,
    pub export_supported: bool,
    pub display_minimum: String,
    pub display_maximum: String,
    pub active_status: String,
    pub row_order: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ms3Edit {
    pub table: String,
    pub row: usize,
    pub column: usize,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ms3Change {
    pub table: String,
    pub row: usize,
    pub column: usize,
    pub original_token: String,
    pub replacement_token: String,
    pub token_start: usize,
    pub token_end_exclusive: usize,
    pub output_token_end_exclusive: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ms3Receipt {
    pub source_sha256: String,
    pub output_sha256: String,
    pub ini_sha256: String,
    pub source_bytes: usize,
    pub output_bytes: usize,
    pub byte_identical: bool,
    pub changed_cell_count: usize,
    pub bytes_outside_token_preserved: bool,
    pub save_metadata_preserved: bool,
    pub readback_verified: bool,
    pub change: Option<Ms3Change>,
    pub native_validation: &'static str,
}

#[derive(Debug, Clone)]
pub struct Ms3Export {
    pub bytes: Vec<u8>,
    pub receipt: Ms3Receipt,
}

#[derive(Debug, Clone)]
pub struct Ms3Document {
    source: Vec<u8>,
    source_hash: String,
    tables: Vec<Ms3Table>,
    settings: BTreeMap<String, String>,
    preferences: BTreeMap<String, String>,
    afr_mode: String,
    firmware: String,
    ini: Vec<u8>,
    ini_hash: String,
    encoding: Encoding,
    tokens: BTreeMap<String, Vec<Token>>,
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Exact {
    negative: bool,
    digits: Vec<u8>,
    exponent: i64,
}
impl Exact {
    fn parse(text: &str) -> Result<Self> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > 4096 {
            return Err(fail("MS3 numeric token is empty or exceeds 4096 bytes"));
        }
        let mut i = usize::from(matches!(bytes[0], b'+' | b'-'));
        let negative = bytes[0] == b'-';
        let mut digits = Vec::new();
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            digits.push(bytes[i] - b'0');
            i += 1;
        }
        let mut fractional = 0i64;
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                digits.push(bytes[i] - b'0');
                fractional += 1;
                i += 1;
            }
        }
        if digits.is_empty() {
            return Err(fail("MS3 values require finite decimal numeric syntax"));
        }
        let mut exponent = 0i64;
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            i += 1;
            let start = i;
            if matches!(bytes.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            let first_digit = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == first_digit {
                return Err(fail("MS3 decimal exponent requires digits"));
            }
            exponent = text[start..i]
                .parse()
                .map_err(|_| fail("MS3 decimal exponent exceeds the bounded representation"))?;
        }
        if i != bytes.len() {
            return Err(fail("MS3 values require finite decimal numeric syntax"));
        }
        if digits.iter().all(|&d| d == 0) {
            return Ok(Self {
                negative: false,
                digits: vec![0],
                exponent: 0,
            });
        }
        exponent = exponent
            .checked_sub(fractional)
            .ok_or_else(|| fail("MS3 decimal exponent overflow"))?;
        let first = digits.iter().position(|&d| d != 0).unwrap_or(0);
        digits.drain(..first);
        while digits.last() == Some(&0) {
            digits.pop();
            exponent = exponent
                .checked_add(1)
                .ok_or_else(|| fail("MS3 decimal exponent overflow"))?;
        }
        Ok(Self {
            negative,
            digits,
            exponent,
        })
    }
    fn zero(&self) -> bool {
        self.digits == [0]
    }
    fn cmp(&self, other: &Self) -> Ordering {
        if self.zero() && other.zero() {
            return Ordering::Equal;
        }
        if self.negative != other.negative {
            return if self.negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let magnitude = if self.zero() {
            Ordering::Less
        } else if other.zero() {
            Ordering::Greater
        } else {
            let left = self.digits.len() as i128 + i128::from(self.exponent);
            let right = other.digits.len() as i128 + i128::from(other.exponent);
            left.cmp(&right).then_with(|| {
                (0..self.digits.len().max(other.digits.len()))
                    .map(|i| {
                        self.digits
                            .get(i)
                            .copied()
                            .unwrap_or(0)
                            .cmp(&other.digits.get(i).copied().unwrap_or(0))
                    })
                    .find(|order| *order != Ordering::Equal)
                    .unwrap_or(Ordering::Equal)
            })
        };
        if self.negative {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
    fn raw(&self, scale_exponent: i64) -> Result<i64> {
        if self.zero() {
            return Ok(0);
        }
        let power = self
            .exponent
            .checked_sub(scale_exponent)
            .ok_or_else(|| fail("MS3 raw exponent overflow"))?;
        if power < 0 {
            return Err(fail(
                "Value is not exactly representable in firmware storage",
            ));
        }
        if self.digits.len() as i128 + i128::from(power) > 18 {
            return Err(fail("MS3 raw value exceeds supported integer storage"));
        }
        let coefficient = self
            .digits
            .iter()
            .try_fold(0i64, |n, &d| n.checked_mul(10)?.checked_add(i64::from(d)))
            .ok_or_else(|| fail("MS3 raw coefficient overflow"))?;
        let value = coefficient
            .checked_mul(
                10i64
                    .checked_pow(power as u32)
                    .ok_or_else(|| fail("MS3 raw scale overflow"))?,
            )
            .ok_or_else(|| fail("MS3 raw value overflow"))?;
        Ok(if self.negative { -value } else { value })
    }
}

#[derive(Debug, Clone, Copy)]
enum Encoding {
    Utf8,
    Latin1,
    Utf16Le,
    Utf16Be,
}
impl Encoding {
    fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 | Self::Latin1 => text.as_bytes().to_vec(), // replacement tokens are ASCII
            Self::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Self::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        }
    }
}
struct Decoded {
    text: String,
    offsets: Vec<usize>,
    encoding: Encoding,
}
fn declared_encoding(text: &str) -> Result<Option<String>> {
    if !text.starts_with("<?xml") {
        return Ok(None);
    }
    let end = text
        .find("?>")
        .ok_or_else(|| fail("Unterminated MSQ XML declaration"))?;
    let declaration = &text[..end];
    let Some(start) = declaration.find("encoding") else {
        return Ok(None);
    };
    let rest = declaration[start + 8..]
        .trim_start()
        .strip_prefix('=')
        .ok_or_else(|| fail("Malformed XML encoding declaration"))?
        .trim_start();
    let quote = rest
        .chars()
        .next()
        .filter(|c| matches!(c, '\'' | '"'))
        .ok_or_else(|| fail("Quoted XML encoding required"))?;
    let end = rest[1..]
        .find(quote)
        .ok_or_else(|| fail("Malformed XML encoding value"))?
        + 1;
    Ok(Some(rest[1..end].to_ascii_lowercase()))
}
fn decode(source: &[u8]) -> Result<Decoded> {
    if source.is_empty() || source.len() > 16 * 1024 * 1024 {
        return Err(fail("MSQ input must be nonempty and at most 16 MiB"));
    }
    if source.starts_with(&[0xff, 0xfe, 0, 0]) || source.starts_with(&[0, 0, 0xfe, 0xff]) {
        return Err(fail("UTF-32 MSQ is unsupported"));
    }
    let (encoding, bom) = if source.starts_with(&[0xff, 0xfe]) {
        (Encoding::Utf16Le, 2)
    } else if source.starts_with(&[0xfe, 0xff]) {
        (Encoding::Utf16Be, 2)
    } else if source.starts_with(&[b'<', 0]) {
        (Encoding::Utf16Le, 0)
    } else if source.starts_with(&[0, b'<']) {
        (Encoding::Utf16Be, 0)
    } else {
        let bom = usize::from(source.starts_with(&[0xef, 0xbb, 0xbf])) * 3;
        let head: String = source[bom..]
            .iter()
            .take(512)
            .map(|&b| if b.is_ascii() { char::from(b) } else { '?' })
            .collect();
        let latin = declared_encoding(&head)?
            .is_some_and(|label| matches!(label.as_str(), "iso-8859-1" | "iso8859-1" | "latin1"));
        if latin && bom != 0 {
            return Err(fail("MSQ BOM contradicts its Latin-1 declaration"));
        }
        (
            if latin {
                Encoding::Latin1
            } else {
                Encoding::Utf8
            },
            bom,
        )
    };
    let data = &source[bom..];
    let text = match encoding {
        Encoding::Utf8 => std::str::from_utf8(data)
            .map_err(|_| fail("Invalid UTF-8 MSQ"))?
            .to_owned(),
        Encoding::Latin1 => data.iter().map(|&b| char::from(b)).collect(),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            if !data.len().is_multiple_of(2) {
                return Err(fail("Odd-length UTF-16 MSQ"));
            }
            let units: Vec<_> = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|v| {
                    if matches!(encoding, Encoding::Utf16Le) {
                        u16::from_le_bytes([v[0], v[1]])
                    } else {
                        u16::from_be_bytes([v[0], v[1]])
                    }
                })
                .collect();
            String::from_utf16(&units).map_err(|_| fail("Invalid UTF-16 MSQ"))?
        }
    };
    if let Some(label) = declared_encoding(&text)? {
        let valid = match encoding {
            Encoding::Utf8 => matches!(label.as_str(), "utf-8" | "utf8" | "ascii" | "us-ascii"),
            Encoding::Latin1 => matches!(label.as_str(), "iso-8859-1" | "iso8859-1" | "latin1"),
            Encoding::Utf16Le => matches!(label.as_str(), "utf-16" | "utf-16le"),
            Encoding::Utf16Be => matches!(label.as_str(), "utf-16" | "utf-16be"),
        };
        if !valid || (matches!(label.as_str(), "ascii" | "us-ascii") && !data.is_ascii()) {
            return Err(fail("Unsupported or contradictory MSQ encoding"));
        }
    }
    let mut offsets = Vec::with_capacity(text.len() + 1);
    let mut at = bom;
    for ch in text.chars() {
        offsets.extend(std::iter::repeat_n(at, ch.len_utf8()));
        at += match encoding {
            Encoding::Utf8 => ch.len_utf8(),
            Encoding::Latin1 => 1,
            _ => ch.len_utf16() * 2,
        };
    }
    offsets.push(at);
    Ok(Decoded {
        text,
        offsets,
        encoding,
    })
}
fn preflight(text: &str) -> Result<()> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().check_comments = true;
    let (mut count, mut depth) = (0usize, 0usize);
    loop {
        match reader
            .read_event()
            .map_err(|e| fail(format!("Malformed MSQ XML: {e}")))?
        {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                count += 1;
                if count > 250_000 || depth >= 128 {
                    return Err(fail("MSQ XML exceeds element/nesting bounds"));
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::DocType(_) => return Err(fail("MSQ DTD/entity declarations are prohibited")),
            Event::Decl(value) => {
                if value
                    .version()
                    .map_err(|_| fail("Invalid MSQ XML declaration"))?
                    .as_ref()
                    != "1.0"
                {
                    return Err(fail("Only XML 1.0 MSQ is supported"));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct Token {
    text: String,
    span: Range<usize>,
}
fn numeric_tokens(decoded: &Decoded, node: Node<'_, '_>) -> Result<Vec<Token>> {
    if node.children().any(|n| n.is_element()) {
        return Err(fail("Nested elements in MS3 numeric array"));
    }
    let range = node.range();
    let raw = &decoded.text.as_bytes()[range.clone()];
    let (mut quote, mut begin) = (None, None);
    for (i, &b) in raw.iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if matches!(b, b'\'' | b'"') {
            quote = Some(b);
        } else if b == b'>' {
            begin = Some(range.start + i + 1);
            break;
        }
    }
    let begin = begin.ok_or_else(|| fail("Missing MS3 array body"))?;
    let end = decoded.text[..range.end]
        .rfind('<')
        .filter(|&v| v >= begin)
        .ok_or_else(|| fail("Missing MS3 closing array tag"))?;
    let mut tokens = Vec::new();
    let bytes = decoded.text.as_bytes();
    let mut at = begin;
    while at < end {
        while at < end && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at == end {
            break;
        }
        let start = at;
        while at < end && !bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let text = &decoded.text[start..at];
        Exact::parse(text)?;
        tokens.push(Token {
            text: text.into(),
            span: decoded.offsets[start]..decoded.offsets[at],
        });
    }
    if tokens.is_empty() {
        return Err(fail("Empty MS3 numeric array"));
    }
    Ok(tokens)
}

#[derive(Debug, Clone)]
struct ArrayDefinition {
    meta: Ms3Definition,
    rows: usize,
    columns: usize,
    unit: String,
    minimum: String,
    maximum: String,
}
struct Profile {
    arrays: BTreeMap<String, Vec<ArrayDefinition>>,
    enums: BTreeMap<String, Vec<String>>,
    links: BTreeMap<String, BTreeMap<String, String>>,
    preferences: BTreeMap<String, [String; 3]>,
}
fn split_ini(text: &str) -> Result<Vec<String>> {
    let (mut fields, mut current, mut quoted, mut depth) = (Vec::new(), String::new(), false, 0i32);
    for ch in text.chars() {
        if ch == '"' {
            quoted = !quoted;
        }
        if !quoted {
            match ch {
                ';' => break,
                '{' | '[' => depth += 1,
                '}' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    fields.push(current.trim().to_owned());
                    current.clear();
                    continue;
                }
                _ => {}
            }
        }
        if depth < 0 {
            return Err(fail("Malformed pinned INI bracket structure"));
        }
        current.push(ch);
    }
    if quoted || depth != 0 {
        return Err(fail("Malformed pinned INI field syntax"));
    }
    fields.push(current.trim().to_owned());
    Ok(fields)
}
fn usize_field(text: &str) -> Result<usize> {
    text.trim()
        .parse()
        .map_err(|_| fail("Unrecognised pinned INI integer field"))
}
fn axis_name(name: &str) -> bool {
    ["frpm_table", "fmap_table", "arpm_table", "amap_table"]
        .iter()
        .any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4"))
        })
}
fn load_profile(ini: &[u8], expected: &str) -> Result<Profile> {
    if ini.is_empty() || ini.len() > 16 * 1024 * 1024 || digest(ini) != expected {
        return Err(fail(
            "INI SHA256 mismatch; exact official non-Pro MS3 1.4.0 ms3.ini required",
        ));
    }
    let text: String = ini.iter().map(|&b| char::from(b)).collect();
    let (mut section, mut page, mut editor) = (String::new(), 0usize, BTreeMap::new());
    let (mut arrays, mut enums, mut links, mut preferences) = (
        BTreeMap::<String, Vec<ArrayDefinition>>::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    let mut identifiers = None;
    for (line_index, line) in text.lines().enumerate() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix('[').and_then(|v| v.split_once(']')) {
            section = rest.0.into();
        }
        let Some((name, rhs)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            continue;
        }
        // This exact hash-bound INI contains unrelated GUI expressions. Only
        // declarations needed for the six-table contract are interpreted.
        let needed = (section == "Constants"
            && (matches!(
                name,
                "pageIdentifier" | "page" | "algorithm" | "algorithm2" | "afrload"
            ) || TABLE_NAMES.contains(&name)
                || axis_name(name)))
            || name == "algorithmUnits"
            || (section != "Constants" && matches!(name, "vehigh" | "rpmhigh" | "loadhigh"))
            || (section == "TableEditor" && matches!(name, "table" | "xBins" | "yBins" | "zBins"));
        if !needed {
            continue;
        }
        let fields =
            split_ini(rhs).map_err(|e| fail(format!("Pinned INI line {}: {e}", line_index + 1)))?;
        if section == "Constants" && name == "pageIdentifier" {
            identifiers = Some(
                fields
                    .iter()
                    .map(|field| {
                        let start = field
                            .find("\\x")
                            .ok_or_else(|| fail("Pinned INI page identifier unreadable"))?
                            + 2;
                        u8::from_str_radix(
                            field
                                .get(start..start + 2)
                                .ok_or_else(|| fail("Truncated INI page identifier"))?,
                            16,
                        )
                        .map_err(|_| fail("Invalid INI page identifier"))
                    })
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        if section == "Constants" {
            if name == "page" {
                page = usize_field(&fields[0])?;
            }
            if fields[0] == "array" && (TABLE_NAMES.contains(&name) || axis_name(name)) {
                if fields.len() < 10 || page == 0 || page > 19 {
                    return Err(fail("Incomplete pinned INI array declaration"));
                }
                let shape = fields[3]
                    .strip_prefix('[')
                    .and_then(|v| v.strip_suffix(']'))
                    .ok_or_else(|| fail("Pinned INI shape unreadable"))?;
                let dimensions = shape
                    .split('x')
                    .map(usize_field)
                    .collect::<Result<Vec<_>>>()?;
                if dimensions.is_empty() || dimensions.len() > 2 {
                    return Err(fail("Unsupported pinned INI array shape"));
                }
                let (rows, columns) = (dimensions[0], dimensions.get(1).copied().unwrap_or(1));
                let width = match fields[1].as_str() {
                    "U08" => 1,
                    "U16" | "S16" => 2,
                    _ => return Err(fail("Unsupported MS3 array storage")),
                };
                let bytes = rows
                    .checked_mul(columns)
                    .and_then(|n| n.checked_mul(width))
                    .filter(|&n| n > 0 && n <= 1024)
                    .ok_or_else(|| fail("MS3 array exceeds one firmware page"))?;
                let offset = usize_field(&fields[2])?;
                if offset.checked_add(bytes).is_none_or(|end| end > 1024) {
                    return Err(fail("MS3 array storage exceeds page size"));
                }
                arrays
                    .entry(name.into())
                    .or_default()
                    .push(ArrayDefinition {
                        meta: Ms3Definition {
                            name: name.into(),
                            ts_page: page,
                            xml_page: page - 1,
                            internal_page: 0,
                            offset,
                            storage: fields[1].clone(),
                            bytes,
                            digits: usize_field(&fields[9])?,
                            ini_line: line_index + 1,
                            scale: fields[5].clone(),
                            translate: fields[6].clone(),
                        },
                        rows,
                        columns,
                        unit: fields[4].clone(),
                        minimum: fields[7].clone(),
                        maximum: fields[8].clone(),
                    });
            }
            if matches!(name, "algorithm" | "algorithm2" | "afrload") && fields[0] == "bits" {
                if fields.len() < 5 {
                    return Err(fail("Missing MS3 algorithm choices"));
                }
                enums.insert(
                    name.into(),
                    fields[4..]
                        .iter()
                        .map(|f| f.trim_matches('"').into())
                        .collect(),
                );
            }
        }
        if name == "algorithmUnits" && fields[0] == "bits" {
            if fields.len() < 4 {
                return Err(fail("Missing MS3 algorithm units"));
            }
            enums.insert(
                name.into(),
                fields[3..]
                    .iter()
                    .map(|f| f.trim_matches('"').into())
                    .collect(),
            );
        }
        if matches!(name, "vehigh" | "rpmhigh" | "loadhigh")
            && fields[0] == "scalar"
            && section != "Constants"
        {
            if fields.len() < 7 {
                return Err(fail("Missing MS3 display preference bounds"));
            }
            preferences.insert(
                name.into(),
                [
                    fields[2].trim_matches('"').into(),
                    fields[5].clone(),
                    fields[6].clone(),
                ],
            );
        }
        if section == "TableEditor" {
            match name {
                "table" => editor.clear(),
                "xBins" | "yBins" => {
                    editor.insert(name.to_owned(), fields[0].clone());
                }
                "zBins" if TABLE_NAMES.contains(&fields[0].as_str()) => {
                    links.insert(fields[0].clone(), editor.clone());
                }
                _ => {}
            }
        }
    }
    let identifiers = identifiers
        .filter(|ids| ids.len() == 19)
        .ok_or_else(|| fail("Pinned MS3 page identifiers missing"))?;
    if links.keys().map(String::as_str).collect::<BTreeSet<_>>()
        != TABLE_NAMES.into_iter().collect()
    {
        return Err(fail("Pinned MS3 table/axis links missing"));
    }
    for candidates in arrays.values_mut() {
        for array in candidates {
            array.meta.internal_page = identifiers[array.meta.ts_page - 1];
        }
    }
    Ok(Profile {
        arrays,
        enums,
        links,
        preferences,
    })
}

struct Structure<'a, 'input> {
    constants: BTreeMap<String, Node<'a, 'input>>,
    preferences: BTreeMap<String, Vec<Node<'a, 'input>>>,
    firmware: String,
}
fn is(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element()
        && node.tag_name().name() == name
        && node.tag_name().namespace() == Some(NAMESPACE)
}
fn text(node: Node<'_, '_>) -> String {
    node.children()
        .filter(|n| n.is_text())
        .map(|n| n.text().unwrap_or(""))
        .collect()
}
fn decode_firmware(value: &str) -> Result<String> {
    let bytes = value.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let digits = value
                    .get(i + 1..i + 3)
                    .ok_or_else(|| fail("Truncated firmware percent encoding"))?;
                out.push(
                    u8::from_str_radix(digits, 16)
                        .map_err(|_| fail("Malformed firmware percent encoding"))?,
                );
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| fail("Firmware identity is not UTF-8"))
}
fn structure<'a, 'input>(doc: &'a Document<'input>) -> Result<Structure<'a, 'input>> {
    let root = doc.root_element();
    if !is(root, "msq") {
        return Err(fail("Expected MSQ root and exact namespace"));
    }
    let versions = doc
        .descendants()
        .filter(|n| is(*n, "versionInfo"))
        .collect::<Vec<_>>();
    if versions.len() != 1 || versions[0].parent_element() != Some(root) {
        return Err(fail("MSQ requires one top-level versionInfo"));
    }
    let version = versions[0];
    if version.attribute("fileFormat") != Some("5.0")
        || version.attribute("signature") != Some(SIGNATURE)
        || version.attribute("nPages") != Some("19")
    {
        return Err(fail("Unsupported MSQ file format/signature/pages"));
    }
    let firmware = decode_firmware(version.attribute("firmwareInfo").unwrap_or(""))?;
    let parts = firmware.split_whitespace().collect::<Vec<_>>();
    if parts.get(..4) != Some(&["MS3", "1.4.0", "release", "20150709"][..])
        || firmware.to_ascii_uppercase().contains("MS3PRO")
    {
        return Err(fail("Require exact non-Pro MS3 1.4.0 release20150709"));
    }
    let (mut pages, mut constants, mut preferences) = (
        BTreeSet::new(),
        BTreeMap::new(),
        BTreeMap::<String, Vec<_>>::new(),
    );
    for node in doc.descendants().filter(|n| n.is_element()) {
        if is(node, "page") {
            if node.parent_element() != Some(root) {
                return Err(fail("Nested firmware pages are unsupported"));
            }
            if let Some(number) = node.attribute("number") {
                let value = usize_field(number)?;
                if value > 18
                    || number != value.to_string()
                    || node.attribute("size") != Some("1024")
                    || !pages.insert(value)
                {
                    return Err(fail("Invalid or duplicate firmware page"));
                }
            }
        } else if is(node, "constant") || is(node, "pcVariable") {
            let parent = node
                .parent_element()
                .filter(|p| is(*p, "page"))
                .ok_or_else(|| fail("Calibration values must be direct page children"))?;
            let name = node
                .attribute("name")
                .filter(|n| !n.is_empty())
                .ok_or_else(|| fail("Calibration value missing name"))?;
            if is(node, "constant") {
                if parent.attribute("number").is_none()
                    || constants.insert(name.into(), node).is_some()
                {
                    return Err(fail("Misplaced or duplicate MSQ constant"));
                }
            } else {
                preferences.entry(name.into()).or_default().push(node);
            }
        }
    }
    if pages != (0..19).collect() {
        return Err(fail("Missing firmware pages"));
    }
    Ok(Structure {
        constants,
        preferences,
        firmware,
    })
}
fn within(value: &Exact, minimum: &str, maximum: &str) -> Result<()> {
    if value.cmp(&Exact::parse(minimum)?) == Ordering::Less
        || value.cmp(&Exact::parse(maximum)?) == Ordering::Greater
    {
        return Err(fail("MS3 value outside supported display bounds"));
    }
    Ok(())
}
fn array_values(
    decoded: &Decoded,
    node: Node<'_, '_>,
    definition: &ArrayDefinition,
    unit: &str,
    bounds: (&str, &str),
    axis: bool,
    quantized: bool,
) -> Result<Vec<Token>> {
    let (minimum, maximum) = bounds;
    for (key, value) in [
        ("rows", definition.rows.to_string()),
        ("cols", definition.columns.to_string()),
        ("digits", definition.meta.digits.to_string()),
        ("units", unit.into()),
    ] {
        if node.attribute(key) != Some(value.as_str()) {
            return Err(fail(format!(
                "MS3 dimensions/digits/units mismatch: {}",
                definition.meta.name
            )));
        }
    }
    if node.parent_element().and_then(|n| n.attribute("number"))
        != Some(definition.meta.xml_page.to_string().as_str())
    {
        return Err(fail("MS3 array page mismatch"));
    }
    let tokens = numeric_tokens(decoded, node)?;
    if tokens.len() != definition.rows * definition.columns {
        return Err(fail("MS3 array value count mismatch"));
    }
    let values = tokens
        .iter()
        .map(|t| Exact::parse(&t.text))
        .collect::<Result<Vec<_>>>()?;
    for value in &values {
        within(value, minimum, maximum)?;
    }
    if quantized {
        let scale = Exact::parse(&definition.meta.scale)?;
        if scale.negative
            || scale.digits != [1]
            || !Exact::parse(&definition.meta.translate)?.zero()
        {
            return Err(fail("Unsupported MS3 raw encoding"));
        }
        let (low, high) = match definition.meta.storage.as_str() {
            "U08" => (0, 255),
            "U16" => (0, 65535),
            "S16" => (-32768, 32767),
            _ => return Err(fail("Unsupported MS3 raw storage")),
        };
        for value in &values {
            let raw = value.raw(scale.exponent)?;
            if raw < low || raw > high {
                return Err(fail("MS3 array value unrepresentable in firmware storage"));
            }
        }
    }
    if axis && values.windows(2).any(|v| v[0].cmp(&v[1]) != Ordering::Less) {
        return Err(fail("MS3 axis must be strictly increasing"));
    }
    Ok(tokens)
}

impl Ms3Document {
    pub fn parse(source: &[u8], ini: &[u8]) -> Result<Self> {
        Self::parse_bound(source, ini, INI_SHA256)
    }

    fn parse_bound(source: &[u8], ini: &[u8], expected_ini_hash: &str) -> Result<Self> {
        let profile = load_profile(ini, expected_ini_hash)?;
        let decoded = decode(source)?;
        preflight(&decoded.text)?;
        let xml =
            Document::parse(&decoded.text).map_err(|e| fail(format!("Invalid MSQ XML: {e}")))?;
        let parsed = structure(&xml)?;
        let (mut settings, mut indexes) = (BTreeMap::new(), BTreeMap::new());
        for name in ["algorithm", "algorithm2", "afrload"] {
            let node = *parsed
                .constants
                .get(name)
                .ok_or_else(|| fail(format!("Missing MS3 algorithm setting: {name}")))?;
            if node.parent_element().and_then(|n| n.attribute("number")) != Some("0")
                || node.children().any(|n| n.is_element())
            {
                return Err(fail("Misplaced MS3 algorithm setting"));
            }
            let value = text(node);
            let value = value.trim();
            let quoted = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .ok_or_else(|| fail("MS3 algorithm setting must be quoted"))?;
            let choices = profile
                .enums
                .get(name)
                .ok_or_else(|| fail("Pinned MS3 algorithm metadata missing"))?;
            let index = choices
                .iter()
                .position(|v| v == quoted)
                .filter(|_| quoted != "INVALID")
                .ok_or_else(|| fail("Unsupported MS3 algorithm selection"))?;
            settings.insert(name.into(), quoted.to_owned());
            indexes.insert(name, index);
        }
        let mut preferences = BTreeMap::new();
        for name in ["vehigh", "rpmhigh", "loadhigh"] {
            let definition = profile
                .preferences
                .get(name)
                .ok_or_else(|| fail("Pinned MS3 display preference metadata missing"))?;
            let nodes = parsed
                .preferences
                .get(name)
                .ok_or_else(|| fail(format!("Missing MS3 display preference: {name}")))?;
            if nodes.len() != 1
                || nodes[0]
                    .parent_element()
                    .and_then(|n| n.attribute("number"))
                    .is_some()
                || nodes[0].children().any(|n| n.is_element())
                || nodes[0].attribute("units").unwrap_or("") != definition[0]
            {
                return Err(fail(
                    "Duplicate, misplaced or wrong-unit MS3 display preference",
                ));
            }
            let literal = text(nodes[0]).trim().to_owned();
            let value = Exact::parse(&literal)?;
            value.raw(0)?;
            within(&value, &definition[1], &definition[2])?;
            preferences.insert(name.into(), literal);
        }
        let afr_units = ["afrTable1", "afrTable2"].map(|name| {
            parsed
                .constants
                .get(name)
                .and_then(|n| n.attribute("units"))
        });
        if afr_units[0] != afr_units[1] || !matches!(afr_units[0], Some("AFR" | "Lambda")) {
            return Err(fail("AFR tables require consistent AFR or Lambda units"));
        }
        let afr_mode = afr_units[0].unwrap_or("").to_owned();
        let (mut tables, mut table_tokens) = (Vec::new(), BTreeMap::new());
        for name in TABLE_NAMES {
            let node = *parsed
                .constants
                .get(name)
                .ok_or_else(|| fail(format!("Missing MS3 table: {name}")))?;
            let units = if name.starts_with("ve") {
                "%"
            } else {
                &afr_mode
            };
            let candidates = profile
                .arrays
                .get(name)
                .ok_or_else(|| fail("Pinned MS3 table metadata missing"))?;
            let candidates = candidates
                .iter()
                .filter(|d| d.unit == format!("\"{units}\""))
                .collect::<Vec<_>>();
            if candidates.len() != 1 {
                return Err(fail("Ambiguous pinned MS3 table units"));
            }
            let definition = candidates[0];
            let maximum = if name.starts_with("ve") {
                preferences["vehigh"].as_str()
            } else {
                definition.maximum.as_str()
            };
            let tokens = array_values(
                &decoded,
                node,
                definition,
                units,
                (&definition.minimum, maximum),
                false,
                units != "Lambda",
            )?;
            let links = profile
                .links
                .get(name)
                .ok_or_else(|| fail("Missing MS3 table/axis association"))?;
            let mut axes = Vec::new();
            for binding in ["xBins", "yBins"] {
                let axis_name = links
                    .get(binding)
                    .ok_or_else(|| fail("Missing pinned MS3 axis link"))?;
                let axis_node = *parsed
                    .constants
                    .get(axis_name)
                    .ok_or_else(|| fail("Missing MS3 axis"))?;
                let choices = profile
                    .arrays
                    .get(axis_name)
                    .ok_or_else(|| fail("Missing pinned MS3 axis metadata"))?;
                if choices.len() != 1 {
                    return Err(fail("Ambiguous pinned MS3 axis metadata"));
                }
                let def = &choices[0];
                let (unit, limit, selector) = if binding == "xBins" {
                    (
                        def.unit.trim_matches('"').to_owned(),
                        preferences["rpmhigh"].as_str(),
                        None,
                    )
                } else {
                    let selector = if def.unit.contains("afrload") {
                        "afrload"
                    } else if def.unit.contains("algorithm2") {
                        "algorithm2"
                    } else {
                        "algorithm"
                    };
                    let index = if selector == "afrload" && indexes[selector] == 0 {
                        indexes["algorithm"]
                    } else {
                        indexes[selector]
                    };
                    let unit = profile
                        .enums
                        .get("algorithmUnits")
                        .and_then(|v| v.get(index))
                        .filter(|v| v.as_str() != "INVALID")
                        .ok_or_else(|| fail("Unsupported MS3 load units"))?;
                    (
                        unit.clone(),
                        preferences["loadhigh"].as_str(),
                        Some(selector.to_owned()),
                    )
                };
                let values = array_values(
                    &decoded,
                    axis_node,
                    def,
                    &unit,
                    (&def.minimum, limit),
                    true,
                    true,
                )?;
                axes.push(Ms3Axis {
                    name: axis_name.clone(),
                    unit,
                    values: values.into_iter().map(|v| v.text).collect(),
                    definition: def.meta.clone(),
                    selector,
                });
            }
            if axes[0].values.len() != definition.columns || axes[1].values.len() != definition.rows
            {
                return Err(fail("MS3 axis/table shape mismatch"));
            }
            let values = tokens
                .chunks(definition.columns)
                .map(|row| row.iter().map(|v| v.text.clone()).collect())
                .collect();
            tables.push(Ms3Table {
                name: name.into(),
                units: units.into(),
                shape: [definition.rows, definition.columns],
                values,
                x: axes.remove(0),
                y: axes.remove(0),
                definition: definition.meta.clone(),
                export_supported: name == "veTable1" || (name == "afrTable1" && afr_mode == "AFR"),
                display_minimum: definition.minimum.clone(),
                display_maximum: maximum.into(),
                active_status: if matches!(name, "veTable2" | "veTable4")
                    && indexes["algorithm2"] == 0
                {
                    "secondary algorithm disabled"
                } else {
                    "unknown; table presence does not establish active use"
                }
                .into(),
                row_order: ROW_ORDER,
            });
            table_tokens.insert(name.into(), tokens);
        }
        Ok(Self {
            source: source.to_vec(),
            source_hash: digest(source),
            tables,
            settings,
            preferences,
            afr_mode,
            firmware: parsed.firmware,
            ini: ini.to_vec(),
            ini_hash: expected_ini_hash.into(),
            encoding: decoded.encoding,
            tokens: table_tokens,
        })
    }

    pub fn source_sha256(&self) -> &str {
        &self.source_hash
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }
    pub fn tables(&self) -> &[Ms3Table] {
        &self.tables
    }
    pub fn settings(&self) -> &BTreeMap<String, String> {
        &self.settings
    }
    pub fn display_preferences(&self) -> &BTreeMap<String, String> {
        &self.preferences
    }
    pub fn afr_display_mode(&self) -> &str {
        &self.afr_mode
    }
    pub fn firmware_info(&self) -> &str {
        &self.firmware
    }
    pub fn normalize_value(&self, table: &str, value: &str) -> Result<String> {
        let table = self
            .tables
            .iter()
            .find(|t| t.name == table)
            .filter(|t| t.export_supported)
            .ok_or_else(|| fail("Manual MS3 export supports only VE1 and AFR1 in AFR display"))?;
        let number = Exact::parse(value)?;
        within(&number, &table.display_minimum, &table.display_maximum)?;
        let raw = number.raw(-1)?;
        Ok(format!("{}.{:01}", raw / 10, raw % 10))
    }
    pub fn export(&self, expected_source_sha256: &str, edits: &[Ms3Edit]) -> Result<Ms3Export> {
        if expected_source_sha256 != self.source_hash
            || expected_source_sha256.len() != 64
            || !expected_source_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(fail(
                "Explicit lowercase MS3 source SHA256 binding required",
            ));
        }
        // Validate every edit before any byte is produced. Each edit names one
        // stored token; a cell may be edited once.
        let mut planned: BTreeMap<usize, (&Ms3Edit, &Token, String, bool, usize)> = BTreeMap::new();
        let mut targets: BTreeMap<&str, BTreeMap<usize, Exact>> = BTreeMap::new();
        for edit in edits {
            let normalized = self.normalize_value(&edit.table, &edit.value)?;
            let table = self
                .tables
                .iter()
                .find(|t| t.name == edit.table)
                .ok_or_else(|| fail("Unknown MS3 table"))?;
            if edit.row >= table.shape[0] || edit.column >= table.shape[1] {
                return Err(fail("MS3 row/column outside the XML array"));
            }
            let index = edit.row * table.shape[1] + edit.column;
            let token = &self.tokens[&edit.table][index];
            let value = Exact::parse(&normalized)?;
            let same = Exact::parse(&token.text)?.cmp(&value) == Ordering::Equal;
            let replacement = if same { token.text.clone() } else { normalized };
            if targets
                .entry(table.name.as_str())
                .or_default()
                .insert(index, value)
                .is_some()
                || planned
                    .insert(token.span.start, (edit, token, replacement, same, index))
                    .is_some()
            {
                return Err(fail("MS3 cell is edited more than once"));
            }
        }
        // Build the output from untouched source segments and replaced tokens,
        // so every byte outside the selected tokens is the original byte.
        let mut output = Vec::with_capacity(self.source.len());
        let (mut cursor, mut changed, mut change) = (0, 0, None);
        for (edit, token, replacement, same, _) in planned.values() {
            if token.span.start < cursor {
                return Err(fail("MS3 selected tokens overlap"));
            }
            output.extend_from_slice(&self.source[cursor..token.span.start]);
            let start = output.len();
            output.extend_from_slice(&self.encoding.encode(replacement));
            cursor = token.span.end;
            changed += usize::from(!same);
            change = (planned.len() == 1).then(|| Ms3Change {
                table: edit.table.clone(),
                row: edit.row,
                column: edit.column,
                original_token: token.text.clone(),
                replacement_token: replacement.clone(),
                token_start: token.span.start,
                token_end_exclusive: token.span.end,
                output_token_end_exclusive: output.len().max(start),
            });
        }
        output.extend_from_slice(&self.source[cursor..]);
        let readback = Self::parse_bound(&output, &self.ini, &self.ini_hash)?;
        if readback.settings != self.settings
            || readback.preferences != self.preferences
            || readback.afr_mode != self.afr_mode
            || readback.firmware != self.firmware
        {
            return Err(fail("MS3 independent readback identity/settings changed"));
        }
        verify_readback(&self.source, &output, &targets, changed)?;
        let receipt = Ms3Receipt {
            source_sha256: self.source_hash.clone(),
            output_sha256: digest(&output),
            ini_sha256: self.ini_hash.clone(),
            source_bytes: self.source.len(),
            output_bytes: output.len(),
            byte_identical: output == self.source,
            changed_cell_count: changed,
            bytes_outside_token_preserved: true,
            save_metadata_preserved: true,
            readback_verified: true,
            change,
            native_validation: "unverified; file parser/readback only",
        };
        Ok(Ms3Export {
            bytes: output,
            receipt,
        })
    }
}

fn verify_readback(
    before: &[u8],
    after: &[u8],
    targets: &BTreeMap<&str, BTreeMap<usize, Exact>>,
    expected_changes: usize,
) -> Result<()> {
    let left = decode(before)?;
    let right = decode(after)?;
    let left = Document::parse(&left.text)
        .map_err(|e| fail(format!("Independent MSQ source parse failed: {e}")))?;
    let right = Document::parse(&right.text)
        .map_err(|e| fail(format!("Independent MSQ output parse failed: {e}")))?;
    fn compare(
        a: Node<'_, '_>,
        b: Node<'_, '_>,
        targets: &BTreeMap<&str, BTreeMap<usize, Exact>>,
        changed: &mut usize,
    ) -> Result<()> {
        if a.node_type() != b.node_type() {
            return Err(fail("Independent MSQ node structure changed"));
        }
        if a.is_element() {
            if a.tag_name() != b.tag_name() {
                return Err(fail("Independent MSQ element identity changed"));
            }
            let attrs = |node: Node<'_, '_>| {
                node.attributes()
                    .map(|a| {
                        (
                            format!("{:?}:{}", a.namespace(), a.name()),
                            a.value().to_owned(),
                        )
                    })
                    .collect::<BTreeMap<_, _>>()
            };
            if attrs(a) != attrs(b) {
                return Err(fail("Independent MSQ attributes changed"));
            }
        }
        let selected = a
            .is_text()
            .then(|| a.parent_element())
            .flatten()
            .filter(|parent| is(*parent, "constant"))
            .and_then(|parent| parent.attribute("name"))
            .and_then(|name| targets.get(name));
        if let Some(values) = selected {
            let old = a
                .text()
                .unwrap_or("")
                .split_ascii_whitespace()
                .collect::<Vec<_>>();
            let new = b
                .text()
                .unwrap_or("")
                .split_ascii_whitespace()
                .collect::<Vec<_>>();
            if old.len() != new.len() || values.keys().any(|index| *index >= old.len()) {
                return Err(fail("Independent MSQ table length changed"));
            }
            for (i, (old, new)) in old.iter().zip(&new).enumerate() {
                if let Some(value) = values.get(&i) {
                    if Exact::parse(new)?.cmp(value) != Ordering::Equal {
                        return Err(fail("Independent MSQ selected value mismatch"));
                    }
                    *changed += usize::from(Exact::parse(old)?.cmp(value) != Ordering::Equal);
                } else if old != new {
                    return Err(fail("Independent MSQ unrelated table token changed"));
                }
            }
        } else if (!a.is_element() && !a.is_root() && a.text() != b.text())
            || a.pi().map(|p| (p.target, p.value)) != b.pi().map(|p| (p.target, p.value))
        {
            return Err(fail("Independent MSQ unrelated text/metadata changed"));
        }
        let ac = a.children().collect::<Vec<_>>();
        let bc = b.children().collect::<Vec<_>>();
        if ac.len() != bc.len() {
            return Err(fail("Independent MSQ child count changed"));
        }
        for (a, b) in ac.into_iter().zip(bc) {
            compare(a, b, targets, changed)?;
        }
        Ok(())
    }
    let mut changed = 0;
    compare(left.root(), right.root(), targets, &mut changed)?;
    if changed != expected_changes {
        return Err(fail("Independent MSQ changed-cell count mismatch"));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::fmt::Write;

    fn hash(data: &[u8]) -> String {
        format!("{:x}", Sha256::digest(data))
    }

    pub(crate) fn fixture(lambda: bool) -> (Vec<u8>, Vec<u8>) {
        let mut ini = String::from("[Constants]\npageIdentifier = ");
        ini.push_str(
            &(0..19)
                .map(|i| format!("\"\\x{i:02x}\""))
                .collect::<Vec<_>>()
                .join(","),
        );
        ini.push_str("\nalgorithm=bits,U08,0,[0:2],\"Speed Density\",\"Alpha-N\",\"INVALID\"\nalgorithm2=bits,U08,0,[0:2],\"Disabled\",\"Speed Density\",\"INVALID\"\nafrload=bits,U08,0,[0:2],\"Same as primary\",\"Speed Density\",\"INVALID\"\n[PcVariables]\nalgorithmUnits=bits,U08,[0:2],\"kPa\",\"%\",\"INVALID\"\nvehigh=scalar,F32,\"%\",1,0,0,600,0\nrpmhigh=scalar,F32,\"rpm\",1,0,0,20000,0\nloadhigh=scalar,F32,\"kPa\",1,0,0,1000,0\n");
        let mut pages: Vec<String> = vec![String::new(); 19];
        pages[0].push_str("<constant name=\"algorithm\">\"Speed Density\"</constant><constant name=\"algorithm2\">\"Disabled\"</constant><constant name=\"afrload\">\"Same as primary\"</constant>");
        let mut editors = String::from("[TableEditor]\n");
        for (i, name) in TABLE_NAMES.iter().enumerate() {
            let ve = name.starts_with("ve");
            let size = if ve { 16 } else { 12 };
            let unit = if ve {
                "%"
            } else if lambda {
                "Lambda"
            } else {
                "AFR"
            };
            let (scale, digits) = if !ve && lambda {
                ("0.001", 3)
            } else {
                ("0.1", 1)
            };
            let (minimum, maximum) = if ve {
                ("0", "255")
            } else if lambda {
                ("0.5", "2")
            } else {
                ("1", "25")
            };
            let (prefix, number) = (if ve { 'f' } else { 'a' }, name.chars().last().unwrap());
            let x = format!("{prefix}rpm_table{number}");
            let y = format!("{prefix}map_table{number}");
            writeln!(ini, "[Constants]\npage={}\n{name}=array,{},0,[{size}x{size}],\"{unit}\",{scale},0,{minimum},{maximum},{digits}\n{x}=array,U16,512,[{size}],\"rpm\",1,0,0,20000,0\n{y}=array,U16,544,[{size}],{{ algorithmUnits }},1,0,0,1000,0", i+7, if ve || lambda { "U16" } else { "U08" }).unwrap();
            let values = (0..size)
                .flat_map(|r| {
                    (0..size).map(move |c| {
                        if !ve && lambda {
                            format!("1.{:03}", r * 10 + c)
                        } else {
                            let raw = if ve {
                                420 + r * 100 + c
                            } else {
                                140 + r * 3 + c
                            };
                            format!("{}.{:01}", raw / 10, raw % 10)
                        }
                    })
                })
                .collect::<Vec<_>>()
                .join(" ");
            write!(pages[i+6], "<constant name=\"{name}\" rows=\"{size}\" cols=\"{size}\" digits=\"{digits}\" units=\"{unit}\">{values}</constant>").unwrap();
            for (axis, units, values) in [
                (
                    &x,
                    "rpm",
                    (0..size)
                        .map(|n| (500 + n * 300).to_string())
                        .collect::<Vec<_>>(),
                ),
                (
                    &y,
                    "kPa",
                    (0..size)
                        .map(|n| (15 + n * 10).to_string())
                        .collect::<Vec<_>>(),
                ),
            ] {
                write!(pages[i+6],"<constant name=\"{axis}\" rows=\"{size}\" cols=\"1\" digits=\"0\" units=\"{units}\">{}</constant>",values.join(" ")).unwrap();
            }
            writeln!(
                editors,
                "table={name}Editor\nxBins={x}\nyBins={y}\nzBins={name}"
            )
            .unwrap();
        }
        ini.push_str(&editors);
        let mut xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<msq xmlns=\"{NAMESPACE}\"><bibliography author=\"SYNTHETIC\" writeDate=\"untouched\"/><versionInfo fileFormat=\"5.0\" signature=\"{SIGNATURE}\" nPages=\"19\" firmwareInfo=\"MS3+1.4.0+release+++++20150709+synthetic\"/><page><pcVariable name=\"vehigh\" units=\"%\">255</pcVariable><pcVariable name=\"rpmhigh\" units=\"rpm\">10000</pcVariable><pcVariable name=\"loadhigh\" units=\"kPa\">400</pcVariable><pcVariable name=\"tsVehicleWeight\">3450.0</pcVariable></page>"
        );
        for (i, page) in pages.iter().enumerate() {
            write!(xml, "<page number=\"{i}\" size=\"1024\">{page}</page>").unwrap();
        }
        xml.push_str("</msq>");
        (xml.into_bytes(), ini.into_bytes())
    }

    pub(crate) fn trusted(source: &[u8], ini: &[u8]) -> Result<Ms3Document> {
        Ms3Document::parse_bound(source, ini, &hash(ini))
    }

    #[test]
    fn six_exact_tables_and_noop_preserve_every_original_byte() {
        let (source, ini) = fixture(false);
        let doc = trusted(&source, &ini).unwrap();
        assert_eq!(doc.tables().len(), 6);
        assert_eq!(doc.tables()[0].values[0][0], "42.0");
        assert_eq!(doc.tables()[0].x.values[0], "500");
        assert_eq!(doc.tables()[0].y.unit, "kPa");
        let output = doc.export(doc.source_sha256(), &[]).unwrap();
        assert_eq!(output.bytes, source);
        assert!(output.receipt.readback_verified);
        assert_eq!(output.receipt.changed_cell_count, 0);
    }

    #[test]
    fn one_cell_splice_preserves_source_pc_settings_and_review_binding() {
        let (source, ini) = fixture(false);
        let doc = trusted(&source, &ini).unwrap();
        let edit = Ms3Edit {
            table: "veTable1".into(),
            row: 0,
            column: 0,
            value: "42.1".into(),
        };
        let output = doc.export(doc.source_sha256(), &[edit]).unwrap();
        let change = output.receipt.change.as_ref().unwrap();
        assert_eq!(
            &output.bytes[..change.token_start],
            &source[..change.token_start]
        );
        assert_eq!(
            &output.bytes[change.output_token_end_exclusive..],
            &source[change.token_end_exclusive..]
        );
        assert!(String::from_utf8_lossy(&output.bytes).contains("tsVehicleWeight"));
        assert_eq!(output.receipt.changed_cell_count, 1);
        assert!(doc.export(&"0".repeat(64), &[]).is_err());
    }

    #[test]
    fn production_rejects_invented_ini_and_unsupported_firmware() {
        let (source, ini) = fixture(false);
        assert!(Ms3Document::parse(&source, &ini).is_err());
        let pro = String::from_utf8(source.clone())
            .unwrap()
            .replace("MS3+1.4.0", "MS3Pro+1.4.0");
        assert!(trusted(pro.as_bytes(), &ini).is_err());
        let wrong = String::from_utf8(source)
            .unwrap()
            .replace("20150709", "20150710");
        assert!(trusted(wrong.as_bytes(), &ini).is_err());
    }

    #[test]
    fn exact_tenths_never_round_off_grid_and_only_one_supported_cell_exports() {
        let (source, ini) = fixture(false);
        let doc = trusted(&source, &ini).unwrap();
        assert_eq!(doc.normalize_value("veTable1", "1.00e1").unwrap(), "10.0");
        assert!(
            doc.normalize_value("veTable1", "42.100000000000000000000000001")
                .is_err()
        );
        assert!(doc.normalize_value("veTable1", "NaN").is_err());
        assert!(doc.normalize_value("veTable1", "256").is_err());
        let edit = Ms3Edit {
            table: "veTable1".into(),
            row: 0,
            column: 0,
            value: "42.1".into(),
        };
        assert!(
            doc.export(doc.source_sha256(), &[edit.clone(), edit])
                .is_err()
        );
        assert!(doc.normalize_value("veTable2", "42.1").is_err());
        let (source, ini) = fixture(true);
        let lambda = trusted(&source, &ini).unwrap();
        assert_eq!(lambda.afr_display_mode(), "Lambda");
        assert!(!lambda.tables()[4].export_supported);
        assert!(lambda.normalize_value("afrTable1", "1.001").is_err());
    }

    #[test]
    fn several_cells_in_two_tables_change_only_their_own_tokens() {
        let (source, ini) = fixture(false);
        let doc = trusted(&source, &ini).unwrap();
        let edit = |table: &str, row, column, value: &str| Ms3Edit {
            table: table.into(),
            row,
            column,
            value: value.into(),
        };
        let edits = [
            edit("veTable1", 2, 3, "61.5"),
            edit("afrTable1", 0, 0, "13.2"),
            edit("veTable1", 0, 0, "42.0"),
            edit("veTable1", 15, 15, "99.9"),
        ];
        let output = doc.export(doc.source_sha256(), &edits).unwrap();
        assert_eq!(
            output.receipt.changed_cell_count, 3,
            "42.0 is the stored value"
        );
        assert!(output.receipt.change.is_none());
        let reopened = trusted(&output.bytes, &ini).unwrap();
        for (before, after) in doc.tables().iter().zip(reopened.tables()) {
            for (row, values) in before.values.iter().enumerate() {
                for (column, value) in values.iter().enumerate() {
                    let expected = edits
                        .iter()
                        .find(|e| e.table == before.name && e.row == row && e.column == column)
                        .map_or(value.as_str(), |e| e.value.as_str());
                    assert_eq!(after.values[row][column], expected);
                }
            }
            assert_eq!(before.x, after.x);
            assert_eq!(before.y, after.y);
        }
        assert_eq!(reopened.settings(), doc.settings());
        // Undoing the three changes gives back the original file exactly.
        let back = [
            edit("veTable1", 2, 3, &doc.tables()[0].values[2][3]),
            edit("afrTable1", 0, 0, &doc.tables()[4].values[0][0]),
            edit("veTable1", 15, 15, &doc.tables()[0].values[15][15]),
        ];
        let restored = reopened.export(reopened.source_sha256(), &back).unwrap();
        assert_eq!(restored.bytes, source);
    }

    #[test]
    fn malformed_sources_fail_after_a_known_good_six_table_case() {
        let (source, ini) = fixture(false);
        trusted(&source, &ini).unwrap();
        let original = String::from_utf8(source).unwrap();
        let cases = [
            original.replacen(
                "<msq ",
                "<!DOCTYPE msq [<!ENTITY x SYSTEM 'file:///never-read'>]><msq ",
                1,
            ),
            original.replace(NAMESPACE, "urn:unsupported"),
            original.replace("nPages=\"19\"", "nPages=\"18\""),
            original.replace("number=\"18\"", "number=\"17\""),
            original.replace("name=\"veTable4\"", "name=\"veTable3\""),
            original.replacen("rows=\"16\"", "rows=\"15\"", 1),
            original.replacen("42.0 42.1", "42.01 42.1", 1),
            original.replacen("42.0 42.1", "4&#50;.0 42.1", 1),
            original.replacen("500 800", "500 500", 1),
            original.replacen("units=\"rpm\"", "units=\"Hz\"", 1),
            original.replacen(
                "<pcVariable name=\"vehigh\"",
                "<pcVariable name=\"vehigh\" units=\"rpm\"",
                1,
            ),
        ];
        for (index, invalid) in cases.iter().enumerate() {
            assert!(
                trusted(invalid.as_bytes(), &ini).is_err(),
                "malformed case {index}"
            );
        }
        assert!(trusted(&vec![b' '; 16 * 1024 * 1024 + 1], &ini).is_err());
        assert!(trusted(b"", &ini).is_err());
    }

    #[test]
    fn original_encoding_and_byte_spans_survive_latin1_utf8_and_utf16_exports() {
        let (source, ini) = fixture(false);
        let original = String::from_utf8(source)
            .unwrap()
            .replace("author=\"SYNTHETIC\"", "author=\"SYNTHETIC °C\"");
        for encoding in [
            Encoding::Utf8,
            Encoding::Latin1,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
        ] {
            let declaration = match encoding {
                Encoding::Utf8 => "UTF-8",
                Encoding::Latin1 => "ISO-8859-1",
                _ => "UTF-16",
            };
            let text =
                original.replace("encoding=\"UTF-8\"", &format!("encoding=\"{declaration}\""));
            let source = match encoding {
                Encoding::Utf8 => text.into_bytes(),
                Encoding::Latin1 => text
                    .chars()
                    .map(|c| u8::try_from(u32::from(c)).unwrap())
                    .collect(),
                Encoding::Utf16Le => [
                    vec![0xff, 0xfe],
                    text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                ]
                .concat(),
                Encoding::Utf16Be => [
                    vec![0xfe, 0xff],
                    text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                ]
                .concat(),
            };
            let doc = trusted(&source, &ini).unwrap();
            assert_eq!(doc.export(doc.source_sha256(), &[]).unwrap().bytes, source);
            let result = doc
                .export(
                    doc.source_sha256(),
                    &[Ms3Edit {
                        table: "veTable1".into(),
                        row: 0,
                        column: 0,
                        value: "42.1".into(),
                    }],
                )
                .unwrap();
            let change = result.receipt.change.unwrap();
            assert_eq!(
                &result.bytes[..change.token_start],
                &source[..change.token_start]
            );
            assert_eq!(
                &result.bytes[change.output_token_end_exclusive..],
                &source[change.token_end_exclusive..]
            );
            assert_eq!(
                &source[change.token_start..change.token_end_exclusive],
                encoding.encode("42.0")
            );
            assert_eq!(
                &result.bytes[change.token_start..change.output_token_end_exclusive],
                encoding.encode("42.1")
            );
        }
    }

    #[test]
    fn zero_exponents_and_long_precision_values_never_expand_or_round() {
        let (source, ini) = fixture(false);
        let source = String::from_utf8(source)
            .unwrap()
            .replacen("42.0 42.1", "0e1000000000 42.1", 1)
            .into_bytes();
        let doc = trusted(&source, &ini).unwrap();
        assert_eq!(doc.tables()[0].values[0][0], "0e1000000000");
        assert_eq!(
            doc.normalize_value("veTable1", "0e1000000000").unwrap(),
            "0.0"
        );
        let exported = doc
            .export(
                doc.source_sha256(),
                &[Ms3Edit {
                    table: "veTable1".into(),
                    row: 0,
                    column: 0,
                    value: "0".into(),
                }],
            )
            .unwrap();
        assert_eq!(exported.bytes, source);
        assert_eq!(exported.receipt.changed_cell_count, 0);
        for invalid in [
            "1e1000000000",
            "1e-1000000000",
            "-0.1",
            "255.00000000000000000000000000000001",
            "42.09999999999999999999999999999",
        ] {
            assert!(
                doc.normalize_value("veTable1", invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn only_hash_bound_selected_ini_declarations_are_interpreted() {
        let (source, mut ini) = fixture(false);
        // Unrelated UI expressions are not part of the numeric definition seam.
        ini.extend_from_slice(b"\n[UiDialogs]\nhelp = { opaque unrelated GUI expression\n");
        let doc = trusted(&source, &ini).unwrap();
        assert_eq!(doc.tables()[0].x.selector, None);
        assert_eq!(doc.tables()[0].y.selector.as_deref(), Some("algorithm"));
    }
}
