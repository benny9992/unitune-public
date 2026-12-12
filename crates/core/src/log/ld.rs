//! Bounded neutral-scale native M1 profile. This is not a generic ADL reader.
use super::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, io::Read};

const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_SAMPLES: u64 = 128_000_000;
const MAX_TICKS: u64 = 16_000_000;
const BASE: usize = 124;
/// Where the header keeps the places of three tables that sit between the
/// vehicle block and the channel list. In the owner's M130 log of 6 Dec
/// (GPR 1.11.0203) the third is the table of named states, so it is tried
/// first; a table is used only when it reads whole.
const TABLE_POINTERS: [usize; 3] = [0x690, 0x68c, 0x688];
/// An enumeration with more values than this is a list (every pin, every
/// unit) rather than a channel's states, and is left unnamed.
const MOST_NAMED_STATES: usize = 256;

/// Every enumeration's values and names, by its number.
type StateNames = BTreeMap<u16, Arc<[(i64, String)]>>;

#[derive(Debug, Clone)]
pub(super) struct NativeSamples {
    source: Arc<[u8]>,
    data: usize,
    tag: u16,
    width: usize,
    pub(super) count: usize,
    pub(super) rate: u16,
    markers: Arc<[(usize, bool)]>,
}
impl NativeSamples {
    fn raw(&self, index: usize) -> Option<f64> {
        if index >= self.count {
            return None;
        }
        let at = self.data + index * self.width;
        Some(match self.tag {
            3 => f64::from(i16::from_le_bytes(
                self.source.get(at..at + 2)?.try_into().ok()?,
            )),
            5 => f64::from(i32::from_le_bytes(
                self.source.get(at..at + 4)?.try_into().ok()?,
            )),
            6 => f64::from(u32::from_le_bytes(
                self.source.get(at..at + 4)?.try_into().ok()?,
            )),
            7 => f64::from(f32::from_le_bytes(
                self.source.get(at..at + 4)?.try_into().ok()?,
            )),
            _ => return None,
        })
    }
    pub(super) fn numeric(&self, index: usize) -> Option<NumericValue> {
        self.raw(index).map(|v| {
            if v.is_finite() {
                NumericValue::Finite(v)
            } else {
                NumericValue::NonFinite
            }
        })
    }
    pub(super) fn validity(&self, index: usize) -> Option<SourceValidity> {
        if index >= self.count {
            return None;
        }
        let at = self.markers.partition_point(|&(start, _)| start <= index);
        Some(if at > 0 && self.markers[at - 1].1 {
            SourceValidity::NativeValid
        } else {
            SourceValidity::NativeInvalid
        })
    }
    pub(super) fn sample(&self, index: usize) -> Option<LogValue> {
        let raw = self.raw(index)?;
        Some(LogValue {
            literal: raw.to_string(),
            numeric: if raw.is_finite() {
                NumericValue::Finite(raw)
            } else {
                NumericValue::NonFinite
            },
            validity: self.validity(index)?,
        })
    }
}
fn failure(code: &'static str, message: impl Into<String>) -> LogError {
    error(code, None, None, message)
}
fn structure(message: impl Into<String>) -> LogError {
    failure("LD_STRUCTURE", message)
}
fn cancel(cancelled: &dyn Fn() -> bool) -> Result<(), LogError> {
    if cancelled() {
        Err(failure(
            "LD_CANCELLED",
            "native LD import cancelled; no document published",
        ))
    } else {
        Ok(())
    }
}
struct Bytes<'a>(&'a [u8]);
impl Bytes<'_> {
    fn range(&self, at: usize, size: usize, end: usize) -> Result<&[u8], LogError> {
        let stop = at
            .checked_add(size)
            .ok_or_else(|| structure("pointer arithmetic overflow"))?;
        if stop > end {
            return Err(structure(format!(
                "region {at}..{stop} exceeds containing boundary {end}"
            )));
        }
        self.0
            .get(at..stop)
            .ok_or_else(|| structure(format!("region {at}..{stop} is outside source")))
    }
    fn u16(&self, at: usize) -> Result<u16, LogError> {
        Ok(u16::from_le_bytes(
            self.range(at, 2, self.0.len())?
                .try_into()
                .expect("checked width"),
        ))
    }
    fn u32(&self, at: usize) -> Result<u32, LogError> {
        Ok(u32::from_le_bytes(
            self.range(at, 4, self.0.len())?
                .try_into()
                .expect("checked width"),
        ))
    }
    fn ptr(&self, at: usize) -> Result<usize, LogError> {
        Ok(self.u32(at)? as usize)
    }
    fn text(&self, at: usize, size: usize, end: usize) -> Result<String, LogError> {
        Ok(self
            .range(at, size, end)?
            .iter()
            .take_while(|&&v| v != 0)
            .map(|&v| char::from(v))
            .collect())
    }
}
pub(super) fn parse(
    bytes: &[u8],
    name: String,
    cancelled: &dyn Fn() -> bool,
) -> Result<LogDocument, LogError> {
    cancel(cancelled)?;
    if bytes.len() > MAX_BYTES {
        return Err(failure(
            "LD_LIMIT",
            "native LD exceeds 256 MiB; source not clipped",
        ));
    }
    parse_source(Arc::from(bytes), name, cancelled)
}
fn parse_source(
    source: Arc<[u8]>,
    name: String,
    cancelled: &dyn Fn() -> bool,
) -> Result<LogDocument, LogError> {
    cancel(cancelled)?;
    let b = Bytes(&source);
    if source.len() < 0x6e2 {
        return Err(structure(
            "source is smaller than native M1 physical header",
        ));
    }
    if b.u32(0)? != 0x40 || b.text(0x4a, 8, source.len())? != "M1" {
        return Err(failure(
            "LD_UNSUPPORTED",
            "only the observed native M1 LD profile is supported",
        ));
    }
    let event = b.ptr(0x24)?;
    let declared = b.ptr(4)?;
    let header = if declared == 0 && event == 0x6e2 {
        0x6e2
    } else {
        declared
    };
    let first = b.ptr(8)?;
    let data_start = b.ptr(12)?;
    if !(header >= 0x6e2
        && header <= event
        && event <= first
        && first < data_start
        && data_start <= source.len())
    {
        return Err(structure(
            "header, event, channel and sample pointers are inconsistent",
        ));
    }
    let details = NativeDetails {
        device: b.text(0x4a, 8, source.len())?,
        serial: b.u32(0x46)?,
        date: b.text(0x5e, 16, source.len())?,
        time: b.text(0x7e, 16, source.len())?,
        comment: b.text(0x624, 64, source.len())?,
    };
    let named = state_names(&b, first);
    let mut digest = Sha256::new();
    for chunk in source.chunks(64 * 1024) {
        cancel(cancelled)?;
        digest.update(chunk);
    }
    let hash = format!("{:x}", digest.finalize());
    let mut channels = Vec::new();
    let mut node = first;
    let mut previous = 0;
    let mut next_data = data_start;
    let mut total_samples = 0u64;
    let mut max_rate = 0u16;
    loop {
        cancel(cancelled)?;
        b.range(node, BASE, data_start)?;
        let prev = b.ptr(node)?;
        let next = b.ptr(node + 4)?;
        let data = b.ptr(node + 8)?;
        let count = b.ptr(node + 12)?;
        let channel_id = b.u16(node + 16)?;
        let tag = b.u16(node + 18)?;
        let width = b.u16(node + 20)? as usize;
        let rate = b.u16(node + 22)?;
        let short = b.text(node + 32, 32, data_start)?;
        let unit = b.text(node + 64, 12, data_start)?;
        let end = if next == 0 { data_start } else { next };
        if prev != previous || end < node + BASE || end > data_start {
            return Err(structure(format!(
                "broken or overlapping channel chain at byte {node}"
            )));
        }
        if count == 0 && tag == 0 && width == 0 && rate == 0 && short.is_empty() {
            if next != 0 || data != source.len() || end != node + BASE {
                return Err(structure(
                    "sentinel is not terminal or its EOF pointer is inconsistent",
                ));
            }
            break;
        }
        if channels.len() >= MAX_LOG_CHANNELS {
            return Err(failure("LD_LIMIT", "native LD exceeds 4096 channels"));
        }
        if !matches!((tag, width), (3, 2) | (5, 4) | (6, 4) | (7, 4)) {
            return Err(failure(
                "LD_UNSUPPORTED",
                format!("unsupported native storage tag {tag}, width {width} at byte {node}"),
            ));
        }
        if b.u16(node + 24)? != 0
            || b.u16(node + 26)? != 1
            || b.u16(node + 28)? != 1
            || b.u16(node + 30)? != 0
        {
            return Err(failure(
                "LD_UNSUPPORTED",
                format!(
                    "non-neutral native shift/multiplier/scale/decimals at byte {node}; conversion has not been established"
                ),
            ));
        }
        if rate == 0 {
            return Err(structure("native channel has zero sample rate"));
        }
        total_samples = total_samples
            .checked_add(count as u64)
            .ok_or_else(|| failure("LD_LIMIT", "sample count overflow"))?;
        if total_samples > MAX_SAMPLES {
            return Err(failure(
                "LD_LIMIT",
                "native LD exceeds 32000000 stored samples",
            ));
        }
        let length = count
            .checked_mul(width)
            .ok_or_else(|| structure("sample block size overflow"))?;
        b.range(data, length, source.len())?;
        if data != next_data {
            return Err(structure(
                "native sample blocks must be contiguous after metadata",
            ));
        }
        next_data = data + length;
        let validity = b.ptr(node + 0x74)?;
        let props = b.ptr(node + 0x78)?;
        if validity != node + BASE {
            return Err(structure(
                "validity descriptor overlaps or is not adjacent to base node",
            ));
        }
        b.range(validity, 44, end)?;
        if b.u16(validity + 2)? != rate {
            return Err(structure("validity descriptor rate differs from channel"));
        }
        let marker_count = b.ptr(validity + 4)?;
        let marker_start = b.ptr(validity + 8)?;
        let marker_end = marker_start
            .checked_add(
                marker_count
                    .checked_mul(6)
                    .ok_or_else(|| structure("marker length overflow"))?,
            )
            .ok_or_else(|| structure("marker end overflow"))?;
        if marker_count > count.saturating_mul(2).saturating_add(2)
            || marker_start != validity + 44
            || marker_end != if props == 0 { end } else { props }
        {
            return Err(structure(
                "invalid or overlapping validity transition region",
            ));
        }
        b.range(marker_start, marker_end - marker_start, end)?;
        let mut markers = Vec::with_capacity(marker_count);
        for i in 0..marker_count {
            if i % 256 == 0 {
                cancel(cancelled)?;
            }
            let at = marker_start + i * 6;
            let state = b.u16(at)?;
            let index = b.ptr(at + 2)?;
            if state > 1
                || index > count
                || markers
                    .last()
                    .is_some_and(|&(prior, valid)| index < prior || valid == (state == 1))
            {
                return Err(structure(
                    "unknown, unordered or nonalternating validity transition",
                ));
            }
            markers.push((index, state == 1));
        }
        if count > 0
            && (markers.first() != Some(&(0, false))
                || !markers.len().is_multiple_of(2)
                || markers.last().is_none_or(|&(_, v)| !v))
        {
            return Err(structure(
                "native transitions must start invalid at zero and finish an alternating valid pair",
            ));
        }
        let mut full_name = None;
        let mut enum_id = None;
        if props != 0 {
            b.range(props, 70, end)?;
            let list = b.ptr(props + 2)?;
            if list != props + 70 {
                return Err(structure(
                    "property list pointer does not follow its descriptor",
                ));
            }
            b.range(list, 8, end)?;
            if b.u32(list)? != 1 {
                return Err(failure(
                    "LD_UNSUPPORTED",
                    "native property list version is not supported",
                ));
            }
            let property_count = b.ptr(list + 4)?;
            if property_count > 65535 {
                return Err(structure("native property count is implausible"));
            }
            let mut at = list + 8;
            for i in 0..property_count {
                if i % 256 == 0 {
                    cancel(cancelled)?;
                }
                b.range(at, 8, end)?;
                let kind = b.u16(at)?;
                let len = b.u16(at + 6)? as usize;
                let payload = at + 8;
                b.range(payload, len, end)?;
                match kind {
                    4 => {
                        if full_name.is_some() {
                            return Err(structure("duplicate full-name property"));
                        }
                        full_name = Some(b.text(payload, len, end)?);
                    }
                    5 => {
                        if len != 2 || enum_id.is_some() {
                            return Err(structure("malformed or duplicate enum-id property"));
                        }
                        enum_id = Some(b.u16(payload)?);
                    }
                    _ => {}
                }
                at = payload + len;
            }
            if at != end {
                return Err(structure(
                    "property records do not consume the channel node",
                ));
            }
        }
        if tag == 3 && enum_id.is_none() {
            return Err(structure(
                "native enum channel lacks its type-5 enum identity",
            ));
        }
        let states = enum_id
            .and_then(|id| named.get(&id))
            .filter(|listed| listed.len() <= MOST_NAMED_STATES)
            .cloned()
            .unwrap_or_else(|| Arc::from([]));
        channels.push(LogChannel {
            id: format!("ld:{hash}:node:{node}:channel:{channel_id}"),
            name: full_name.filter(|s| !s.is_empty()).unwrap_or(short),
            unit,
            values: Arc::from([]),
            native: Some(NativeSamples {
                source: source.clone(),
                data,
                tag,
                width,
                count,
                rate,
                markers: markers.into(),
            }),
            states,
        });
        max_rate = max_rate.max(rate);
        previous = node;
        node = next;
        if node == 0 {
            return Err(structure("native channel list has no sentinel"));
        }
    }
    if next_data != source.len()
        || usize::from(b.u16(0x56)?) != channels.len() + 1
        || usize::from(b.u16(0x58)?) != channels.len() + 1
    {
        return Err(structure(
            "header channel counts or final sample extent differ from parsed structure",
        ));
    }
    if channels.is_empty() {
        return Err(structure("native LD contains no data channels"));
    }
    let mut ticks = 0u64;
    for channel in &channels {
        let native = channel.native.as_ref().expect("native constructor");
        if native.count > 0 {
            let numerator = (native.count as u64 - 1)
                .checked_mul(u64::from(max_rate))
                .ok_or_else(|| failure("LD_LIMIT", "navigation duration overflow"))?;
            ticks = ticks.max(numerator.div_ceil(u64::from(native.rate)) + 1);
        }
    }
    if ticks > MAX_TICKS {
        return Err(failure(
            "LD_LIMIT",
            "native display navigation exceeds 16000000 reference ticks; no clipping attempted",
        ));
    }
    cancel(cancelled)?;
    Ok(LogDocument {
        data: Arc::new(LogData {
            source,
            name,
            hash,
            metadata: Arc::from([]),
            channels: channels.into(),
            times: Arc::from([]),
            native_grid: Some((max_rate, ticks as usize)),
            details: Some(details),
        }),
    })
}

/// The log's table of named states, when one of the header's tables reads
/// whole as one. A log without one, or with one laid out otherwise, is
/// read as before: its state channels hold numbers with no names.
fn state_names(b: &Bytes<'_>, first: usize) -> StateNames {
    TABLE_POINTERS
        .iter()
        .filter_map(|&at| b.ptr(at).ok())
        .filter(|&table| (0x6e2..first).contains(&table))
        .find_map(|table| enumerations(b, table, first))
        .unwrap_or_default()
}

/// One record of a MoTeC property list, the same eight-byte heading the
/// channels' own properties have: its kind, how many records follow under
/// it, its payload, and where the next record starts.
fn record<'b>(b: &'b Bytes<'_>, at: usize, end: usize) -> Option<(u16, usize, &'b [u8], usize)> {
    let head = b.range(at, 8, end).ok()?;
    let kind = u16::from_le_bytes([head[0], head[1]]);
    let below = usize::from(u16::from_le_bytes([head[4], head[5]]));
    let length = usize::from(u16::from_le_bytes([head[6], head[7]]));
    let payload = b.range(at + 8, length, end).ok()?;
    Some((kind, below, payload, at + 8 + length))
}

/// A table of named states: a version (1) and how many enumerations, then
/// each enumeration (kind 2, its number as the payload) with its values
/// under it (kind 3: the value as two bytes, then its name ending in a
/// nought). A value may carry records of its own (kind 6 in the logs seen);
/// they are passed over. Anything else means this is not such a table.
fn enumerations(b: &Bytes<'_>, table: usize, end: usize) -> Option<StateNames> {
    b.range(table, 8, end).ok()?;
    let count = b.ptr(table + 4).ok()?;
    if b.u32(table).ok()? != 1 || count > usize::from(u16::MAX) + 1 {
        return None;
    }
    let mut at = table + 8;
    let mut found = StateNames::new();
    for _ in 0..count {
        let (kind, values, payload, next) = record(b, at, end)?;
        let (2, [low, high]) = (kind, payload) else {
            return None;
        };
        let number = u16::from_le_bytes([*low, *high]);
        at = next;
        let mut named = Vec::with_capacity(values.min(MOST_NAMED_STATES + 1));
        for _ in 0..values {
            let (kind, extra, payload, next) = record(b, at, end)?;
            let (3, [low, high, name @ .., 0]) = (kind, payload) else {
                return None;
            };
            if name.contains(&0) {
                return None;
            }
            at = next;
            for _ in 0..extra {
                let (_, deeper, _, next) = record(b, at, end)?;
                if deeper != 0 {
                    return None;
                }
                at = next;
            }
            named.push((
                i64::from(i16::from_le_bytes([*low, *high])),
                name.iter().map(|&byte| char::from(byte)).collect(),
            ));
        }
        if found.insert(number, Arc::from(named)).is_some() {
            return None;
        }
    }
    Some(found)
}
pub(super) fn load(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<LogDocument, LogError> {
    cancel(cancelled)?;
    let io = |e| failure("LD_IO", format!("could not read selected native LD: {e}"));
    let mut file = File::open(path).map_err(io)?;
    let before = file.metadata().map_err(io)?;
    if !before.is_file() {
        return Err(failure(
            "LD_IO",
            "selected native LD must be a regular file",
        ));
    }
    if before.len() > MAX_BYTES as u64 {
        return Err(failure("LD_LIMIT", "selected native LD exceeds 256 MiB"));
    }
    let mut bytes = Vec::with_capacity(before.len() as usize);
    let mut buffer = [0u8; 64 * 1024];
    progress(0, before.len());
    loop {
        cancel(cancelled)?;
        let count = file.read(&mut buffer).map_err(io)?;
        if count == 0 {
            break;
        }
        if bytes.len() + count > MAX_BYTES {
            return Err(failure(
                "LD_LIMIT",
                "selected native LD grew beyond 256 MiB",
            ));
        }
        bytes.extend_from_slice(&buffer[..count]);
        progress(bytes.len() as u64, before.len());
    }
    let after = file.metadata().map_err(io)?;
    if csv::changed(&before, &after) || bytes.len() as u64 != after.len() {
        return Err(failure(
            "LD_SOURCE_CHANGED",
            "selected native LD changed during capture; no document published",
        ));
    }
    cancel(cancelled)?;
    parse_source(
        Arc::from(bytes),
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned(),
        cancelled,
    )
}
