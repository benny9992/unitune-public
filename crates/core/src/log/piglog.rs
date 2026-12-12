//! Immutable Piglog v1 evidence. Package/tune association remains a separate review.
//! Resource limits and aggregate clock/segment budgets are explicit native caps.
mod json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};
const MAX_U64_GRID: u128 = 1_u128 << 64;
const MAX_SEGMENT_TEXT_BYTES: usize = 32 * 1024 * 1024;
pub const READER_CONTRACT: &str = "ecuworkbench.piglog/v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PiglogJson {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Self>),
    Object(BTreeMap<String, Self>),
}
impl PiglogJson {
    pub fn as_object(&self) -> Option<&BTreeMap<String, Self>> {
        if let Self::Object(value) = self {
            Some(value)
        } else {
            None
        }
    }
    pub fn as_array(&self) -> Option<&[Self]> {
        if let Self::Array(value) = self {
            Some(value)
        } else {
            None
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        if let Self::String(value) = self {
            Some(value)
        } else {
            None
        }
    }
    pub fn number_literal(&self) -> Option<&str> {
        if let Self::Number(value) = self {
            Some(value)
        } else {
            None
        }
    }
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_object()?.get(key)
    }
    /// Re-emit typed JSON numbers as their original numeric literals, not strings.
    pub fn compact_json(&self) -> String {
        match self {
            Self::Null => "null".into(),
            Self::Bool(value) => value.to_string(),
            Self::Number(value) => value.clone(),
            Self::String(value) => serde_json::to_string(value).expect("Rust string"),
            Self::Array(values) => format!(
                "[{}]",
                values
                    .iter()
                    .map(Self::compact_json)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Self::Object(values) => format!(
                "{{{}}}",
                values
                    .iter()
                    .map(|(key, value)| format!(
                        "{}:{}",
                        serde_json::to_string(key).expect("Rust key"),
                        value.compact_json()
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}
#[derive(Debug, Clone)]
pub struct PiglogError {
    code: &'static str,
    message: String,
}
impl PiglogError {
    pub fn code(&self) -> &'static str {
        self.code
    }
}
impl fmt::Display for PiglogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for PiglogError {}
fn failure(code: &'static str, message: impl Into<String>) -> PiglogError {
    PiglogError {
        code,
        message: message.into(),
    }
}
#[derive(Debug, Clone)]
pub struct PiglogLimits {
    pub max_file_bytes: usize,
    pub max_manifest_bytes: usize,
    pub max_blocks: usize,
    pub max_clocks: usize,
    pub max_channels: usize,
    pub max_clock_samples: usize,
    pub max_clock_work: usize,
    pub max_segments: usize,
}
impl Default for PiglogLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 256 * 1024 * 1024,
            max_manifest_bytes: 16 * 1024 * 1024,
            max_blocks: 8192,
            max_clocks: 4096,
            max_channels: 4096,
            max_clock_samples: 20_000_000,
            max_clock_work: 50_000_000,
            max_segments: 65536,
        }
    }
}
impl PiglogLimits {
    pub fn validate(&self) -> Result<(), PiglogError> {
        for (value, maximum) in [
            (self.max_file_bytes, 512 * 1024 * 1024),
            (self.max_manifest_bytes, 16 * 1024 * 1024),
            (self.max_blocks, 8192),
            (self.max_clocks, 4096),
            (self.max_channels, 4096),
            (self.max_clock_samples, 50_000_000),
            (self.max_clock_work, 50_000_000),
            (self.max_segments, 65536),
        ] {
            if value == 0 || value > maximum {
                return Err(failure(
                    "PIGLOG_LIMIT",
                    "Invalid bounded Piglog reader limits",
                ));
            }
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiglogNumber {
    Unsigned(u64),
    Signed(i64),
    F32Bits(u32),
}
impl PiglogNumber {
    pub fn approximate(self) -> f64 {
        match self {
            Self::Unsigned(v) => v as f64,
            Self::Signed(v) => v as f64,
            Self::F32Bits(bits) => f64::from(f32::from_bits(bits)),
        }
    }
    pub fn finite(self) -> bool {
        self.approximate().is_finite()
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogLocator {
    pub block_id: String,
    pub byte_offset: usize,
    pub byte_length: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiglogLocatorRef<'a> {
    pub block_id: &'a str,
    pub byte_offset: usize,
    pub byte_length: usize,
}
impl PiglogLocatorRef<'_> {
    pub fn to_owned(self) -> PiglogLocator {
        PiglogLocator {
            block_id: self.block_id.into(),
            byte_offset: self.byte_offset,
            byte_length: self.byte_length,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogRate {
    pub literal: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiglogEndian {
    Little,
    Big,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiglogType {
    U8,
    U16,
    I16,
    U32,
    I32,
    U64,
    F32,
}
impl PiglogType {
    pub fn width(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::U64 => 8,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogStorage {
    pub kind: PiglogType,
    pub endian: PiglogEndian,
    pub block_id: String,
    block_index: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogBlock {
    pub id: String,
    pub byte_offset: usize,
    pub byte_length: usize,
    pub sha256: String,
    pub crc32: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiglogGridKind {
    Dense,
    SparseU32,
    SparseU64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogSegment {
    pub start: usize,
    pub stop: usize,
    pub native_rate: Option<PiglogRate>,
    pub session_id: Option<String>,
    pub evidence: PiglogJson,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogClock {
    pub id: String,
    pub kind: PiglogGridKind,
    pub tick_hz: u128,
    pub grid_count: u128,
    pub sample_count: usize,
    pub origin: Option<String>,
    pub indices: Option<PiglogStorage>,
    pub segments: Vec<PiglogSegment>,
    pub source_metadata: PiglogJson,
    pub timing: BTreeMap<String, PiglogStorage>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogChannel {
    pub id: String,
    pub name: String,
    pub unit: Option<String>,
    pub clock_id: String,
    pub sample_count: usize,
    pub source_storage: PiglogStorage,
    pub canonical_storage: PiglogStorage,
    pub validity_storage: PiglogStorage,
    pub source_metadata: PiglogJson,
    clock_index: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogTimingObservation {
    pub value: u64,
    pub locator: PiglogLocator,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglogObservation {
    pub channel_id: String,
    pub clock_id: String,
    pub index: usize,
    pub tick: u64,
    pub tick_hz: u128,
    pub value: PiglogNumber,
    pub raw_value: PiglogNumber,
    pub validity_byte: u8,
    pub native_rate: Option<PiglogRate>,
    pub session_id: Option<String>,
    pub raw_locator: PiglogLocator,
    pub canonical_locator: PiglogLocator,
    pub validity_locator: PiglogLocator,
    pub tick_locator: Option<PiglogLocator>,
    pub segment_index: usize,
}
impl PiglogObservation {
    pub fn valid(&self) -> bool {
        self.validity_byte == 1
    }
    pub fn finite(&self) -> bool {
        self.value.finite()
    }
    pub fn fraction_parts(&self) -> (String, String) {
        (self.tick.to_string(), self.tick_hz.to_string())
    }
}
/// Borrowed immutable scalar evidence. Reading a point does not clone source metadata or rate text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiglogObservationRef<'a> {
    pub channel_id: &'a str,
    pub clock_id: &'a str,
    pub index: usize,
    pub tick: u64,
    pub tick_hz: u128,
    pub value: PiglogNumber,
    pub raw_value: PiglogNumber,
    pub validity_byte: u8,
    pub native_rate: Option<&'a PiglogRate>,
    pub session_id: Option<&'a str>,
    pub raw_locator: PiglogLocatorRef<'a>,
    pub canonical_locator: PiglogLocatorRef<'a>,
    pub validity_locator: PiglogLocatorRef<'a>,
    pub tick_locator: Option<PiglogLocatorRef<'a>>,
    pub segment_index: usize,
}
impl PiglogObservationRef<'_> {
    pub fn valid(&self) -> bool {
        self.validity_byte == 1
    }
    pub fn finite(&self) -> bool {
        self.value.finite()
    }
    pub fn fraction_parts(&self) -> (String, String) {
        (self.tick.to_string(), self.tick_hz.to_string())
    }
    pub fn to_owned(self) -> PiglogObservation {
        PiglogObservation {
            channel_id: self.channel_id.into(),
            clock_id: self.clock_id.into(),
            index: self.index,
            tick: self.tick,
            tick_hz: self.tick_hz,
            value: self.value,
            raw_value: self.raw_value,
            validity_byte: self.validity_byte,
            native_rate: self.native_rate.cloned(),
            session_id: self.session_id.map(str::to_owned),
            raw_locator: self.raw_locator.to_owned(),
            canonical_locator: self.canonical_locator.to_owned(),
            validity_locator: self.validity_locator.to_owned(),
            tick_locator: self.tick_locator.map(PiglogLocatorRef::to_owned),
            segment_index: self.segment_index,
        }
    }
}
#[derive(Clone)]
pub struct PiglogDocument {
    source: Arc<[u8]>,
    name: String,
    source_hash: String,
    manifest_range: std::ops::Range<usize>,
    manifest_hash: String,
    manifest_crc: String,
    manifest: PiglogJson,
    source_metadata: PiglogJson,
    blocks: Vec<PiglogBlock>,
    clocks: Vec<PiglogClock>,
    channels: Vec<PiglogChannel>,
}
impl fmt::Debug for PiglogDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PiglogDocument")
            .field("bytes", &self.source.len())
            .field("source_hash", &self.source_hash)
            .field("blocks", &self.blocks.len())
            .field("clocks", &self.clocks.len())
            .field("channels", &self.channels.len())
            .finish_non_exhaustive()
    }
}
impl PiglogDocument {
    pub fn from_bytes(source: &[u8], name: impl Into<String>) -> Result<Self, PiglogError> {
        Self::from_bytes_with(source, name, None, &PiglogLimits::default(), &|| false)
    }
    pub fn from_bytes_with(
        source: &[u8],
        name: impl Into<String>,
        expected_sha256: Option<&str>,
        limits: &PiglogLimits,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, PiglogError> {
        limits.validate()?;
        cancel(cancelled)?;
        let name = name.into();
        if source.len() > limits.max_file_bytes || name.len() > 65536 {
            return Err(failure(
                "PIGLOG_LIMIT",
                "Source or source name exceeds its native bound",
            ));
        }
        let (source_hash, _) = checksums(source, cancelled)?;
        if let Some(expected) = expected_sha256
            && (expected.len() != 64
                || !expected
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
                || expected != source_hash)
        {
            return Err(failure(
                "PIGLOG_HASH",
                "Input differs from an expected lowercase SHA-256",
            ));
        }
        if source.len() < 16 {
            return Err(failure("PIGLOG_TRUNCATED", "Truncated Piglog header"));
        }
        if &source[..8] != b"PIGLOG1\n" {
            return Err(failure("PIGLOG_MAGIC", "Unsupported capture container"));
        }
        let size = u32::from_le_bytes(source[8..12].try_into().unwrap()) as usize;
        let expected_crc = u32::from_le_bytes(source[12..16].try_into().unwrap());
        if size == 0 || size > limits.max_manifest_bytes {
            return Err(failure(
                "PIGLOG_LIMIT",
                "Manifest length is outside the configured bound",
            ));
        }
        let raw = source
            .get(16..16 + size)
            .ok_or_else(|| failure("PIGLOG_TRUNCATED", "Truncated manifest"))?;
        let (manifest_hash, manifest_crc) = checksums(raw, cancelled)?;
        if manifest_crc != expected_crc {
            return Err(failure("PIGLOG_MANIFEST_CRC", "Manifest CRC32 mismatch"));
        }
        let manifest = json::read(raw, cancelled)?;
        object(Some(&manifest))?;
        if manifest.get("format").and_then(PiglogJson::as_str) != Some("piggie.piglog")
            || uint(manifest.get("version"), 0, MAX_U64_GRID).ok() != Some(1)
        {
            return Err(failure(
                "PIGLOG_VERSION",
                "Unsupported manifest format/version",
            ));
        }
        object(manifest.get("source"))?;
        let policy = manifest
            .get("data_policy")
            .ok_or_else(|| failure("PIGLOG_POLICY", "Missing data policy"))?;
        object(Some(policy))?;
        for key in ["interpolation", "extrapolation", "common_span_clipping"] {
            if policy.get(key).and_then(PiglogJson::as_str) != Some("none") {
                return Err(failure(
                    "PIGLOG_POLICY",
                    "Interpolation, extrapolation and clipping must remain none",
                ));
            }
        }
        if policy
            .get("resampling")
            .is_some_and(|v| v.as_str() != Some("none"))
        {
            return Err(failure("PIGLOG_POLICY", "Resampling is not permitted"));
        }
        let directory = array(manifest.get("blocks"), limits.max_blocks, false)?;
        let raw_clocks = array(manifest.get("clocks"), limits.max_clocks, true)?;
        let raw_channels = array(manifest.get("channels"), limits.max_channels, true)?;
        let data_start = (16 + size).next_multiple_of(8);
        if data_start > source.len() {
            return Err(failure(
                "PIGLOG_TRUNCATED",
                "Missing manifest alignment padding",
            ));
        }
        zero(&source[16 + size..data_start], cancelled)?;
        let mut blocks = Vec::new();
        let mut block_ids = BTreeMap::new();
        let mut end = data_start;
        for descriptor in directory {
            cancel(cancelled)?;
            object(Some(descriptor))?;
            let id = identifier(descriptor.get("id"))?;
            if block_ids.contains_key(&id) {
                return Err(failure("PIGLOG_DUPLICATE", "Duplicate block identity"));
            }
            let offset = uint(descriptor.get("offset"), 0, MAX_U64_GRID)?;
            let length = uint(descriptor.get("length"), 0, limits.max_file_bytes as u128)? as usize;
            let start = usize::try_from(offset)
                .ok()
                .and_then(|n| data_start.checked_add(n))
                .ok_or_else(|| failure("PIGLOG_EXTENT", "Block offset is out of range"))?;
            if !start.is_multiple_of(8)
                || start < end
                || start.checked_add(length).is_none_or(|n| n > source.len())
            {
                return Err(failure(
                    "PIGLOG_EXTENT",
                    "Overlapping, misaligned or out-of-range block",
                ));
            }
            zero(&source[end..start], cancelled)?;
            let (sha256, crc) = checksums(&source[start..start + length], cancelled)?;
            let crc32 = format!("{crc:08x}");
            if descriptor.get("crc32").and_then(PiglogJson::as_str) != Some(&crc32) {
                return Err(failure("PIGLOG_BLOCK_CRC", "Data block CRC32 mismatch"));
            }
            block_ids.insert(id.clone(), blocks.len());
            blocks.push(PiglogBlock {
                id,
                byte_offset: start,
                byte_length: length,
                sha256,
                crc32,
            });
            end = start + length;
        }
        if source.len() != end.next_multiple_of(8) {
            return Err(failure("PIGLOG_EXTENT", "Unaccounted trailing bytes"));
        }
        zero(&source[end..], cancelled)?;
        let source_metadata = PiglogJson::Object(
            manifest
                .as_object()
                .unwrap()
                .iter()
                .filter(|(k, _)| {
                    !matches!(
                        k.as_str(),
                        "format" | "version" | "blocks" | "clocks" | "channels"
                    )
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        let mut result = Self {
            source: source.into(),
            name,
            source_hash,
            manifest_range: 16..16 + size,
            manifest_hash,
            manifest_crc: format!("{manifest_crc:08x}"),
            manifest: manifest.clone(),
            source_metadata,
            blocks,
            clocks: Vec::new(),
            channels: Vec::new(),
        };
        let mut clock_ids = BTreeMap::new();
        let mut clock_work = 0;
        let mut segment_count = 0;
        let mut segment_text_bytes = 0;
        for raw in raw_clocks {
            cancel(cancelled)?;
            object(Some(raw))?;
            let id = identifier(raw.get("id"))?;
            if clock_ids.contains_key(&id) {
                return Err(failure("PIGLOG_DUPLICATE", "Duplicate clock identity"));
            }
            let kind = match raw.get("kind").and_then(PiglogJson::as_str) {
                Some("dense_integer_grid") => PiglogGridKind::Dense,
                Some("sparse_integer_grid") => PiglogGridKind::SparseU32,
                Some("sparse_integer_grid_u64") => PiglogGridKind::SparseU64,
                _ => {
                    return Err(failure(
                        "PIGLOG_CLOCK_KIND",
                        "Unsupported clock kind; no sparse fallback",
                    ));
                }
            };
            let tick_hz = uint(raw.get("rate_hz"), 1, MAX_U64_GRID)?;
            let grid_count = uint(raw.get("grid_count"), 1, MAX_U64_GRID)?;
            let (indices, count) = if kind == PiglogGridKind::Dense {
                if raw
                    .get("index_block")
                    .is_some_and(|v| !matches!(v, PiglogJson::Null))
                {
                    return Err(failure(
                        "PIGLOG_CLOCK",
                        "Dense clock must not carry sparse indices",
                    ));
                }
                if grid_count > limits.max_clock_samples as u128 {
                    return Err(failure("PIGLOG_LIMIT", "Clock sample limit exceeded"));
                }
                (None, grid_count as usize)
            } else {
                let endian = raw.get("index_endian").and_then(PiglogJson::as_str);
                if endian != Some("le")
                    && !(kind == PiglogGridKind::SparseU32 && raw.get("index_endian").is_none())
                {
                    return Err(failure(
                        "PIGLOG_CLOCK",
                        "Sparse indices must be explicitly little endian",
                    ));
                }
                let block = identifier(raw.get("index_block"))?;
                let index = *block_ids
                    .get(&block)
                    .ok_or_else(|| failure("PIGLOG_REFERENCE", "Missing sparse index block"))?;
                let kind = if kind == PiglogGridKind::SparseU64 {
                    PiglogType::U64
                } else {
                    PiglogType::U32
                };
                let size = result.blocks[index].byte_length;
                if !size.is_multiple_of(kind.width()) {
                    return Err(failure(
                        "PIGLOG_COUNT",
                        "Sparse storage has an incomplete word",
                    ));
                }
                (
                    Some(PiglogStorage {
                        kind,
                        endian: PiglogEndian::Little,
                        block_id: block,
                        block_index: index,
                    }),
                    size / kind.width(),
                )
            };
            if count > limits.max_clock_samples {
                return Err(failure("PIGLOG_LIMIT", "Clock sample limit exceeded"));
            }
            clock_work += count;
            if clock_work > limits.max_clock_work {
                return Err(failure(
                    "PIGLOG_LIMIT",
                    "Aggregate native clock-work budget exceeded",
                ));
            }
            if let Some(storage) = &indices {
                let mut previous = None;
                for index in 0..count {
                    cancel(cancelled)?;
                    let tick = result.unsigned(storage, index);
                    if previous.is_some_and(|p| tick <= p) || u128::from(tick) >= grid_count {
                        return Err(failure(
                            "CAPTURE_CLOCK",
                            "Sparse ticks must be ordered, unique and inside the grid",
                        ));
                    }
                    previous = Some(tick);
                }
            }
            let origin = optional_string(raw.get("time_origin"))?;
            let mut timing = BTreeMap::new();
            if let Some(value) = raw
                .get("source_timing")
                .filter(|v| !matches!(v, PiglogJson::Null))
            {
                for (name, descriptor) in object(Some(value))? {
                    if descriptor
                        .as_object()
                        .is_some_and(|map| map.contains_key("block"))
                    {
                        timing.insert(
                            name.clone(),
                            storage(descriptor, &result.blocks, &block_ids, Some(count), true)?,
                        );
                    }
                }
            }
            let mut clock = PiglogClock {
                id,
                kind,
                tick_hz,
                grid_count,
                sample_count: count,
                origin,
                indices,
                segments: Vec::new(),
                source_metadata: raw.clone(),
                timing,
            };
            clock.segments = build_segments(
                &result,
                &clock,
                limits.max_segments - segment_count,
                &mut segment_text_bytes,
                cancelled,
            )?;
            segment_count += clock.segments.len();
            clock_ids.insert(clock.id.clone(), result.clocks.len());
            result.clocks.push(clock);
        }
        let mut channel_ids = BTreeSet::new();
        for raw in raw_channels {
            cancel(cancelled)?;
            object(Some(raw))?;
            let id = identifier(raw.get("id"))?;
            if !channel_ids.insert(id.clone()) {
                return Err(failure("PIGLOG_DUPLICATE", "Duplicate channel identity"));
            }
            let name = raw
                .get("name")
                .and_then(PiglogJson::as_str)
                .filter(|v| {
                    !v.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\x1c'..='\x1f'))
                        .is_empty()
                })
                .ok_or_else(|| failure("PIGLOG_CHANNEL", "Missing channel name"))?
                .to_owned();
            let unit = optional_string(raw.get("unit"))?;
            let clock_id = identifier(raw.get("clock_id"))?;
            let clock_index = *clock_ids
                .get(&clock_id)
                .ok_or_else(|| failure("PIGLOG_REFERENCE", "Channel references an absent clock"))?;
            let count =
                uint(raw.get("sample_count"), 1, limits.max_clock_samples as u128)? as usize;
            let clock = &result.clocks[clock_index];
            if count > clock.sample_count
                || (clock.kind == PiglogGridKind::Dense && count != clock.sample_count)
            {
                return Err(failure(
                    "CAPTURE_COUNT",
                    "Channel sample count exceeds or disagrees with its clock",
                ));
            }
            let source_storage = storage(
                raw.get("source_storage")
                    .ok_or_else(|| failure("PIGLOG_STORAGE", "Missing source storage"))?,
                &result.blocks,
                &block_ids,
                Some(count),
                false,
            )?;
            let canonical_storage = storage(
                raw.get("canonical_storage")
                    .ok_or_else(|| failure("PIGLOG_STORAGE", "Missing canonical storage"))?,
                &result.blocks,
                &block_ids,
                Some(count),
                false,
            )?;
            let validity = raw
                .get("validity")
                .ok_or_else(|| failure("PIGLOG_VALIDITY", "Missing validity declaration"))?;
            object(Some(validity))?;
            if validity.get("encoding").and_then(PiglogJson::as_str) != Some("u8")
                || uint(validity.get("valid_value"), 1, 1).ok() != Some(1)
            {
                return Err(failure(
                    "PIGLOG_VALIDITY",
                    "Validity must retain u8 bytes with valid_value1",
                ));
            }
            let block_id = identifier(validity.get("block"))?;
            let block_index = *block_ids
                .get(&block_id)
                .ok_or_else(|| failure("PIGLOG_REFERENCE", "Missing validity block"))?;
            if result.blocks[block_index].byte_length != count {
                return Err(failure(
                    "CAPTURE_COUNT",
                    "Validity storage differs from channel count",
                ));
            }
            result.channels.push(PiglogChannel {
                id,
                name,
                unit,
                clock_id,
                sample_count: count,
                source_storage,
                canonical_storage,
                validity_storage: PiglogStorage {
                    kind: PiglogType::U8,
                    endian: PiglogEndian::Little,
                    block_id,
                    block_index,
                },
                source_metadata: raw.clone(),
                clock_index,
            });
        }
        cancel(cancelled)?;
        Ok(result)
    }
    pub fn observation(&self, channel_index: usize, index: usize) -> Option<PiglogObservation> {
        let channel = self.channels.get(channel_index)?;
        if index >= channel.sample_count {
            return None;
        }
        let clock = &self.clocks[channel.clock_index];
        let tick = self.tick_at(channel.clock_index, index)?;
        let segment_index = clock.segments.partition_point(|s| s.stop <= index);
        let segment = &clock.segments[segment_index];
        Some(PiglogObservation {
            channel_id: channel.id.clone(),
            clock_id: clock.id.clone(),
            index,
            tick,
            tick_hz: clock.tick_hz,
            value: self.word(&channel.canonical_storage, index),
            raw_value: self.word(&channel.source_storage, index),
            validity_byte: self.unsigned(&channel.validity_storage, index) as u8,
            native_rate: segment.native_rate.clone(),
            session_id: segment.session_id.clone(),
            raw_locator: self.locator(&channel.source_storage, index),
            canonical_locator: self.locator(&channel.canonical_storage, index),
            validity_locator: self.locator(&channel.validity_storage, index),
            tick_locator: clock.indices.as_ref().map(|s| self.locator(s, index)),
            segment_index,
        })
    }
    pub fn observation_ref(
        &self,
        channel_index: usize,
        index: usize,
    ) -> Option<PiglogObservationRef<'_>> {
        let channel = self.channels.get(channel_index)?;
        if index >= channel.sample_count {
            return None;
        }
        let clock = &self.clocks[channel.clock_index];
        let tick = self.tick_at(channel.clock_index, index)?;
        let segment_index = clock.segments.partition_point(|s| s.stop <= index);
        let segment = clock.segments.get(segment_index)?;
        Some(PiglogObservationRef {
            channel_id: &channel.id,
            clock_id: &clock.id,
            index,
            tick,
            tick_hz: clock.tick_hz,
            value: self.word(&channel.canonical_storage, index),
            raw_value: self.word(&channel.source_storage, index),
            validity_byte: self.unsigned(&channel.validity_storage, index) as u8,
            native_rate: segment.native_rate.as_ref(),
            session_id: segment.session_id.as_deref(),
            raw_locator: self.locator_ref(&channel.source_storage, index),
            canonical_locator: self.locator_ref(&channel.canonical_storage, index),
            validity_locator: self.locator_ref(&channel.validity_storage, index),
            tick_locator: clock.indices.as_ref().map(|s| self.locator_ref(s, index)),
            segment_index,
        })
    }
    fn word(&self, storage: &PiglogStorage, index: usize) -> PiglogNumber {
        let block = &self.blocks[storage.block_index];
        let at = block.byte_offset + index * storage.kind.width();
        let bytes = &self.source[at..at + storage.kind.width()];
        let unsigned = match storage.endian {
            PiglogEndian::Little => bytes
                .iter()
                .rev()
                .fold(0_u64, |v, b| (v << 8) | u64::from(*b)),
            PiglogEndian::Big => bytes.iter().fold(0_u64, |v, b| (v << 8) | u64::from(*b)),
        };
        match storage.kind {
            PiglogType::I16 => PiglogNumber::Signed(i64::from(unsigned as u16 as i16)),
            PiglogType::I32 => PiglogNumber::Signed(i64::from(unsigned as u32 as i32)),
            PiglogType::F32 => PiglogNumber::F32Bits(unsigned as u32),
            _ => PiglogNumber::Unsigned(unsigned),
        }
    }
    fn unsigned(&self, storage: &PiglogStorage, index: usize) -> u64 {
        let PiglogNumber::Unsigned(value) = self.word(storage, index) else {
            unreachable!("validated unsigned timing storage")
        };
        value
    }
    fn locator(&self, storage: &PiglogStorage, index: usize) -> PiglogLocator {
        PiglogLocator {
            block_id: storage.block_id.clone(),
            byte_offset: self.blocks[storage.block_index].byte_offset
                + index * storage.kind.width(),
            byte_length: storage.kind.width(),
        }
    }
    fn locator_ref<'a>(&'a self, storage: &'a PiglogStorage, index: usize) -> PiglogLocatorRef<'a> {
        PiglogLocatorRef {
            block_id: &storage.block_id,
            byte_offset: self.blocks[storage.block_index].byte_offset
                + index * storage.kind.width(),
            byte_length: storage.kind.width(),
        }
    }
    pub fn tick_at(&self, clock_index: usize, index: usize) -> Option<u64> {
        let clock = self.clocks.get(clock_index)?;
        if index >= clock.sample_count {
            return None;
        }
        Some(
            clock
                .indices
                .as_ref()
                .map_or(index as u64, |s| self.unsigned(s, index)),
        )
    }
    pub fn timing_at(
        &self,
        clock_index: usize,
        index: usize,
    ) -> Option<BTreeMap<String, PiglogTimingObservation>> {
        let clock = self.clocks.get(clock_index)?;
        if index >= clock.sample_count {
            return None;
        }
        Some(
            clock
                .timing
                .iter()
                .map(|(name, s)| {
                    (
                        name.clone(),
                        PiglogTimingObservation {
                            value: self.unsigned(s, index),
                            locator: self.locator(s, index),
                        },
                    )
                })
                .collect(),
        )
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn source_name(&self) -> &str {
        &self.name
    }
    pub fn manifest_bytes(&self) -> &[u8] {
        &self.source[self.manifest_range.clone()]
    }
    pub fn manifest_hash(&self) -> &str {
        &self.manifest_hash
    }
    pub fn manifest_crc32(&self) -> &str {
        &self.manifest_crc
    }
    pub fn manifest(&self) -> &PiglogJson {
        &self.manifest
    }
    pub fn source_metadata(&self) -> &PiglogJson {
        &self.source_metadata
    }
    pub fn blocks(&self) -> &[PiglogBlock] {
        &self.blocks
    }
    pub fn block_bytes(&self, index: usize) -> Option<&[u8]> {
        let block = self.blocks.get(index)?;
        Some(&self.source[block.byte_offset..block.byte_offset + block.byte_length])
    }
    pub fn clocks(&self) -> &[PiglogClock] {
        &self.clocks
    }
    pub fn channels(&self) -> &[PiglogChannel] {
        &self.channels
    }
}
fn cancel(cancelled: &dyn Fn() -> bool) -> Result<(), PiglogError> {
    if cancelled() {
        Err(failure(
            "IMPORT_CANCELLED",
            "Piglog reading cancelled; no partial document was published",
        ))
    } else {
        Ok(())
    }
}
fn checksums(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<(String, u32), PiglogError> {
    let mut sha = Sha256::new();
    let mut crc = flate2::Crc::new();
    for chunk in bytes.chunks(64 * 1024) {
        cancel(cancelled)?;
        sha.update(chunk);
        crc.update(chunk);
    }
    Ok((format!("{:x}", sha.finalize()), crc.sum()))
}
fn zero(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<(), PiglogError> {
    for chunk in bytes.chunks(64 * 1024) {
        cancel(cancelled)?;
        if chunk.iter().any(|&b| b != 0) {
            return Err(failure(
                "PIGLOG_PADDING",
                "Nonzero alignment or unassigned bytes",
            ));
        }
    }
    Ok(())
}
fn object(value: Option<&PiglogJson>) -> Result<&BTreeMap<String, PiglogJson>, PiglogError> {
    value
        .and_then(PiglogJson::as_object)
        .ok_or_else(|| failure("PIGLOG_STRUCTURE", "Expected metadata object"))
}
fn array(
    value: Option<&PiglogJson>,
    limit: usize,
    nonempty: bool,
) -> Result<&[PiglogJson], PiglogError> {
    let values = value
        .and_then(PiglogJson::as_array)
        .ok_or_else(|| failure("PIGLOG_STRUCTURE", "Expected metadata array"))?;
    if values.len() > limit || (nonempty && values.is_empty()) {
        return Err(failure(
            "PIGLOG_LIMIT",
            "Metadata array count is outside its bound",
        ));
    }
    Ok(values)
}
fn identifier(value: Option<&PiglogJson>) -> Result<String, PiglogError> {
    let value = value
        .and_then(PiglogJson::as_str)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 160
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        })
        .ok_or_else(|| failure("PIGLOG_ID", "Invalid source identifier"))?;
    Ok(value.into())
}
fn uint(value: Option<&PiglogJson>, minimum: u128, maximum: u128) -> Result<u128, PiglogError> {
    let raw = value
        .and_then(PiglogJson::number_literal)
        .ok_or_else(|| failure("PIGLOG_INTEGER", "Expected bounded integer"))?;
    let value = if raw == "-0" {
        Some(0)
    } else if raw.bytes().all(|b| b.is_ascii_digit()) {
        raw.parse::<u128>().ok()
    } else {
        None
    };
    value
        .filter(|v| *v >= minimum && *v <= maximum)
        .ok_or_else(|| failure("PIGLOG_INTEGER", "Integer is outside its declared bound"))
}
fn optional_string(value: Option<&PiglogJson>) -> Result<Option<String>, PiglogError> {
    match value {
        None | Some(PiglogJson::Null) => Ok(None),
        Some(PiglogJson::String(value)) => Ok(Some(value.clone())),
        _ => Err(failure(
            "PIGLOG_STRUCTURE",
            "Expected literal string or unknown value",
        )),
    }
}
fn storage(
    value: &PiglogJson,
    blocks: &[PiglogBlock],
    ids: &BTreeMap<String, usize>,
    count: Option<usize>,
    timing: bool,
) -> Result<PiglogStorage, PiglogError> {
    object(Some(value))?;
    let kind = match value.get("type").and_then(PiglogJson::as_str) {
        Some("u8") => PiglogType::U8,
        Some("u16") if timing => PiglogType::U16,
        Some("s16") if !timing => PiglogType::I16,
        Some("u32") => PiglogType::U32,
        Some("s32") if !timing => PiglogType::I32,
        Some("u64") if timing => PiglogType::U64,
        Some("f32") if !timing => PiglogType::F32,
        _ => return Err(failure("PIGLOG_STORAGE", "Unsupported storage type")),
    };
    let endian = match value.get("endian").and_then(PiglogJson::as_str) {
        Some("le") => PiglogEndian::Little,
        Some("be") => PiglogEndian::Big,
        None if kind == PiglogType::U8 && value.get("endian").is_none() => PiglogEndian::Little,
        _ => {
            return Err(failure(
                "PIGLOG_STORAGE",
                "Missing or unsupported storage byte order",
            ));
        }
    };
    let block_id = identifier(value.get("block"))?;
    let block_index = *ids
        .get(&block_id)
        .ok_or_else(|| failure("PIGLOG_REFERENCE", "Storage references an absent block"))?;
    let length = blocks[block_index].byte_length;
    if !length.is_multiple_of(kind.width()) || count.is_some_and(|n| n * kind.width() != length) {
        return Err(failure(
            "CAPTURE_COUNT",
            "Storage length differs from its declared word count",
        ));
    }
    Ok(PiglogStorage {
        kind,
        endian,
        block_id,
        block_index,
    })
}
fn rate(value: &PiglogJson) -> Result<PiglogRate, PiglogError> {
    let literal = value
        .number_literal()
        .ok_or_else(|| failure("PIGLOG_RATE", "Expected positive finite numeric rate"))?;
    if !literal.contains(['.', 'e', 'E']) && uint(Some(value), 1, u128::from(u64::MAX)).is_err() {
        return Err(failure("PIGLOG_RATE", "Integer rate exceeds64bits"));
    }
    if !literal
        .parse::<f64>()
        .is_ok_and(|v| v.is_finite() && v > 0.0)
    {
        return Err(failure("PIGLOG_RATE", "Rate must be positive and finite"));
    }
    Ok(PiglogRate {
        literal: literal.into(),
    })
}
fn build_segments(
    document: &PiglogDocument,
    clock: &PiglogClock,
    limit: usize,
    segment_text_bytes: &mut usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<PiglogSegment>, PiglogError> {
    const FIELDS: [&str; 5] = ["session_index", "client_port", "service_port", "daq", "odt"];
    let raw = &clock.source_metadata;
    let declared = raw
        .get("source_rate_hz")
        .filter(|v| !matches!(v, PiglogJson::Null))
        .map(rate)
        .transpose()?;
    let changed = match raw.get("source_rate_changed_between_sessions") {
        None => false,
        Some(PiglogJson::Bool(value)) => *value,
        _ => {
            return Err(failure(
                "PIGLOG_SESSION",
                "Rate-change flag must be boolean",
            ));
        }
    };
    let timing = raw.get("source_timing");
    let routes = timing.and_then(|v| v.get("session_routes"));
    if !routes.is_some_and(truthy) {
        if changed || FIELDS.iter().any(|key| clock.timing.contains_key(*key)) {
            return Err(failure(
                "PIGLOG_SESSION",
                "Session/rate evidence is incomplete",
            ));
        }
        let (native_rate, evidence) = if declared.is_some() {
            (declared, "declared-source-rate")
        } else if clock.kind == PiglogGridKind::Dense {
            (
                Some(PiglogRate {
                    literal: clock.tick_hz.to_string(),
                }),
                "dense-grid-rate",
            )
        } else {
            (None, "not-recorded")
        };
        if clock.sample_count > 0 && limit == 0 {
            return Err(failure("PIGLOG_LIMIT", "Native segment budget exceeded"));
        }
        let evidence = PiglogJson::Object(BTreeMap::from([(
            "kind".into(),
            PiglogJson::String(evidence.into()),
        )]));
        if clock.sample_count > 0 {
            charge_segment_text(segment_text_bytes, native_rate.as_ref(), None, &evidence)?;
        }
        return Ok(if clock.sample_count == 0 {
            Vec::new()
        } else {
            vec![PiglogSegment {
                start: 0,
                stop: clock.sample_count,
                native_rate,
                session_id: None,
                evidence,
            }]
        });
    }
    let routes = array(routes, 8192, true)?;
    if FIELDS
        .iter()
        .any(|field| !clock.timing.contains_key(*field))
    {
        return Err(failure(
            "PIGLOG_SESSION",
            "Missing per-sample route columns",
        ));
    }
    struct Route {
        index: usize,
        rate: PiglogRate,
        expected: Option<u128>,
        seen: usize,
    }
    let mut route_map = BTreeMap::new();
    let mut rates = Vec::new();
    for (index, route) in routes.iter().enumerate() {
        cancel(cancelled)?;
        object(Some(route))?;
        let mut key = [0_u128; 5];
        for (position, field) in FIELDS.iter().enumerate() {
            key[position] = uint(route.get(field), 0, MAX_U64_GRID)?;
        }
        let native_rate = rate(
            route
                .get("rate_hz")
                .ok_or_else(|| failure("PIGLOG_RATE", "Missing route rate"))?,
        )?;
        let expected = route
            .get("count")
            .map(|v| uint(Some(v), 0, MAX_U64_GRID))
            .transpose()?;
        if !rates.iter().any(|r| rate_equal(r, &native_rate)) {
            rates.push(native_rate.clone());
        }
        if route_map
            .insert(
                key,
                Route {
                    index,
                    rate: native_rate,
                    expected,
                    seen: 0,
                },
            )
            .is_some()
        {
            return Err(failure(
                "PIGLOG_SESSION",
                "Duplicate/conflicting route identity",
            ));
        }
    }
    if declared
        .as_ref()
        .is_some_and(|r| rates.len() != 1 || !rate_equal(r, &rates[0]))
    {
        return Err(failure(
            "PIGLOG_RATE",
            "Constant source rate contradicts route rates",
        ));
    }
    if raw.get("source_rate_changed_between_sessions").is_some() && changed != (rates.len() > 1) {
        return Err(failure(
            "PIGLOG_RATE",
            "Rate-change flag contradicts recorded routes",
        ));
    }
    if let Some(values) = raw.get("source_rates_hz") {
        let mut recorded = Vec::new();
        for value in array(Some(values), 8192, false)? {
            let value = rate(value)?;
            if !recorded.iter().any(|r| rate_equal(r, &value)) {
                recorded.push(value);
            }
        }
        if rates.len() != recorded.len()
            || rates
                .iter()
                .any(|r| !recorded.iter().any(|other| rate_equal(r, other)))
        {
            return Err(failure(
                "PIGLOG_RATE",
                "Recorded rate list contradicts route rates",
            ));
        }
    }
    let absolute = clock.timing.get("capture_timestamp");
    let origin = timing
        .and_then(|v| v.get("common_origin_capture_timestamp_nanoseconds"))
        .filter(|v| !matches!(v, PiglogJson::Null));
    let exact_origin = if let (Some(origin), Some(_)) = (origin, absolute) {
        let literal = origin
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| failure("PIGLOG_CLOCK", "Invalid exact capture origin"))?;
        if clock.tick_hz != 1_000_000_000
            || timing
                .and_then(|v| v.get("capture_timestamp"))
                .and_then(|v| v.get("unit"))
                .and_then(PiglogJson::as_str)
                != Some("ns-since-unix-epoch")
        {
            return Err(failure(
                "PIGLOG_CLOCK",
                "Unsupported absolute/relative timing relationship",
            ));
        }
        Some(
            literal
                .parse::<u128>()
                .map_err(|_| failure("PIGLOG_CLOCK", "Invalid exact capture origin"))?,
        )
    } else {
        None
    };
    let mut previous = None;
    let mut segments: Vec<PiglogSegment> = Vec::new();
    for index in 0..clock.sample_count {
        cancel(cancelled)?;
        let mut key = [0_u128; 5];
        for (position, field) in FIELDS.iter().enumerate() {
            key[position] = u128::from(document.unsigned(&clock.timing[*field], index));
        }
        let route = route_map
            .get_mut(&key)
            .ok_or_else(|| failure("PIGLOG_SESSION", "Sample references an absent route"))?;
        route.seen += 1;
        if previous != Some(key) {
            if segments.len() >= limit {
                return Err(failure("PIGLOG_LIMIT", "Native segment budget exceeded"));
            }
            if let Some(last) = segments.last_mut() {
                last.stop = index;
            }
            let session_id = format!("xcp:{}:{}:{}", key[1], key[2], key[0]);
            let evidence = PiglogJson::Object(BTreeMap::from([
                (
                    "kind".into(),
                    PiglogJson::String("declared-xcp-route".into()),
                ),
                (
                    "route_index".into(),
                    PiglogJson::Number(route.index.to_string()),
                ),
            ]));
            charge_segment_text(
                segment_text_bytes,
                Some(&route.rate),
                Some(&session_id),
                &evidence,
            )?;
            segments.push(PiglogSegment {
                start: index,
                stop: clock.sample_count,
                native_rate: Some(route.rate.clone()),
                session_id: Some(session_id),
                evidence,
            });
            previous = Some(key);
        }
        if let (Some(origin), Some(absolute)) = (exact_origin, absolute) {
            let capture = u128::from(document.unsigned(absolute, index));
            let tick = clock
                .indices
                .as_ref()
                .map_or(index as u64, |s| document.unsigned(s, index));
            if capture.checked_sub(origin) != Some(u128::from(tick)) {
                return Err(failure(
                    "PIGLOG_CLOCK",
                    "Capture timestamp contradicts retained relative tick",
                ));
            }
        }
    }
    if route_map.values().any(|route| {
        route
            .expected
            .is_some_and(|count| count != route.seen as u128)
    }) {
        return Err(failure(
            "PIGLOG_SESSION",
            "Route counts differ from recorded sample columns",
        ));
    }
    Ok(segments)
}
fn truthy(value: &PiglogJson) -> bool {
    match value {
        PiglogJson::Null => false,
        PiglogJson::Bool(value) => *value,
        PiglogJson::Number(value) => value.parse::<f64>().is_ok_and(|v| v != 0.0),
        PiglogJson::String(value) => !value.is_empty(),
        PiglogJson::Array(value) => !value.is_empty(),
        PiglogJson::Object(value) => !value.is_empty(),
    }
}
fn charge_segment_text(
    total: &mut usize,
    rate: Option<&PiglogRate>,
    session: Option<&str>,
    evidence: &PiglogJson,
) -> Result<(), PiglogError> {
    let bytes = rate
        .map_or(0, |r| r.literal.len())
        .saturating_add(session.map_or(0, str::len))
        .saturating_add(evidence.compact_json().len());
    *total = total.saturating_add(bytes);
    if *total > MAX_SEGMENT_TEXT_BYTES {
        return Err(failure(
            "PIGLOG_LIMIT",
            "Aggregate native segment text exceeds32MiB; no segment text was truncated",
        ));
    }
    Ok(())
}
fn rate_equal(a: &PiglogRate, b: &PiglogRate) -> bool {
    let integer = |value: &PiglogRate| {
        if value.literal.bytes().all(|b| b.is_ascii_digit()) {
            value.literal.parse::<u128>().ok()
        } else {
            None
        }
    };
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => a == b,
        (Some(a), None) => b
            .literal
            .parse::<f64>()
            .is_ok_and(|b| b.fract() == 0.0 && b as u128 == a),
        (None, Some(b)) => a
            .literal
            .parse::<f64>()
            .is_ok_and(|a| a.fract() == 0.0 && a as u128 == b),
        (None, None) => a.literal.parse::<f64>().ok() == b.literal.parse::<f64>().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn crc(bytes: &[u8]) -> u32 {
        let mut crc = flate2::Crc::new();
        crc.update(bytes);
        crc.sum()
    }
    fn fixture(sparse: bool) -> (Value, Vec<(String, Vec<u8>)>) {
        let mut blocks = vec![
            (
                "raw".into(),
                [1_f32, 2., 3., 4.]
                    .iter()
                    .flat_map(|v| v.to_be_bytes())
                    .collect(),
            ),
            (
                "values".into(),
                [10_f32, 20., 30., 40.]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect(),
            ),
            ("valid".into(), vec![1, 0, 2, 1]),
        ];
        let mut clock = json!({"id":"clock","kind":if sparse{"sparse_integer_grid_u64"}else{"dense_integer_grid"},"rate_hz":if sparse{1000}else{50},"grid_count":if sparse{151}else{4},"time_origin":"synthetic-capture-origin"});
        if sparse {
            blocks.push((
                "ticks".into(),
                [0_u64, 20, 100, 150]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect(),
            ));
            clock["index_block"] = json!("ticks");
            clock["index_endian"] = json!("le");
        }
        (
            json!({"format":"piggie.piglog","version":1,"source":{"name":"SYNTHETIC","sha256":"a".repeat(64)},"data_policy":{"interpolation":"none","extrapolation":"none","common_span_clipping":"none"},"clocks":[clock],"channels":[{"id":"channel","name":"Synthetic.Channel","unit":"raw-unit","clock_id":"clock","sample_count":4,"source_storage":{"type":"f32","endian":"be","block":"raw"},"canonical_storage":{"type":"f32","endian":"le","block":"values"},"validity":{"encoding":"u8","valid_value":1,"block":"valid"},"source_path":"SYNTHETIC.Path","package_ref":{"kind":"channel","id":"SYNTHETIC.Path"},"provenance":{"kind":"synthetic-only"}}]}),
            blocks,
        )
    }
    fn encode(mut manifest: Value, blocks: &[(String, Vec<u8>)]) -> Vec<u8> {
        let mut payload = Vec::new();
        let mut directory = Vec::new();
        for (id, bytes) in blocks {
            directory.push(json!({"id":id,"offset":payload.len(),"length":bytes.len(),"crc32":format!("{:08x}",crc(bytes))}));
            payload.extend_from_slice(bytes);
            payload.resize(payload.len().next_multiple_of(8), 0);
        }
        manifest["blocks"] = json!(directory);
        let raw = serde_json::to_vec(&manifest).unwrap();
        encode_raw(&raw, &payload)
    }
    fn encode_raw(raw: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut bytes = b"PIGLOG1\n".to_vec();
        bytes.extend((raw.len() as u32).to_le_bytes());
        bytes.extend(crc(raw).to_le_bytes());
        bytes.extend(raw);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        bytes.extend(payload);
        bytes
    }
    #[test]
    fn synthetic_sparse_words_validity_and_exact_source_locators_are_preserved() {
        assert_eq!(crc(b"123456789"), 0xcbf43926);
        let (manifest, blocks) = fixture(true);
        let bytes = encode(manifest, &blocks);
        let document = PiglogDocument::from_bytes(&bytes, "SYNTHETIC.piglog").unwrap();
        assert_eq!(document.source_bytes(), bytes);
        assert_eq!(document.source_hash(), crate::offline_file::hash(&bytes));
        for (index, tick) in [0, 20, 100, 150].into_iter().enumerate() {
            let value = document.observation(0, index).unwrap();
            assert_eq!(value.tick, tick);
            assert_eq!(value.tick_hz, 1000);
            assert_eq!(
                value.raw_value,
                PiglogNumber::F32Bits(((index + 1) as f32).to_bits())
            );
            assert_eq!(
                value.value,
                PiglogNumber::F32Bits((((index + 1) * 10) as f32).to_bits())
            );
            assert_eq!(value.validity_byte, [1, 0, 2, 1][index]);
            assert_eq!(value.valid(), [true, false, false, true][index]);
            assert_eq!(value.native_rate, None);
            assert_eq!(value.session_id, None);
            assert_eq!(value.raw_locator.block_id, "raw");
            assert_eq!(value.tick_locator.unwrap().byte_length, 8);
            assert_eq!(
                &bytes[value.raw_locator.byte_offset..value.raw_locator.byte_offset + 4],
                &((index + 1) as f32).to_be_bytes()
            );
        }
        assert!(document.observation(0, 4).is_none());
        assert!(document.observation(1, 0).is_none());
    }
    fn routes_fixture() -> (Value, Vec<(String, Vec<u8>)>) {
        let (mut manifest, mut blocks) = fixture(true);
        let mut timing = json!({"transport":"xcp-on-ethernet-udp"});
        for (name, kind, width, values) in [
            ("session_index", "u32", 4, vec![0_u64; 4]),
            ("client_port", "u16", 2, vec![100, 100, 200, 200]),
            ("service_port", "u16", 2, vec![5555; 4]),
            ("daq", "u16", 2, vec![2; 4]),
            ("odt", "u8", 1, vec![0; 4]),
        ] {
            blocks.push((
                name.into(),
                values
                    .into_iter()
                    .flat_map(|v| v.to_le_bytes()[..width].to_vec())
                    .collect(),
            ));
            timing[name] = json!({"type":kind,"block":name});
            if kind != "u8" {
                timing[name]["endian"] = json!("le");
            }
        }
        timing["session_routes"] = json!([{"session_index":0,"client_port":100,"service_port":5555,"daq":2,"odt":0,"rate_hz":50,"count":2},{"session_index":0,"client_port":200,"service_port":5555,"daq":2,"odt":0,"rate_hz":20,"count":2}]);
        manifest["clocks"][0]["source_timing"] = timing;
        manifest["clocks"][0]["source_rate_changed_between_sessions"] = json!(true);
        manifest["clocks"][0]["source_rates_hz"] = json!([20, 50]);
        (manifest, blocks)
    }
    #[test]
    fn repeated_long_rate_lexemes_cannot_amplify_native_segment_storage() {
        let (mut manifest, mut blocks) = routes_fixture();
        let count = 34;
        manifest["channels"][0]["sample_count"] = json!(count);
        manifest["clocks"][0]["grid_count"] = json!(count);
        manifest["clocks"][0]["source_rate_changed_between_sessions"] = json!(false);
        manifest["clocks"][0]
            .as_object_mut()
            .unwrap()
            .remove("source_rates_hz");
        for route in manifest["clocks"][0]["source_timing"]["session_routes"]
            .as_array_mut()
            .unwrap()
        {
            route["rate_hz"] = json!("SYNTHETIC_RATE_WORD");
            route["count"] = json!(count / 2);
        }
        for (id, bytes) in &mut blocks {
            let width = match id.as_str() {
                "valid" | "odt" => 1,
                "client_port" | "service_port" | "daq" => 2,
                "ticks" => 8,
                _ => 4,
            };
            let words = (0..count).map(|i| match id.as_str() {
                "raw" => u64::from(1_f32.to_bits()),
                "values" => u64::from(2_f32.to_bits()),
                "valid" => 1,
                "ticks" => i as u64,
                "client_port" => {
                    if i % 2 == 0 {
                        100
                    } else {
                        200
                    }
                }
                "service_port" => 5555,
                "daq" => 2,
                _ => 0,
            });
            *bytes = words
                .flat_map(|v| {
                    if id == "raw" {
                        (v as u32).to_be_bytes().to_vec()
                    } else {
                        v.to_le_bytes()[..width].to_vec()
                    }
                })
                .collect();
        }
        let long = format!("1.{}", "0".repeat(1024 * 1024 - 2));
        let bytes = rewrite(&encode(manifest, &blocks), |text| {
            text.replace("\"SYNTHETIC_RATE_WORD\"", &long)
        });
        match PiglogDocument::from_bytes(&bytes, "SYNTHETIC bounded rate amplification") {
            Err(error) => assert!(error.to_string().contains("segment text"), "{error}"),
            Ok(doc) => panic!(
                "Accepted{}segments with{}copiedratebytes from{}sourcebytes",
                doc.clocks()[0].segments.len(),
                doc.clocks()[0]
                    .segments
                    .iter()
                    .map(|s| s.native_rate.as_ref().unwrap().literal.len())
                    .sum::<usize>(),
                bytes.len()
            ),
        }
    }
    #[test]
    fn borrowed_observation_preserves_every_owned_word_locator_and_metadata_reference() {
        let (manifest, mut blocks) = routes_fixture();
        blocks[1].1[..4].copy_from_slice(&0x7fc01234_u32.to_le_bytes());
        let doc =
            PiglogDocument::from_bytes(&encode(manifest, &blocks), "SYNTHETIC borrowed words")
                .unwrap();
        for index in 0..4 {
            let value = doc.observation_ref(0, index).unwrap();
            assert_eq!(value.to_owned(), doc.observation(0, index).unwrap());
            assert_eq!(value.channel_id.as_ptr(), doc.channels()[0].id.as_ptr());
            assert!(std::ptr::eq(
                value.native_rate.unwrap(),
                doc.clocks()[0].segments[value.segment_index]
                    .native_rate
                    .as_ref()
                    .unwrap()
            ));
        }
        assert_eq!(
            doc.observation_ref(0, 0).unwrap().value,
            PiglogNumber::F32Bits(0x7fc01234)
        );
        assert!(!doc.observation_ref(0, 0).unwrap().finite());
        assert!(doc.observation_ref(0, 4).is_none());
        assert!(doc.observation_ref(1, 0).is_none());
    }
    #[test]
    fn a_single_long_recorded_rate_remains_lossless_and_is_borrowed_without_copying() {
        let (mut manifest, blocks) = fixture(false);
        manifest["clocks"][0]["source_rate_hz"] = json!("SYNTHETIC_SINGLE_RATE");
        let rate = format!("1.{}", "0".repeat(1024 * 1024 - 2));
        let bytes = rewrite(&encode(manifest, &blocks), |text| {
            text.replace("\"SYNTHETIC_SINGLE_RATE\"", &rate)
        });
        let doc = PiglogDocument::from_bytes(&bytes, "SYNTHETIC one long rate").unwrap();
        let rate_ref = doc.clocks()[0].segments[0].native_rate.as_ref().unwrap();
        assert_eq!(rate_ref.literal, rate);
        for index in 0..4 {
            assert!(std::ptr::eq(
                doc.observation_ref(0, index).unwrap().native_rate.unwrap(),
                rate_ref
            ));
        }
    }
    #[test]
    fn route_identity_rates_and_absolute_nanoseconds_are_preserved_without_float_clocks() {
        let (mut manifest, mut blocks) = routes_fixture();
        let origin = 1_788_219_524_718_717_800_u64;
        manifest["clocks"][0]["rate_hz"] = json!(1_000_000_000_u64);
        manifest["clocks"][0]["source_timing"]["common_origin_capture_timestamp_nanoseconds"] =
            json!(origin.to_string());
        manifest["clocks"][0]["source_timing"]["capture_timestamp"] =
            json!({"block":"absolute","type":"u64","endian":"le","unit":"ns-since-unix-epoch"});
        blocks.push((
            "absolute".into(),
            [0, 20, 100, 150]
                .iter()
                .flat_map(|tick| (origin + tick).to_le_bytes())
                .collect(),
        ));
        let bytes = encode(manifest, &blocks);
        let document = PiglogDocument::from_bytes(&bytes, "SYNTHETIC.piglog").unwrap();
        assert_eq!(document.clocks()[0].segments.len(), 2);
        for index in 0..4 {
            let sample = document.observation(0, index).unwrap();
            assert_eq!(
                sample.native_rate.unwrap().literal,
                if index < 2 { "50" } else { "20" }
            );
            assert_eq!(
                sample.session_id.as_deref(),
                Some(if index < 2 {
                    "xcp:100:5555:0"
                } else {
                    "xcp:200:5555:0"
                })
            );
            assert_eq!(sample.segment_index, usize::from(index >= 2));
        }
        assert_eq!(
            document.observation(0, 1).unwrap().fraction_parts(),
            ("20".into(), "1000000000".into())
        );
        let timing = document.timing_at(0, 2).unwrap();
        assert_eq!(timing["capture_timestamp"].value, origin + 100);
        assert_eq!(timing["client_port"].value, 200);
        assert_eq!(
            &bytes[timing["client_port"].locator.byte_offset
                ..timing["client_port"].locator.byte_offset + 2],
            &200_u16.to_le_bytes()
        );
    }
    fn rewrite(bytes: &[u8], change: impl FnOnce(String) -> String) -> Vec<u8> {
        let length = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        let data = (16 + length).next_multiple_of(8);
        let raw = change(String::from_utf8(bytes[16..16 + length].to_vec()).unwrap());
        encode_raw(raw.as_bytes(), &bytes[data..])
    }
    #[test]
    fn lossless_metadata_numbers_private_keys_and_package_references_remain_distinct() {
        const BIG: &str =
            "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        let (mut manifest, blocks) = fixture(true);
        manifest["future"] = json!({"integer":"NUMBER_PLACEHOLDER","string":BIG,"decimal":"DECIMAL_PLACEHOLDER","$serde_json::private::Number":{"literal":"untouched"},"$serde_json::private::RawValue":{"literal":"also untouched"}});
        let bytes = rewrite(&encode(manifest, &blocks), |s| {
            s.replace("\"NUMBER_PLACEHOLDER\"", BIG)
                .replace("\"DECIMAL_PLACEHOLDER\"", "1.2500e-005")
        });
        let document = PiglogDocument::from_bytes(&bytes, "SYNTHETIC.piglog").unwrap();
        let future = document.manifest().get("future").unwrap();
        assert_eq!(future.get("integer"), Some(&PiglogJson::Number(BIG.into())));
        assert_eq!(future.get("string"), Some(&PiglogJson::String(BIG.into())));
        assert_eq!(
            future.get("decimal").unwrap().number_literal(),
            Some("1.2500e-005")
        );
        assert!(
            future
                .get("$serde_json::private::Number")
                .unwrap()
                .as_object()
                .is_some()
        );
        assert!(
            future
                .get("$serde_json::private::RawValue")
                .unwrap()
                .as_object()
                .is_some()
        );
        assert_eq!(
            json::read(future.compact_json().as_bytes(), &|| false).unwrap(),
            *future
        );
        assert!(
            future
                .compact_json()
                .contains(&format!("\"integer\":{BIG}"))
        );
        assert!(
            future
                .compact_json()
                .contains(&format!("\"string\":\"{BIG}\""))
        );
        assert_eq!(
            document.channels()[0]
                .source_metadata
                .get("source_path")
                .unwrap()
                .as_str(),
            Some("SYNTHETIC.Path")
        );
        assert_eq!(
            document.channels()[0]
                .source_metadata
                .get("package_ref")
                .unwrap()
                .get("id")
                .unwrap()
                .as_str(),
            Some("SYNTHETIC.Path")
        );
        assert_eq!(
            document.manifest_hash(),
            crate::offline_file::hash(document.manifest_bytes())
        );
        assert_ne!(
            document.source_hash(),
            document
                .manifest()
                .get("source")
                .unwrap()
                .get("sha256")
                .unwrap()
                .as_str()
                .unwrap()
        );
    }
    #[test]
    fn independent_dense_u32_sparse_prefix_counts_and_unknown_units_are_not_normalized() {
        let (manifest, blocks) = fixture(false);
        let dense =
            PiglogDocument::from_bytes(&encode(manifest, &blocks), "SYNTHETIC.piglog").unwrap();
        assert_eq!(dense.clocks()[0].kind, PiglogGridKind::Dense);
        for index in 0..4 {
            let sample = dense.observation(0, index).unwrap();
            assert_eq!(sample.tick, index as u64);
            assert_eq!(sample.native_rate.unwrap().literal, "50");
            assert!(sample.tick_locator.is_none());
            assert_eq!(sample.session_id, None);
        }
        let (mut manifest, mut blocks) = fixture(true);
        manifest["clocks"][0]["kind"] = json!("sparse_integer_grid");
        manifest["clocks"][0]
            .as_object_mut()
            .unwrap()
            .remove("index_endian");
        manifest["clocks"][0]["grid_count"] = json!(181);
        blocks[3].1 = [0_u32, 20, 100, 150, 180]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        manifest["clocks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"slow","kind":"dense_integer_grid","rate_hz":2,"grid_count":2}));
        let mut channel = manifest["channels"][0].clone();
        channel["id"] = json!("slow-channel");
        channel["clock_id"] = json!("slow");
        channel["sample_count"] = json!(2);
        channel["unit"] = Value::Null;
        for (role, id, endian) in [
            ("source_storage", "slow-raw", true),
            ("canonical_storage", "slow-values", false),
        ] {
            channel[role]["block"] = json!(id);
            blocks.push((
                id.into(),
                [5_f32, 6.]
                    .iter()
                    .flat_map(|v| {
                        if endian {
                            v.to_be_bytes()
                        } else {
                            v.to_le_bytes()
                        }
                    })
                    .collect(),
            ));
        }
        channel["validity"]["block"] = json!("slow-valid");
        blocks.push(("slow-valid".into(), vec![1, 1]));
        manifest["channels"].as_array_mut().unwrap().push(channel);
        let document =
            PiglogDocument::from_bytes(&encode(manifest, &blocks), "SYNTHETIC.piglog").unwrap();
        assert_eq!(document.clocks()[0].sample_count, 5);
        assert_eq!(document.channels()[0].sample_count, 4);
        assert_eq!(document.tick_at(0, 4), Some(180));
        assert!(document.observation(0, 4).is_none());
        assert_eq!(
            document
                .observation(0, 3)
                .unwrap()
                .tick_locator
                .unwrap()
                .byte_length,
            4
        );
        assert_eq!(document.channels()[1].unit, None);
        assert_eq!(
            document.observation(1, 1).unwrap().fraction_parts(),
            ("1".into(), "2".into())
        );
    }
    #[test]
    fn nan_payload_infinity_negative_zero_and_literal_validity_bytes_are_preserved() {
        let (manifest, mut blocks) = fixture(true);
        blocks[1].1 = [0x7fc01234_u32, 0x80000000, 0x7f800000, 0x42200000]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let bytes = encode(manifest, &blocks);
        let document = PiglogDocument::from_bytes(&bytes, "SYNTHETIC.piglog").unwrap();
        let nan = document.observation(0, 0).unwrap();
        assert_eq!(nan.value, PiglogNumber::F32Bits(0x7fc01234));
        assert!(nan.valid());
        assert!(!nan.finite());
        assert!(nan.value.approximate().is_nan());
        assert_eq!(
            document.observation(0, 1).unwrap().value,
            PiglogNumber::F32Bits(0x80000000)
        );
        assert!(
            document
                .observation(0, 1)
                .unwrap()
                .value
                .approximate()
                .is_sign_negative()
        );
        assert_eq!(
            document.observation(0, 2).unwrap().value,
            PiglogNumber::F32Bits(0x7f800000)
        );
        assert_eq!(document.observation(0, 2).unwrap().validity_byte, 2);
        assert_eq!(document.block_bytes(1).unwrap(), blocks[1].1);
        assert_eq!(document.source_bytes(), bytes);
    }
    #[test]
    fn route_counts_rates_identity_and_absolute_tick_contradictions_fail_closed() {
        for case in [
            "missing-column",
            "duplicate-route",
            "unknown-route",
            "wrong-count",
            "wrong-rate",
            "wrong-list",
            "wrong-flag",
            "missing-routes",
        ] {
            let (mut manifest, mut blocks) = routes_fixture();
            match case {
                "missing-column" => {
                    manifest["clocks"][0]["source_timing"]
                        .as_object_mut()
                        .unwrap()
                        .remove("client_port");
                }
                "duplicate-route" => {
                    let copy = manifest["clocks"][0]["source_timing"]["session_routes"][0].clone();
                    manifest["clocks"][0]["source_timing"]["session_routes"]
                        .as_array_mut()
                        .unwrap()
                        .push(copy);
                }
                "unknown-route" => {
                    blocks
                        .iter_mut()
                        .find(|(id, _)| id == "client_port")
                        .unwrap()
                        .1 = [999_u16; 4].iter().flat_map(|v| v.to_le_bytes()).collect()
                }
                "wrong-count" => {
                    manifest["clocks"][0]["source_timing"]["session_routes"][0]["count"] = json!(3)
                }
                "wrong-rate" => manifest["clocks"][0]["source_rate_hz"] = json!(1_000_000_000),
                "wrong-list" => manifest["clocks"][0]["source_rates_hz"] = json!([20, 51]),
                "wrong-flag" => {
                    manifest["clocks"][0]["source_rate_changed_between_sessions"] = json!(false)
                }
                _ => {
                    manifest["clocks"][0]["source_timing"]
                        .as_object_mut()
                        .unwrap()
                        .remove("session_routes");
                }
            }
            assert!(
                PiglogDocument::from_bytes(&encode(manifest, &blocks), "SYNTHETIC.piglog").is_err(),
                "accepted {case}"
            );
        }
        let (mut manifest, mut blocks) = routes_fixture();
        let origin = 1_788_219_524_718_717_800_u64;
        manifest["clocks"][0]["rate_hz"] = json!(1_000_000_000);
        manifest["clocks"][0]["source_timing"]["common_origin_capture_timestamp_nanoseconds"] =
            json!(origin.to_string());
        manifest["clocks"][0]["source_timing"]["capture_timestamp"] =
            json!({"block":"absolute","type":"u64","endian":"le","unit":"ns-since-unix-epoch"});
        blocks.push((
            "absolute".into(),
            [0, 21, 100, 150]
                .iter()
                .flat_map(|tick| (origin + tick).to_le_bytes())
                .collect(),
        ));
        assert_eq!(
            PiglogDocument::from_bytes(&encode(manifest, &blocks), "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_CLOCK"
        );
    }
    #[test]
    fn names_containing_only_legacy_whitespace_are_rejected() {
        let (mut manifest, blocks) = fixture(true);
        manifest["channels"][0]["name"] = json!("\u{001c}\u{001d}\u{001e}\u{001f}");
        assert_eq!(
            PiglogDocument::from_bytes(&encode(manifest, &blocks), "SYNTHETIC.piglog")
                .expect_err("blank native name must not become an identity")
                .code(),
            "PIGLOG_CHANNEL"
        );
    }
    #[test]
    fn u64_sparse_ticks_and_inclusive_u128_grid_frequency_bounds_remain_exact() {
        let (mut manifest, mut blocks) = fixture(true);
        manifest["clocks"][0]["grid_count"] = json!("GRID_WORD");
        manifest["clocks"][0]["rate_hz"] = json!("RATE_WORD");
        blocks[3].1 = [u64::MAX - 3, u64::MAX - 2, u64::MAX - 1, u64::MAX]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let bytes = rewrite(&encode(manifest, &blocks), |s| {
            s.replace("\"GRID_WORD\"", "18446744073709551616")
                .replace("\"RATE_WORD\"", "18446744073709551616")
        });
        let document = PiglogDocument::from_bytes(&bytes, "SYNTHETIC.piglog").unwrap();
        assert_eq!(document.clocks()[0].tick_hz, 1_u128 << 64);
        assert_eq!(document.clocks()[0].grid_count, 1_u128 << 64);
        assert_eq!(
            document.observation(0, 3).unwrap().fraction_parts(),
            ("18446744073709551615".into(), "18446744073709551616".into())
        );
        assert_eq!(document.observation(0, 3).unwrap().native_rate, None);
    }
    #[test]
    fn large_integer_rates_never_become_equal_by_binary64_rounding() {
        let (mut manifest, blocks) = routes_fixture();
        for index in 0..2 {
            manifest["clocks"][0]["source_timing"]["session_routes"][index]["rate_hz"] =
                json!(u64::MAX);
        }
        manifest["clocks"][0]["source_rate_hz"] = json!(u64::MAX);
        manifest["clocks"][0]["source_rates_hz"] = json!([u64::MAX]);
        manifest["clocks"][0]["source_rate_changed_between_sessions"] = json!(false);
        assert!(
            PiglogDocument::from_bytes(&encode(manifest.clone(), &blocks), "SYNTHETIC.piglog")
                .is_ok()
        );
        manifest["clocks"][0]["source_timing"]["session_routes"][1]["rate_hz"] =
            json!(18446744073709551616_f64);
        assert_eq!(
            PiglogDocument::from_bytes(&encode(manifest, &blocks), "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_RATE"
        );
    }
    #[test]
    fn malformed_json_integrity_padding_and_unreferenced_blocks_fail_closed() {
        let (manifest, mut blocks) = fixture(true);
        blocks.push(("extra".into(), b"SYNTHETIC evidence".to_vec()));
        let bytes = encode(manifest, &blocks);
        let document = PiglogDocument::from_bytes(&bytes, "SYNTHETIC.piglog").unwrap();
        assert_eq!(document.block_bytes(4).unwrap(), b"SYNTHETIC evidence");
        let mut bad = bytes.clone();
        let offset = document.blocks()[4].byte_offset;
        bad[offset] ^= 1;
        assert_eq!(
            PiglogDocument::from_bytes(&bad, "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_BLOCK_CRC"
        );
        let mut bad = bytes.clone();
        bad[12] ^= 1;
        assert_eq!(
            PiglogDocument::from_bytes(&bad, "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_MANIFEST_CRC"
        );
        assert_eq!(
            PiglogDocument::from_bytes_with(
                &bytes,
                "SYNTHETIC.piglog",
                Some(&"0".repeat(64)),
                &PiglogLimits::default(),
                &|| false
            )
            .unwrap_err()
            .code(),
            "PIGLOG_HASH"
        );
        for raw in [
            b"{".as_slice(),
            b"{\"bad\":NaN}",
            b"{\"a\":1,\"a\":2}",
            b"{\"a\":1,\"\\u0061\":2}",
            b"{\"bad\":\"\xff\"}",
            b"{\"bad\":\"\\ud800\"}",
        ] {
            assert_eq!(
                PiglogDocument::from_bytes(&encode_raw(raw, b""), "SYNTHETIC.piglog")
                    .unwrap_err()
                    .code(),
                "PIGLOG_JSON"
            );
        }
        let bad = encode_raw(b"{\"bad\":1e999}", b"");
        assert_eq!(
            PiglogDocument::from_bytes(&bad, "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_METADATA"
        );
        let mut bad = bytes.clone();
        bad.extend([0; 8]);
        assert_eq!(
            PiglogDocument::from_bytes(&bad, "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_EXTENT"
        );
        let mut bad = bytes.clone();
        let end = document.blocks()[2].byte_offset + document.blocks()[2].byte_length;
        bad[end] = 1;
        assert_eq!(
            PiglogDocument::from_bytes(&bad, "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_PADDING"
        );
        assert_eq!(document.source_bytes(), bytes);
    }
    #[test]
    fn storage_types_and_scalar_word_endianness_are_explicit() {
        let (mut manifest, _) = fixture(false);
        manifest["clocks"][0]["grid_count"] = json!(2);
        manifest["channels"] = json!([]);
        let mut blocks = Vec::new();
        let cases = [
            ("u8", 1, [0_u64, 255], PiglogNumber::Unsigned(255)),
            ("s16", 2, [0xfffe, 0x7fff], PiglogNumber::Signed(32767)),
            (
                "s32",
                4,
                [0x80000000, 0x7fffffff],
                PiglogNumber::Signed(2147483647),
            ),
            (
                "u32",
                4,
                [0, u64::from(u32::MAX)],
                PiglogNumber::Unsigned(u64::from(u32::MAX)),
            ),
            (
                "f32",
                4,
                [0x80000000, 0x3fc00000],
                PiglogNumber::F32Bits(0x3fc00000),
            ),
        ];
        for (index, (kind, width, values, _)) in cases.iter().enumerate() {
            let raw = format!("raw{index}");
            let canonical = format!("canonical{index}");
            let valid = format!("valid{index}");
            blocks.push((
                raw.clone(),
                values
                    .iter()
                    .flat_map(|v| v.to_be_bytes()[8 - width..].to_vec())
                    .collect(),
            ));
            blocks.push((
                canonical.clone(),
                values
                    .iter()
                    .flat_map(|v| v.to_le_bytes()[..*width].to_vec())
                    .collect(),
            ));
            blocks.push((valid.clone(), vec![1, 1]));
            manifest["channels"].as_array_mut().unwrap().push(json!({"id":format!("channel{index}"),"name":format!("SYNTHETIC {kind}"),"unit":"","clock_id":"clock","sample_count":2,"source_storage":{"type":kind,"endian":"be","block":raw},"canonical_storage":{"type":kind,"endian":"le","block":canonical},"validity":{"encoding":"u8","valid_value":1,"block":valid}}));
        }
        let bytes = encode(manifest, &blocks);
        let document = PiglogDocument::from_bytes(&bytes, "SYNTHETIC.piglog").unwrap();
        for (index, (_, _, _, expected)) in cases.iter().enumerate() {
            let value = document.observation(index, 1).unwrap();
            assert_eq!(value.raw_value, *expected);
            assert_eq!(value.value, *expected);
            assert_eq!(document.channels()[index].unit, Some("".into()));
        }
    }
    #[test]
    fn malformed_clock_counts_declarations_and_directory_extents_never_fall_back() {
        for case in [
            "sparse-duplicate",
            "sparse-backwards",
            "sparse-outside",
            "channel-count",
            "validity-count",
            "unknown-kind",
            "bad-policy",
            "duplicate-channel",
            "bad-storage",
            "overlap",
            "block-id",
        ] {
            let (mut manifest, mut blocks) = fixture(true);
            match case {
                "sparse-duplicate" => {
                    blocks[3].1 = [0_u64, 20, 20, 150]
                        .iter()
                        .flat_map(|v| v.to_le_bytes())
                        .collect()
                }
                "sparse-backwards" => {
                    blocks[3].1 = [0_u64, 20, 19, 150]
                        .iter()
                        .flat_map(|v| v.to_le_bytes())
                        .collect()
                }
                "sparse-outside" => {
                    blocks[3].1 = [0_u64, 20, 100, 151]
                        .iter()
                        .flat_map(|v| v.to_le_bytes())
                        .collect()
                }
                "channel-count" => manifest["channels"][0]["sample_count"] = json!(5),
                "validity-count" => blocks[2].1 = vec![1],
                "unknown-kind" => manifest["clocks"][0]["kind"] = json!("future-grid"),
                "bad-policy" => manifest["data_policy"]["interpolation"] = json!("linear"),
                "duplicate-channel" => {
                    let copy = manifest["channels"][0].clone();
                    manifest["channels"].as_array_mut().unwrap().push(copy);
                }
                "bad-storage" => manifest["channels"][0]["source_storage"]["type"] = json!("u64"),
                "block-id" => blocks[0].0 = "bad id".into(),
                _ => {}
            }
            let mut bytes = encode(manifest, &blocks);
            if case == "overlap" {
                bytes = rewrite(&bytes, |s| s.replace("\"offset\":16", "\"offset\":0"));
            }
            assert!(
                PiglogDocument::from_bytes(&bytes, "SYNTHETIC.piglog").is_err(),
                "accepted {case}"
            );
        }
    }
    #[test]
    fn configured_native_budgets_metadata_bounds_and_cancellation_are_explicit() {
        let (manifest, blocks) = fixture(true);
        let bytes = encode(manifest, &blocks);
        let original = bytes.clone();
        for limits in [
            PiglogLimits {
                max_file_bytes: 16,
                ..Default::default()
            },
            PiglogLimits {
                max_manifest_bytes: 2,
                ..Default::default()
            },
            PiglogLimits {
                max_blocks: 1,
                ..Default::default()
            },
            PiglogLimits {
                max_clock_samples: 3,
                ..Default::default()
            },
            PiglogLimits {
                max_clock_work: 3,
                ..Default::default()
            },
        ] {
            assert_eq!(
                PiglogDocument::from_bytes_with(&bytes, "SYNTHETIC.piglog", None, &limits, &|| {
                    false
                })
                .unwrap_err()
                .code(),
                "PIGLOG_LIMIT"
            );
        }
        let (routes, blocks) = routes_fixture();
        let routes = encode(routes, &blocks);
        assert_eq!(
            PiglogDocument::from_bytes_with(
                &routes,
                "SYNTHETIC.piglog",
                None,
                &PiglogLimits {
                    max_segments: 1,
                    ..Default::default()
                },
                &|| false
            )
            .unwrap_err()
            .code(),
            "PIGLOG_LIMIT"
        );
        let checks = std::cell::Cell::new(0);
        let cancelled = || {
            let next = checks.get() + 1;
            checks.set(next);
            next >= 20
        };
        assert_eq!(
            PiglogDocument::from_bytes_with(
                &bytes,
                "SYNTHETIC.piglog",
                None,
                &PiglogLimits::default(),
                &cancelled
            )
            .unwrap_err()
            .code(),
            "IMPORT_CANCELLED"
        );
        assert_eq!(checks.get(), 20);
        assert_eq!(bytes, original);
        let huge=encode_raw(b"{\"n\":115792089237316195423570985008687907853269984665640564039457584007913129639936}",b"");
        assert_eq!(
            PiglogDocument::from_bytes(&huge, "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_LIMIT"
        );
        let nested = format!("{}0{}", "[".repeat(65), "]".repeat(65));
        assert_eq!(
            PiglogDocument::from_bytes(&encode_raw(nested.as_bytes(), b""), "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_LIMIT"
        );
        assert_eq!(
            PiglogDocument::from_bytes(&encode_raw(b"0", b""), "SYNTHETIC.piglog")
                .unwrap_err()
                .code(),
            "PIGLOG_STRUCTURE"
        );
    }
}
