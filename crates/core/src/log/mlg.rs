//! Offline scalar MLG v1, pinned to the exact non-Pro MS3 1.4.0 log identity.
//! Record-clock ticks and optional logged Time values remain separate evidence.
use super::{LogError, error};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::HashSet,
    fs::{File, Metadata, OpenOptions},
    io::Read,
    path::Path,
    sync::Arc,
};
use unicode_general_category::{GeneralCategory, get_general_category};

pub const MAX_MLG_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_INFO_BYTES: usize = 1024 * 1024;
pub const FIRMWARE_SIGNATURE: &str = "MS3 Format 0523.15 ";
pub const FIRMWARE_INFO: &str =
    "MS3 Format 0523.15 : MS3 1.4.0 release     20150709 19:51BST (c) JSM/KC ********";
const WIDTHS: [usize; 8] = [1, 1, 2, 2, 4, 4, 8, 4];
const TYPES: [&str; 8] = ["U08", "S08", "U16", "S16", "U32", "S32", "S64", "F32"];
const STYLES: [&str; 8] = [
    "Float",
    "Hex",
    "bits",
    "Date",
    "On/Off",
    "Yes/No",
    "High/Low",
    "Active/Inactive",
];

/// Exact scalar integers are decimal text, including integral engineering
/// transforms above i64/i128 or binary64's exact-integer range. Float values
/// retain the legacy binary64 (raw + transform) * scale operation order.
#[derive(Debug, Clone, PartialEq)]
pub enum MlgNumber {
    Integer(String),
    Float(f64),
}
impl MlgNumber {
    pub fn literal(&self) -> String {
        match self {
            Self::Integer(value) => value.clone(),
            Self::Float(value) => value.to_string(),
        }
    }
    /// Display approximation only; the Integer literal remains authoritative.
    pub fn approximate(&self) -> f64 {
        match self {
            Self::Integer(value) => value.parse().expect("bounded exact MLG integer"),
            Self::Float(value) => *value,
        }
    }
    fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Integer(a), Self::Integer(b)) => integer_compare(a, b),
            _ => self
                .approximate()
                .partial_cmp(&other.approximate())
                .expect("validated finite values"),
        }
    }
    fn difference(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Integer(a), Self::Integer(b)) => Self::Integer(integer_add(a, &negate(b))),
            _ => Self::Float(self.approximate() - other.approximate()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MlgChannel {
    pub index: usize,
    pub name: String,
    pub units: String,
    pub type_code: u8,
    pub storage_type: &'static str,
    pub storage_width_bytes: usize,
    pub descriptor_offset: usize,
    pub payload_offset: usize,
    pub display_style_code: u8,
    pub display_style: &'static str,
    pub scale: f64,
    pub transform: f64,
    pub display_digits: i8,
    pub sample_count: usize,
    pub raw_minimum: Option<MlgNumber>,
    pub raw_maximum: Option<MlgNumber>,
    pub minimum: Option<MlgNumber>,
    pub maximum: Option<MlgNumber>,
    pub first: Option<MlgNumber>,
    pub last: Option<MlgNumber>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct MlgHeader {
    pub version: u16,
    pub epoch_seconds: Option<u32>,
    pub info_offset: usize,
    pub data_offset: usize,
    pub record_payload_bytes: usize,
    pub info_text: String,
    pub firmware_signature: &'static str,
    pub firmware_info: &'static str,
}
#[derive(Debug, Clone, PartialEq)]
pub struct MlgCounter {
    pub first: Option<u8>,
    pub last: Option<u8>,
    pub block_count: usize,
    pub non_unit_steps: usize,
    pub observed_255_to_0_steps: usize,
}
#[derive(Debug, Clone, PartialEq)]
pub struct MlgRecordClock {
    pub first_tick: Option<u16>,
    pub last_tick: Option<u16>,
    pub observed_decreases: usize,
    /// Tick resolution only. No wraps, resets, elapsed duration or sensor timing
    /// are inferred from this 16-bit field.
    pub seconds_per_tick_numerator: u32,
    pub seconds_per_tick_denominator: u32,
}
#[derive(Debug, Clone, PartialEq)]
pub struct MlgTimeSummary {
    pub channel_index: Option<usize>,
    pub first: Option<MlgNumber>,
    pub last: Option<MlgNumber>,
    pub monotonic_nondecreasing: Option<bool>,
    pub strictly_increasing: Option<bool>,
    pub backward_steps: usize,
    pub duplicate_steps: usize,
    pub step_minimum: Option<MlgNumber>,
    pub step_maximum: Option<MlgNumber>,
    /// Explicit Time channel, exact units s, at least two strictly increasing
    /// values. This establishes an exported coordinate, not ECU acquisition time.
    pub usable_as_monotonic_seconds: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct MlgLoggedTime {
    pub channel_index: usize,
    pub value: MlgNumber,
    pub units: String,
}
#[derive(Debug, Clone, PartialEq)]
pub struct MlgRow {
    pub index: usize,
    pub file_offset: usize,
    pub counter: u8,
    pub record_clock_tick: u16,
    /// Vector positions are exact descriptor indexes; no semantic remapping.
    pub raw_values: Vec<MlgNumber>,
    pub values: Vec<MlgNumber>,
    pub logged_time: Option<MlgLoggedTime>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct MlgMarker {
    pub file_offset: usize,
    pub before_sample: usize,
    pub counter: u8,
    pub record_clock_tick: u16,
    pub message: String,
}

/// Full immutable source plus offset indexes, never a reconstructed common
/// sampling grid. A document escapes only after every frame/checksum validates.
#[derive(Debug, Clone)]
pub struct MlgDocument {
    source: Arc<[u8]>,
    source_name: String,
    source_hash: String,
    header: MlgHeader,
    channels: Vec<MlgChannel>,
    rows: Vec<u32>,
    markers: Vec<(u32, u32)>,
    counter: MlgCounter,
    clock: MlgRecordClock,
    time: MlgTimeSummary,
}
impl MlgDocument {
    pub fn from_bytes(source: &[u8], name: impl Into<String>) -> Result<Self, LogError> {
        Self::from_bytes_with(source, name, &|| false)
    }
    pub fn from_bytes_with(
        source: &[u8],
        name: impl Into<String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, LogError> {
        cancel(cancelled)?;
        if source.len() > MAX_MLG_BYTES {
            return Err(failure("MLG_LIMIT", "MLG input exceeds 128 MiB"));
        }
        parse(Arc::from(source), name.into(), cancelled)
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }
    pub fn source_name(&self) -> &str {
        &self.source_name
    }
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn header(&self) -> &MlgHeader {
        &self.header
    }
    pub fn channels(&self) -> &[MlgChannel] {
        &self.channels
    }
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }
    pub fn marker_count(&self) -> usize {
        self.markers.len()
    }
    pub fn counter(&self) -> &MlgCounter {
        &self.counter
    }
    pub fn record_clock(&self) -> &MlgRecordClock {
        &self.clock
    }
    pub fn time(&self) -> &MlgTimeSummary {
        &self.time
    }
    /// Decode one descriptor without allocating the other channels in its row.
    pub fn value_at(&self, row_index: usize, channel_index: usize) -> Option<MlgNumber> {
        let at = *self.rows.get(row_index)? as usize;
        let channel = self.channels.get(channel_index)?;
        Some(
            scalar(&self.source, at + 4, channel)
                .expect("fully validated immutable MLG")
                .1,
        )
    }
    /// Return that descriptor's exact stored integer or binary32 value.
    pub fn raw_value_at(&self, row_index: usize, channel_index: usize) -> Option<MlgNumber> {
        let at = *self.rows.get(row_index)? as usize;
        let channel = self.channels.get(channel_index)?;
        Some(
            scalar(&self.source, at + 4, channel)
                .expect("fully validated immutable MLG")
                .0,
        )
    }
    /// Native source offset, frame counter and literal 16-bit tick; no unwrapping.
    pub fn row_locator(&self, row_index: usize) -> Option<(usize, u8, u16)> {
        let at = *self.rows.get(row_index)? as usize;
        Some((at, self.source[at + 1], be16(&self.source, at + 2)))
    }
    pub fn row(&self, index: usize) -> Option<MlgRow> {
        let at = *self.rows.get(index)? as usize;
        let mut raw_values = Vec::with_capacity(self.channels.len());
        let mut values = Vec::with_capacity(self.channels.len());
        for channel in &self.channels {
            let (raw, value) =
                scalar(&self.source, at + 4, channel).expect("fully validated immutable MLG");
            raw_values.push(raw);
            values.push(value);
        }
        let logged_time = self.time.channel_index.map(|channel_index| MlgLoggedTime {
            channel_index,
            value: values[channel_index].clone(),
            units: self.channels[channel_index].units.clone(),
        });
        Some(MlgRow {
            index,
            file_offset: at,
            counter: self.source[at + 1],
            record_clock_tick: be16(&self.source, at + 2),
            raw_values,
            values,
            logged_time,
        })
    }
    pub fn marker(&self, index: usize) -> Option<MlgMarker> {
        let (at, before_sample) = *self.markers.get(index)?;
        let at = at as usize;
        Some(MlgMarker {
            file_offset: at,
            before_sample: before_sample as usize,
            counter: self.source[at + 1],
            record_clock_tick: be16(&self.source, at + 2),
            message: text(&self.source[at + 4..at + 54], true, true).expect("validated marker"),
        })
    }
}

fn failure(code: &'static str, message: impl Into<String>) -> LogError {
    error(code, None, None, message)
}
fn structure(message: impl Into<String>) -> LogError {
    failure("MLG_STRUCTURE", message)
}
fn cancel(cancelled: &dyn Fn() -> bool) -> Result<(), LogError> {
    if cancelled() {
        Err(failure(
            "MLG_CANCELLED",
            "MLG read cancelled; no document published",
        ))
    } else {
        Ok(())
    }
}
fn be16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes(bytes[at..at + 2].try_into().expect("checked region"))
}
fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().expect("checked region"))
}
fn float(bytes: &[u8], at: usize) -> f64 {
    f64::from(f32::from_bits(be32(bytes, at)))
}
fn printable(c: char) -> bool {
    c == ' '
        || !matches!(
            get_general_category(c),
            GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::PrivateUse
                | GeneralCategory::Surrogate
                | GeneralCategory::Unassigned
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
                | GeneralCategory::SpaceSeparator
        )
}
fn text(field: &[u8], empty: bool, multiline: bool) -> Result<String, LogError> {
    let end = field
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| structure("text requires NUL termination"))?;
    if field[end..].iter().any(|&b| b != 0) {
        return Err(structure("text has nonzero bytes after its terminator"));
    }
    let value = std::str::from_utf8(&field[..end])
        .map_err(|_| structure("MLG text is not strict UTF-8"))?;
    if (!empty && value.is_empty())
        || value
            .chars()
            .any(|c| !printable(c) && !(multiline && matches!(c, '\r' | '\n' | '\t')))
    {
        return Err(structure(
            "MLG text is empty or contains unsupported nonprinting characters",
        ));
    }
    Ok(value.to_owned())
}
fn firmware(info: &str) -> Result<(), LogError> {
    let mut candidates = Vec::new();
    for line in info.split(['\r', '\n']) {
        let probe = line.trim_start_matches([' ', '\t']);
        let probe = probe.strip_prefix('"').unwrap_or(probe);
        if probe.starts_with("MS") || probe.starts_with("MegaSquirt") {
            let identity = if line.starts_with('"') {
                line.strip_prefix('"')
                    .and_then(|line| line.strip_suffix('"'))
                    .ok_or_else(|| failure("MLG_FIRMWARE", "malformed quoted firmware identity"))?
            } else {
                line
            };
            candidates.push(identity);
        }
    }
    if candidates != [FIRMWARE_INFO] {
        return Err(failure(
            "MLG_FIRMWARE",
            "requires one exact non-Pro MS3 Format 0523.15 / MS3 1.4.0 release20150709 identity",
        ));
    }
    Ok(())
}

fn parse(
    source: Arc<[u8]>,
    name: String,
    cancelled: &dyn Fn() -> bool,
) -> Result<MlgDocument, LogError> {
    cancel(cancelled)?;
    if source.len() < 22 || source.get(..6) != Some(b"MLVLG\0") {
        return Err(structure("truncated or invalid MLVLG header"));
    }
    if source.len() > MAX_MLG_BYTES || name.len() > 65536 {
        return Err(failure("MLG_LIMIT", "MLG source or name exceeds its bound"));
    }
    if be16(&source, 6) != 1 {
        return Err(structure("only MLG format version 1 is supported"));
    }
    let epoch = be32(&source, 8);
    let info_offset = usize::from(be16(&source, 12));
    let data_offset = be32(&source, 14) as usize;
    let width = usize::from(be16(&source, 18));
    let count = usize::from(be16(&source, 20));
    let descriptor_end = 22 + count * 55;
    if count == 0
        || width == 0
        || info_offset != descriptor_end
        || info_offset >= data_offset
        || data_offset > source.len()
    {
        return Err(structure(
            "invalid descriptor, info or data boundaries; header extensions are unsupported",
        ));
    }
    if data_offset - info_offset > MAX_INFO_BYTES {
        return Err(failure("MLG_LIMIT", "MLG info metadata exceeds 1 MiB"));
    }
    let info_text = text(&source[info_offset..data_offset], true, true)?;
    firmware(&info_text)?;
    let mut names = HashSet::new();
    let mut channels = Vec::with_capacity(count);
    let mut payload_offset = 0;
    let mut time_index = None;
    for index in 0..count {
        cancel(cancelled)?;
        let at = 22 + index * 55;
        let kind = source[at] as usize;
        if kind >= WIDTHS.len() {
            return Err(structure(
                "only eight scalar descriptor types are supported; bit fields are unavailable",
            ));
        }
        let name = text(&source[at + 1..at + 35], false, false)?;
        let units = text(&source[at + 35..at + 45], true, false)?;
        if !names.insert(name.clone()) {
            return Err(structure("duplicate exact MLG channel name"));
        }
        let style = source[at + 45] as usize;
        if style >= STYLES.len() {
            return Err(structure("unknown descriptor display style"));
        }
        let scale = float(&source, at + 46);
        let transform = float(&source, at + 50);
        if !scale.is_finite() || !transform.is_finite() {
            return Err(structure("nonfinite descriptor scale or transform"));
        }
        if name == "Time" {
            time_index = Some(index);
        }
        channels.push(MlgChannel {
            index,
            name,
            units,
            type_code: kind as u8,
            storage_type: TYPES[kind],
            storage_width_bytes: WIDTHS[kind],
            descriptor_offset: at,
            payload_offset,
            display_style_code: style as u8,
            display_style: STYLES[style],
            scale,
            transform,
            display_digits: source[at + 54] as i8,
            sample_count: 0,
            raw_minimum: None,
            raw_maximum: None,
            minimum: None,
            maximum: None,
            first: None,
            last: None,
        });
        payload_offset += WIDTHS[kind];
    }
    if payload_offset != width {
        return Err(structure(
            "record payload width differs from scalar descriptors",
        ));
    }
    let mut document = MlgDocument {
        source,
        source_name: name,
        source_hash: String::new(),
        header: MlgHeader {
            version: 1,
            epoch_seconds: (epoch != 0).then_some(epoch),
            info_offset,
            data_offset,
            record_payload_bytes: width,
            info_text,
            firmware_signature: FIRMWARE_SIGNATURE,
            firmware_info: FIRMWARE_INFO,
        },
        channels,
        rows: Vec::new(),
        markers: Vec::new(),
        counter: MlgCounter {
            first: None,
            last: None,
            block_count: 0,
            non_unit_steps: 0,
            observed_255_to_0_steps: 0,
        },
        clock: MlgRecordClock {
            first_tick: None,
            last_tick: None,
            observed_decreases: 0,
            seconds_per_tick_numerator: 1,
            seconds_per_tick_denominator: 100000,
        },
        time: MlgTimeSummary {
            channel_index: time_index,
            first: None,
            last: None,
            monotonic_nondecreasing: None,
            strictly_increasing: None,
            backward_steps: 0,
            duplicate_steps: 0,
            step_minimum: None,
            step_maximum: None,
            usable_as_monotonic_seconds: false,
        },
    };
    let mut at = data_offset;
    while at < document.source.len() {
        cancel(cancelled)?;
        let remaining = document.source.len() - at;
        if remaining < 4 {
            return Err(structure("truncated frame header"));
        }
        let block_type = document.source[at];
        let counter = document.source[at + 1];
        let tick = be16(&document.source, at + 2);
        let next = match block_type {
            0 => {
                if remaining < width + 5 {
                    return Err(structure("truncated sample payload or checksum"));
                }
                let checksum = document.source[at + 4..at + 4 + width]
                    .iter()
                    .copied()
                    .fold(0_u8, u8::wrapping_add);
                if checksum != document.source[at + 4 + width] {
                    return Err(failure("MLG_CHECKSUM", "invalid sample payload checksum"));
                }
                for channel in &mut document.channels {
                    let (raw, value) = scalar(&document.source, at + 4, channel)?;
                    update_range(&mut channel.raw_minimum, &mut channel.raw_maximum, &raw);
                    update_range(&mut channel.minimum, &mut channel.maximum, &value);
                    if channel.first.is_none() {
                        channel.first = Some(value.clone());
                    }
                    channel.last = Some(value.clone());
                    channel.sample_count += 1;
                    if time_index == Some(channel.index) {
                        if let Some(previous) = &document.time.last {
                            match value.compare(previous) {
                                Ordering::Less => document.time.backward_steps += 1,
                                Ordering::Equal => document.time.duplicate_steps += 1,
                                Ordering::Greater => {}
                            }
                            let step = value.difference(previous);
                            update_range(
                                &mut document.time.step_minimum,
                                &mut document.time.step_maximum,
                                &step,
                            );
                        } else {
                            document.time.first = Some(value.clone());
                        }
                        document.time.last = Some(value);
                    }
                }
                document.rows.push(at as u32);
                at + width + 5
            }
            1 => {
                if remaining < 54 {
                    return Err(structure("truncated marker block"));
                }
                text(&document.source[at + 4..at + 54], true, true)?;
                document
                    .markers
                    .push((at as u32, document.rows.len() as u32));
                at + 54
            }
            _ => return Err(structure("unknown MLG block type")),
        };
        if let Some(last) = document.counter.last {
            document.counter.non_unit_steps += usize::from(counter.wrapping_sub(last) != 1);
            document.counter.observed_255_to_0_steps += usize::from(last == 255 && counter == 0);
        } else {
            document.counter.first = Some(counter);
        }
        if let Some(last) = document.clock.last_tick {
            document.clock.observed_decreases += usize::from(tick < last);
        } else {
            document.clock.first_tick = Some(tick);
        }
        document.counter.last = Some(counter);
        document.counter.block_count += 1;
        document.clock.last_tick = Some(tick);
        at = next;
    }
    if let Some(time_index) = time_index.filter(|_| !document.rows.is_empty()) {
        document.time.monotonic_nondecreasing = Some(document.time.backward_steps == 0);
        if document.rows.len() > 1 {
            let increasing =
                document.time.backward_steps == 0 && document.time.duplicate_steps == 0;
            document.time.strictly_increasing = Some(increasing);
            document.time.usable_as_monotonic_seconds =
                increasing && document.channels[time_index].units == "s";
        }
    }
    let mut hash = Sha256::new();
    for chunk in document.source.chunks(64 * 1024) {
        cancel(cancelled)?;
        hash.update(chunk);
    }
    document.source_hash = format!("{:x}", hash.finalize());
    Ok(document)
}

fn update_range(
    minimum: &mut Option<MlgNumber>,
    maximum: &mut Option<MlgNumber>,
    value: &MlgNumber,
) {
    if minimum
        .as_ref()
        .is_none_or(|old| value.compare(old) == Ordering::Less)
    {
        *minimum = Some(value.clone());
    }
    if maximum
        .as_ref()
        .is_none_or(|old| value.compare(old) == Ordering::Greater)
    {
        *maximum = Some(value.clone());
    }
}
fn scalar(
    source: &[u8],
    payload: usize,
    channel: &MlgChannel,
) -> Result<(MlgNumber, MlgNumber), LogError> {
    let at = payload + channel.payload_offset;
    let bytes = &source[at..at + channel.storage_width_bytes];
    let integer = match channel.type_code {
        0 => Some(i64::from(bytes[0])),
        1 => Some(i64::from(bytes[0] as i8)),
        2 => Some(i64::from(u16::from_be_bytes(
            bytes.try_into().expect("width"),
        ))),
        3 => Some(i64::from(i16::from_be_bytes(
            bytes.try_into().expect("width"),
        ))),
        4 => Some(i64::from(u32::from_be_bytes(
            bytes.try_into().expect("width"),
        ))),
        5 => Some(i64::from(i32::from_be_bytes(
            bytes.try_into().expect("width"),
        ))),
        6 => Some(i64::from_be_bytes(bytes.try_into().expect("width"))),
        7 => None,
        _ => unreachable!("validated descriptor"),
    };
    if let Some(value) = integer {
        let raw = MlgNumber::Integer(value.to_string());
        if channel.transform.fract() == 0.0 && channel.scale.fract() == 0.0 {
            let added = integer_add(&value.to_string(), &format!("{:.0}", channel.transform));
            return Ok((
                raw,
                MlgNumber::Integer(integer_multiply(&added, &format!("{:.0}", channel.scale))),
            ));
        }
        let engineering = (value as f64 + channel.transform) * channel.scale;
        if !engineering.is_finite() {
            return Err(structure("nonfinite engineering value"));
        }
        return Ok((raw, MlgNumber::Float(engineering)));
    }
    let value = f64::from(f32::from_be_bytes(bytes.try_into().expect("width")));
    let engineering = (value + channel.transform) * channel.scale;
    if !value.is_finite() || !engineering.is_finite() {
        return Err(structure("nonfinite raw or engineering value"));
    }
    Ok((MlgNumber::Float(value), MlgNumber::Float(engineering)))
}

fn canonical_integer(value: &str) -> (bool, &str) {
    let negative = value.starts_with('-');
    let digits = value.trim_start_matches('-').trim_start_matches('0');
    if digits.is_empty() {
        (false, "0")
    } else {
        (negative, digits)
    }
}
fn negate(value: &str) -> String {
    let (negative, digits) = canonical_integer(value);
    if digits == "0" || negative {
        digits.to_owned()
    } else {
        format!("-{digits}")
    }
}
fn magnitude(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}
fn integer_compare(a: &str, b: &str) -> Ordering {
    let (an, a) = canonical_integer(a);
    let (bn, b) = canonical_integer(b);
    match (an, bn) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (true, true) => magnitude(b, a),
        _ => magnitude(a, b),
    }
}
fn integer_add(a: &str, b: &str) -> String {
    let (an, a) = canonical_integer(a);
    let (bn, b) = canonical_integer(b);
    let (left, right, subtract, negative) = if an == bn {
        if magnitude(a, b) == Ordering::Less {
            (b, a, false, an)
        } else {
            (a, b, false, an)
        }
    } else if magnitude(a, b) != Ordering::Less {
        (a, b, true, an)
    } else {
        (b, a, true, bn)
    };
    let mut output = Vec::new();
    let mut carry = 0_i16;
    let mut other = right.bytes().rev();
    for digit in left.bytes().rev() {
        let right = i16::from(other.next().unwrap_or(b'0') - b'0');
        let value = i16::from(digit - b'0') + carry + if subtract { -right } else { right };
        if subtract {
            carry = if value < 0 { -1 } else { 0 };
            output.push(value.rem_euclid(10) as u8 + b'0');
        } else {
            carry = value / 10;
            output.push((value % 10) as u8 + b'0');
        }
    }
    if !subtract && carry != 0 {
        output.push(carry as u8 + b'0');
    }
    while output.len() > 1 && output.last() == Some(&b'0') {
        output.pop();
    }
    if negative && output.as_slice() != b"0" {
        output.push(b'-');
    }
    output.reverse();
    String::from_utf8(output).expect("decimal digits")
}
fn integer_multiply(a: &str, b: &str) -> String {
    let (an, a) = canonical_integer(a);
    let (bn, b) = canonical_integer(b);
    if a == "0" || b == "0" {
        return "0".into();
    }
    let mut digits = vec![0_u32; a.len() + b.len()];
    for (i, x) in a.bytes().rev().enumerate() {
        for (j, y) in b.bytes().rev().enumerate() {
            digits[i + j] += u32::from(x - b'0') * u32::from(y - b'0');
        }
    }
    for i in 0..digits.len() - 1 {
        digits[i + 1] += digits[i] / 10;
        digits[i] %= 10;
    }
    while digits.last() == Some(&0) {
        digits.pop();
    }
    let mut output: String = digits
        .iter()
        .rev()
        .map(|&digit| char::from(b'0' + digit as u8))
        .collect();
    if an != bn {
        output.insert(0, '-');
    }
    output
}

fn changed(before: &Metadata, after: &Metadata) -> bool {
    if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if before.creation_time() != after.creation_time()
            || before.file_attributes() != after.file_attributes()
            || before.last_write_time() != after.last_write_time()
        {
            return true;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev()
            || before.ino() != after.ino()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return true;
        }
    }
    false
}
pub fn load(
    path: impl AsRef<Path>,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<MlgDocument, LogError> {
    cancel(cancelled)?;
    let path = path.as_ref();
    let io = |e| failure("MLG_IO", format!("could not read selected MLG: {e}"));
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let mut file: File = options.open(path).map_err(io)?;
    let before = file.metadata().map_err(io)?;
    if !before.is_file() || before.len() > MAX_MLG_BYTES as u64 {
        return Err(failure(
            "MLG_LIMIT",
            "select a regular MLG file no larger than 128 MiB",
        ));
    }
    let mut source = Vec::with_capacity(before.len() as usize);
    let mut chunk = [0_u8; 64 * 1024];
    progress(0, before.len());
    loop {
        cancel(cancelled)?;
        let count = file.read(&mut chunk).map_err(io)?;
        if count == 0 {
            break;
        }
        if source.len() + count > MAX_MLG_BYTES {
            return Err(failure("MLG_LIMIT", "MLG source grew beyond 128 MiB"));
        }
        source.extend_from_slice(&chunk[..count]);
        progress(source.len() as u64, before.len());
    }
    if changed(&before, &file.metadata().map_err(io)?)
        || changed(&before, &std::fs::metadata(path).map_err(io)?)
    {
        return Err(failure(
            "MLG_SOURCE_CHANGED",
            "MLG changed during immutable snapshot capture",
        ));
    }
    let document = parse(
        Arc::from(source),
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned(),
        cancelled,
    )?;
    if changed(&before, &file.metadata().map_err(io)?)
        || changed(&before, &std::fs::metadata(path).map_err(io)?)
    {
        return Err(failure(
            "MLG_SOURCE_CHANGED",
            "MLG changed during validation; no document published",
        ));
    }
    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;
    const INFO: &str = "\"MS3 Format 0523.15 : MS3 1.4.0 release     20150709 19:51BST (c) JSM/KC ********\"\n\"Capture Date: SYNTHETIC TEST ONLY\"\n\0";
    fn descriptor(kind: u8, name: &str, units: &str, scale: f32, transform: f32) -> Vec<u8> {
        assert!(name.len() < 34 && units.len() < 10);
        let mut value = vec![0; 55];
        value[0] = kind;
        value[1..1 + name.len()].copy_from_slice(name.as_bytes());
        value[35..35 + units.len()].copy_from_slice(units.as_bytes());
        value[46..50].copy_from_slice(&scale.to_be_bytes());
        value[50..54].copy_from_slice(&transform.to_be_bytes());
        value
    }
    fn record(payload: &[u8], counter: u8, tick: u16) -> Vec<u8> {
        let mut value = vec![0, counter];
        value.extend(tick.to_be_bytes());
        value.extend(payload);
        value.push(payload.iter().copied().fold(0_u8, u8::wrapping_add));
        value
    }
    fn synthetic(fields: &[Vec<u8>], width: u16, blocks: &[Vec<u8>], info: &str) -> Vec<u8> {
        let offset = 22 + fields.len() * 55;
        let mut data = b"MLVLG\0".to_vec();
        data.extend(1_u16.to_be_bytes());
        data.extend(1_669_838_016_u32.to_be_bytes());
        data.extend((offset as u16).to_be_bytes());
        data.extend(((offset + info.len()) as u32).to_be_bytes());
        data.extend(width.to_be_bytes());
        data.extend((fields.len() as u16).to_be_bytes());
        for field in fields {
            data.extend(field);
        }
        data.extend(info.as_bytes());
        for block in blocks {
            data.extend(block);
        }
        data
    }
    #[test]
    fn complete_synthetic_scalar_file_is_accepted() {
        let bytes = synthetic(
            &[descriptor(7, "Time", "s", 1.0, 0.0)],
            4,
            &[
                record(&0_f32.to_be_bytes(), 254, 65000),
                record(&0.25_f32.to_be_bytes(), 255, 2000),
            ],
            INFO,
        );
        let source =
            MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").expect("known-good scalar MLG");
        assert_eq!(source.row_count(), 2);
    }

    #[test]
    fn regression_integral_transform_longer_than_raw_preserves_all_digits() {
        let bytes = synthetic(
            &[descriptor(0, "raw", "", 2.0, 100.0)],
            1,
            &[record(&[1], 0, 0)],
            INFO,
        );
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        assert_eq!(
            source.row(0).unwrap().values[0],
            MlgNumber::Integer("202".into())
        );
    }
    #[test]
    fn lazy_scalar_access_preserves_exact_large_integers_floats_and_native_row_locators() {
        let mut first = Vec::new();
        first.extend(i64::MAX.to_be_bytes());
        first.extend(u32::MAX.to_be_bytes());
        first.extend(0.25_f32.to_be_bytes());
        let mut second = first.clone();
        second[12..16].copy_from_slice(&0.5_f32.to_be_bytes());
        let bytes = synthetic(
            &[
                descriptor(6, "wide", "raw", 2.0, 100.0),
                descriptor(4, "unsigned", "raw", 1.0, 0.0),
                descriptor(7, "Time", "s", 2.0, 1.0),
            ],
            16,
            &[
                record(&first, 10, 65000),
                marker(b"SYNTHETIC", 11, 65500),
                record(&second, 12, 5),
            ],
            INFO,
        );
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        assert_eq!(
            source.value_at(0, 0),
            Some(MlgNumber::Integer("18446744073709551814".into()))
        );
        assert_eq!(
            source.raw_value_at(0, 0),
            Some(MlgNumber::Integer(i64::MAX.to_string()))
        );
        assert_eq!(
            source.value_at(0, 1),
            Some(MlgNumber::Integer(u32::MAX.to_string()))
        );
        assert_eq!(source.raw_value_at(0, 2), Some(MlgNumber::Float(0.25)));
        assert_eq!(source.value_at(0, 2), Some(MlgNumber::Float(2.5)));
        assert_eq!(source.value_at(1, 2), Some(MlgNumber::Float(3.0)));
        assert_eq!(
            source.row_locator(0),
            Some((source.header().data_offset, 10, 65000))
        );
        assert_eq!(
            source.row_locator(1),
            Some((source.header().data_offset + 21 + 54, 12, 5))
        );
        assert!(source.value_at(2, 0).is_none());
        assert!(source.raw_value_at(0, 3).is_none());
        assert!(source.value_at(usize::MAX, usize::MAX).is_none());
        assert!(source.row_locator(usize::MAX).is_none());
        assert_eq!(source.source_bytes(), bytes);
    }

    #[test]
    fn regression_firmware_info_accepts_literal_cr_line_endings() {
        let bytes = synthetic(
            &[descriptor(0, "raw", "", 1.0, 0.0)],
            1,
            &[record(&[1], 0, 0)],
            &INFO.replace('\n', "\r"),
        );
        assert!(MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").is_ok());
    }

    fn tiny() -> Vec<u8> {
        synthetic(
            &[descriptor(7, "Time", "s", 1.0, 0.0)],
            4,
            &[
                record(&0_f32.to_be_bytes(), 254, 65000),
                record(&0.25_f32.to_be_bytes(), 0, 2000),
            ],
            INFO,
        )
    }
    #[test]
    fn unicode_nonprinting_categories_are_rejected_in_every_text_role() {
        for nonprinting in [
            '\u{0378}',
            '\u{e000}',
            '\u{0600}',
            '\u{110bd}',
            '\u{00a0}',
            '\u{2028}',
            '\u{2029}',
            '\u{202f}',
        ] {
            let invalid = format!("raw{nonprinting}");
            let name = synthetic(&[descriptor(0, &invalid, "", 1.0, 0.0)], 1, &[], INFO);
            assert!(
                MlgDocument::from_bytes(&name, "SYNTHETIC.mlg").is_err(),
                "nonprinting U+{:04X} accepted as a channel name",
                nonprinting as u32
            );
            let units = synthetic(&[descriptor(0, "raw", &invalid, 1.0, 0.0)], 1, &[], INFO);
            assert!(
                MlgDocument::from_bytes(&units, "SYNTHETIC.mlg").is_err(),
                "nonprinting U+{:04X} accepted as units",
                nonprinting as u32
            );
            let info = format!("{}{nonprinting}\0", INFO.strip_suffix('\0').unwrap());
            let bytes = synthetic(&[descriptor(0, "raw", "", 1.0, 0.0)], 1, &[], &info);
            assert!(
                MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").is_err(),
                "nonprinting U+{:04X} accepted in info",
                nonprinting as u32
            );
            let bytes = synthetic(
                &[descriptor(0, "raw", "", 1.0, 0.0)],
                1,
                &[marker(invalid.as_bytes(), 0, 0)],
                INFO,
            );
            assert!(
                MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").is_err(),
                "nonprinting U+{:04X} accepted in a marker",
                nonprinting as u32
            );
        }
        let bytes = synthetic(
            &[descriptor(
                0,
                "raw \u{00b0}\u{0301}\u{1cc00}",
                "kPa",
                1.0,
                0.0,
            )],
            1,
            &[marker(b"first\tsecond\r\nthird", 0, 0)],
            INFO,
        );
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        assert_eq!(source.channels()[0].name, "raw \u{00b0}\u{0301}\u{1cc00}");
        assert_eq!(source.marker(0).unwrap().message, "first\tsecond\r\nthird");
    }
    fn marker(message: &[u8], counter: u8, tick: u16) -> Vec<u8> {
        assert!(message.len() <= 50);
        let mut value = vec![1, counter];
        value.extend(tick.to_be_bytes());
        value.extend(message);
        value.resize(54, 0);
        value
    }
    fn rejected(source: &[u8]) {
        assert!(MlgDocument::from_bytes(source, "SYNTHETIC.mlg").is_err());
    }

    #[test]
    fn all_scalar_types_and_descriptor_metadata_remain_exact() {
        let mut fields: Vec<_> = (0..8)
            .map(|kind| descriptor(kind, &format!("raw{kind}"), "RPM", 1.0, 0.0))
            .collect();
        for (index, field) in fields.iter_mut().enumerate() {
            field[45] = index as u8;
            field[54] = 255;
        }
        let mut payload = vec![255, 128];
        payload.extend(u16::MAX.to_be_bytes());
        payload.extend(i16::MIN.to_be_bytes());
        payload.extend(u32::MAX.to_be_bytes());
        payload.extend(i32::MIN.to_be_bytes());
        payload.extend(i64::MAX.to_be_bytes());
        payload.extend((-1.25_f32).to_be_bytes());
        let bytes = synthetic(&fields, 26, &[record(&payload, 9, 1234)], INFO);
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        let row = source.row(0).unwrap();
        assert_eq!(
            row.raw_values
                .iter()
                .map(MlgNumber::literal)
                .collect::<Vec<_>>(),
            [
                "255",
                "-128",
                "65535",
                "-32768",
                "4294967295",
                "-2147483648",
                "9223372036854775807",
                "-1.25"
            ]
        );
        assert_eq!(row.values, row.raw_values);
        assert!(row.logged_time.is_none());
        assert_eq!(source.channels()[7].display_digits, -1);
        assert_eq!(source.channels()[7].display_style, "Active/Inactive");
        assert_eq!(source.channels()[7].units, "RPM");
        assert_eq!(source.channels()[6].descriptor_offset, 22 + 6 * 55);
        assert_eq!(source.channels()[6].payload_offset, 14);
        assert_eq!(source.header().epoch_seconds, Some(1_669_838_016));
        assert_eq!(source.source_bytes(), bytes);
        assert_eq!(
            source.source_hash(),
            format!("{:x}", Sha256::digest(&bytes))
        );
    }

    #[test]
    fn exact_integer_engineering_extends_beyond_u64_and_i128() {
        let bytes = synthetic(
            &[descriptor(6, "large", "", 2.0, 1.0)],
            8,
            &[record(&i64::MAX.to_be_bytes(), 0, 0)],
            INFO,
        );
        assert_eq!(
            MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg")
                .unwrap()
                .row(0)
                .unwrap()
                .values[0]
                .literal(),
            "18446744073709551616"
        );
        let large = 2_f32.powi(120);
        let bytes = synthetic(
            &[descriptor(0, "large", "", large, large)],
            1,
            &[record(&[1], 0, 0)],
            INFO,
        );
        // Independently evaluated (2^120 + 1) * 2^120 using System.Numerics.BigInteger.
        assert_eq!(
            MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg")
                .unwrap()
                .row(0)
                .unwrap()
                .values[0]
                .literal(),
            "1766847064778384329583297500742918517156711892660534831025413261572964352"
        );
        let bytes = synthetic(
            &[descriptor(6, "negative", "", -2.0, -1.0)],
            8,
            &[record(&i64::MIN.to_be_bytes(), 0, 0)],
            INFO,
        );
        assert_eq!(
            MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg")
                .unwrap()
                .row(0)
                .unwrap()
                .values[0]
                .literal(),
            "18446744073709551618"
        );
    }

    #[test]
    fn fractional_engineering_uses_literal_formula_and_utf8_units() {
        let bytes = synthetic(
            &[descriptor(3, "MAT", "°C", 0.05555, -320.0)],
            2,
            &[
                record(&320_i16.to_be_bytes(), 0, 0),
                record(&500_i16.to_be_bytes(), 1, 1),
            ],
            INFO,
        );
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        assert_eq!(source.channels()[0].units, "°C");
        assert_eq!(source.channels()[0].minimum, Some(MlgNumber::Float(0.0)));
        assert_eq!(
            source.row(1).unwrap().values[0],
            MlgNumber::Float(180.0 * f64::from(0.05555_f32))
        );
        assert_eq!(
            source.row(1).unwrap().raw_values[0],
            MlgNumber::Integer("500".into())
        );
    }

    #[test]
    fn marker_framing_offsets_counter_wraps_and_tick_decreases_are_retained() {
        let bytes = synthetic(
            &[descriptor(7, "Time", "s", 1.0, 0.0)],
            4,
            &[
                record(&1_f32.to_be_bytes(), 254, 65000),
                marker(b"first\nsecond\r\n\tthird", 255, 500),
                record(&2_f32.to_be_bytes(), 0, 2000),
            ],
            INFO,
        );
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        assert_eq!(source.row_count(), 2);
        assert_eq!(source.marker_count(), 1);
        let marker = source.marker(0).unwrap();
        assert_eq!(marker.before_sample, 1);
        assert_eq!(marker.message, "first\nsecond\r\n\tthird");
        assert_eq!(
            source.row(1).unwrap().file_offset,
            source.header().data_offset + 9 + 54
        );
        assert_eq!(source.row(1).unwrap().index, 1);
        assert_eq!(source.counter().block_count, 3);
        assert_eq!(source.counter().non_unit_steps, 0);
        assert_eq!(source.counter().observed_255_to_0_steps, 1);
        assert_eq!(source.record_clock().observed_decreases, 1);
        assert_eq!(source.record_clock().seconds_per_tick_denominator, 100000);
        assert!(source.row(2).is_none());
        assert!(source.marker(1).is_none());
    }

    #[test]
    fn logged_time_keeps_large_integer_steps_and_never_repairs_other_units() {
        let rows: Vec<_> = [i64::MAX - 1, i64::MAX]
            .iter()
            .enumerate()
            .map(|(i, n)| record(&n.to_be_bytes(), i as u8, 0))
            .collect();
        let bytes = synthetic(&[descriptor(6, "Time", "s", 1.0, 0.0)], 8, &rows, INFO);
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        assert_eq!(
            source.time().step_minimum,
            Some(MlgNumber::Integer("1".into()))
        );
        assert_eq!(source.time().strictly_increasing, Some(true));
        assert!(source.time().usable_as_monotonic_seconds);
        let rows: Vec<_> = [0_f32, 1.0, 1.0, 0.5]
            .iter()
            .enumerate()
            .map(|(i, n)| record(&n.to_be_bytes(), i as u8, 0))
            .collect();
        let bytes = synthetic(&[descriptor(7, "Time", "ticks", 1.0, 0.0)], 4, &rows, INFO);
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        assert_eq!(source.time().duplicate_steps, 1);
        assert_eq!(source.time().backward_steps, 1);
        assert_eq!(source.time().step_minimum, Some(MlgNumber::Float(-0.5)));
        assert_eq!(source.row(2).unwrap().logged_time.unwrap().units, "ticks");
        assert!(!source.time().usable_as_monotonic_seconds);
    }

    #[test]
    fn empty_capture_has_no_invented_samples_ranges_or_epoch() {
        let mut bytes = synthetic(&[descriptor(0, "status", "bits", 0.0, 0.0)], 1, &[], INFO);
        bytes[8..12].fill(0);
        let source = MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg").unwrap();
        assert_eq!(source.row_count(), 0);
        assert_eq!(source.header().epoch_seconds, None);
        assert_eq!(source.channels()[0].minimum, None);
        assert_eq!(source.counter().first, None);
        assert_eq!(source.record_clock().first_tick, None);
        assert_eq!(source.time().strictly_increasing, None);
        assert!(!source.time().usable_as_monotonic_seconds);
        assert!(source.row(0).is_none());
    }

    #[test]
    fn exact_non_pro_firmware_is_required_including_competing_labels() {
        for info in [
            INFO.replace("0523.15 :", "0523.15:"),
            INFO.replace("1.4.0", "1.5.0"),
            INFO.replace("20150709", "20150706"),
            INFO.replace("MS3 Format", "MS3Pro Format"),
            format!("{}MS2/Extra unknown\n\0", INFO.trim_end_matches('\0')),
            format!("{} \"MegaSquirt unknown\"\n\0", INFO.trim_end_matches('\0')),
            format!("{}{}", INFO.trim_end_matches('\0'), INFO),
            INFO.replace("********\"", "********"),
            "no firmware identity\0".into(),
        ] {
            rejected(&synthetic(
                &[descriptor(0, "raw", "", 1.0, 0.0)],
                1,
                &[],
                &info,
            ));
        }
        let info = format!("{FIRMWARE_INFO}\n\0");
        assert!(
            MlgDocument::from_bytes(
                &synthetic(&[descriptor(0, "raw", "", 1.0, 0.0)], 1, &[], &info),
                "SYNTHETIC.mlg"
            )
            .is_ok()
        );
    }

    #[test]
    fn malformed_headers_descriptors_scaling_and_text_are_rejected() {
        for (at, value) in [
            (0, 0),
            (6, 1),
            (12, 1),
            (13, 76),
            (14, 255),
            (18, 1),
            (19, 0),
            (20, 1),
            (21, 0),
            (22, 8),
            (22, 255),
            (67, 8),
        ] {
            let mut bytes = tiny();
            bytes[at] = value;
            assert_ne!(
                bytes,
                tiny(),
                "malformed case must change the known-good source"
            );
            rejected(&bytes);
        }
        for at in [23, 57] {
            let mut bytes = tiny();
            bytes[at] = 255;
            rejected(&bytes);
            let mut bytes = tiny();
            bytes[at] = 1;
            rejected(&bytes);
            let mut bytes = tiny();
            bytes[at + 1] = 0;
            bytes[at + 2] = b'x';
            rejected(&bytes);
        }
        let mut bytes = tiny();
        bytes[23..57].fill(b'x');
        rejected(&bytes);
        for at in [68, 72] {
            for number in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut bytes = tiny();
                bytes[at..at + 4].copy_from_slice(&number.to_be_bytes());
                rejected(&bytes);
            }
        }
        let bytes = synthetic(
            &[
                descriptor(0, "duplicate", "", 1.0, 0.0),
                descriptor(0, "duplicate", "", 1.0, 0.0),
            ],
            2,
            &[],
            INFO,
        );
        rejected(&bytes);
    }

    #[test]
    fn corrupt_tail_checksum_and_marker_are_rejected_before_document_publication() {
        let bytes = tiny();
        let start = be32(&bytes, 14) as usize;
        for retained in 1..9 {
            rejected(&bytes[..start + retained]);
        }
        for suffix in [
            vec![0],
            vec![0, 0, 0],
            vec![2, 0, 0, 0],
            marker(&[b'x'; 50], 1, 0),
        ] {
            let mut bad = bytes.clone();
            bad.extend(suffix);
            rejected(&bad);
        }
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() ^= 1;
        rejected(&bad);
        let mut bad = bytes.clone();
        bad[start] = 2;
        rejected(&bad);
        let mut bad = bytes;
        bad.extend(&marker(b"ok", 1, 0)[..53]);
        rejected(&bad);
        for number in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            rejected(&synthetic(
                &[descriptor(7, "Time", "s", 1.0, 0.0)],
                4,
                &[record(&number.to_be_bytes(), 0, 0)],
                INFO,
            ));
        }
    }

    #[test]
    fn bounded_metadata_and_cooperative_cancellation_are_explicit() {
        let info = format!(
            "{}{}\0",
            INFO.trim_end_matches('\0'),
            "x".repeat(MAX_INFO_BYTES)
        );
        let bytes = synthetic(&[descriptor(0, "raw", "", 1.0, 0.0)], 1, &[], &info);
        assert_eq!(
            MlgDocument::from_bytes(&bytes, "SYNTHETIC.mlg")
                .unwrap_err()
                .code(),
            "MLG_LIMIT"
        );
        assert_eq!(
            MlgDocument::from_bytes_with(&tiny(), "SYNTHETIC.mlg", &|| true)
                .unwrap_err()
                .code(),
            "MLG_CANCELLED"
        );
        let calls = std::cell::Cell::new(0);
        let cancelled = || {
            let count = calls.get();
            calls.set(count + 1);
            count >= 3
        };
        assert_eq!(
            MlgDocument::from_bytes_with(&tiny(), "SYNTHETIC.mlg", &cancelled)
                .unwrap_err()
                .code(),
            "MLG_CANCELLED"
        );
    }

    #[test]
    fn file_load_preserves_original_and_returns_an_immutable_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("SYNTHETIC.mlg");
        let bytes = tiny();
        std::fs::write(&path, &bytes).unwrap();
        let mut progress = Vec::new();
        let source = load(&path, &|| false, &mut |done, total| {
            progress.push((done, total))
        })
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(source.source_name(), "SYNTHETIC.mlg");
        assert_eq!(progress.first(), Some(&(0, bytes.len() as u64)));
        assert_eq!(
            progress.last(),
            Some(&(bytes.len() as u64, bytes.len() as u64))
        );
        std::fs::write(&path, b"changed after snapshot").unwrap();
        assert_eq!(source.source_bytes(), bytes);
        assert_eq!(source.row_count(), 2);
    }

    #[test]
    fn prefix_and_header_byte_mutations_do_not_panic() {
        let bytes = tiny();
        for end in 0..=bytes.len() {
            let _ = MlgDocument::from_bytes(&bytes[..end], "SYNTHETIC.mlg");
        }
        for at in 0..22 {
            for value in [0, 1, 255] {
                let mut bad = bytes.clone();
                bad[at] = value;
                let _ = MlgDocument::from_bytes(&bad, "SYNTHETIC.mlg");
            }
        }
    }
}
