//! Offline classic SocketCAN candump and operator-selected integer DBC candidates.
//! Arrival clocks, raw integers and source bytes are evidence, not ECU validity.
use std::{cmp::Ordering, collections::BTreeMap, fmt, io::Read, sync::Arc};

#[path = "can/stream.rs"]
mod stream;
pub use stream::CanStreamLimits;
#[path = "can/graph_index.rs"]
mod graph_index;
pub use graph_index::{CanGraphGroup, CanGraphIndex, CanGraphLimits};

#[cfg(test)]
#[path = "can/stream_tests.rs"]
mod stream_tests;

pub const MAX_CAN_BYTES: usize = 128 * 1024 * 1024;
/// Default file-ingestion ceiling; independent from the legacy in-memory bound.
pub const MAX_CAN_STREAM_SOURCE_BYTES: usize = 64 * 1024 * 1024 * 1024;
pub const MAX_CAN_LINE_BYTES: usize = 65536;
pub const MAX_CAN_RECORDS: usize = 1_000_000;
pub const MAX_DBC_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_DBC_MESSAGES: usize = 4096;
pub const MAX_DBC_SIGNALS: usize = 16384;
pub const MAX_CAN_BUSES: usize = 4096;
pub const MAX_CAN_CLOCKS: usize = 16384;
pub const MAX_CAN_GZIP_MEMBERS: usize = 65536;
pub const CANDIDATE_MEANING: &str = "Selected DBC candidate quantities at recorded CAN arrival times; no ECU acquisition, sensor validity or tuning approval is established.";

#[derive(Debug, Clone)]
pub struct CanError {
    code: &'static str,
    line: Option<usize>,
    message: String,
}
impl CanError {
    pub fn code(&self) -> &'static str {
        self.code
    }
    pub fn line(&self) -> Option<usize> {
        self.line
    }
}
impl fmt::Display for CanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code)?;
        if let Some(line) = self.line {
            write!(f, " at line {line}")?;
        }
        write!(f, ": {}", self.message)
    }
}
impl std::error::Error for CanError {}
fn failure(code: &'static str, line: Option<usize>, message: impl Into<String>) -> CanError {
    CanError {
        code,
        line,
        message: message.into(),
    }
}

/// Source decimal parts retain every digit; coordinates never pass through f64.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanTimestamp {
    pub literal: String,
    pub whole: String,
    pub fractional: String,
}
impl CanTimestamp {
    fn parse(literal: &str) -> Option<Self> {
        let (whole, fractional) = literal.split_once('.').unwrap_or((literal, ""));
        if whole.is_empty()
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || (literal.contains('.') && fractional.is_empty())
            || !fractional.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        Some(Self {
            literal: literal.into(),
            whole: whole.into(),
            fractional: fractional.into(),
        })
    }
    pub fn compare_coordinate(&self, other: &Self) -> Ordering {
        let a = self.whole.trim_start_matches('0');
        let b = other.whole.trim_start_matches('0');
        a.len().cmp(&b.len()).then_with(|| a.cmp(b)).then_with(|| {
            let width = self.fractional.len().max(other.fractional.len());
            self.fractional
                .bytes()
                .chain(std::iter::repeat(b'0'))
                .take(width)
                .cmp(
                    other
                        .fractional
                        .bytes()
                        .chain(std::iter::repeat(b'0'))
                        .take(width),
                )
        })
    }
    /// Unreduced exact rational decimal coordinate; no binary rounding occurs.
    pub fn fraction_parts(&self) -> (String, String) {
        let fraction = self.fractional.trim_end_matches('0');
        let digits = format!("{}{fraction}", self.whole);
        let numerator = digits.trim_start_matches('0');
        (
            if numerator.is_empty() {
                "0".into()
            } else {
                numerator.into()
            },
            format!("1{}", "0".repeat(fraction.len())),
        )
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanFrame {
    pub sequence: usize,
    pub line_number: usize,
    pub byte_offset: usize,
    pub byte_length: usize,
    pub time: CanTimestamp,
    pub bus: String,
    pub clock_id: String,
    pub segment: u32,
    pub id_literal: String,
    pub frame_id: u32,
    pub extended: bool,
    pub payload: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanSummary {
    pub complete_scan: bool,
    pub physical_records: usize,
    pub complete_frames: usize,
    pub unparsed_records: usize,
    pub blank_records: usize,
    pub ignored_tail_records: usize,
    pub clock_segments: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanClock {
    pub id: String,
    pub bus: String,
    pub segment: u32,
    pub first_frame: usize,
    pub last_frame: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanRecordKind {
    Frame,
    Unparsed,
    IgnoredTail,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanRecord {
    pub kind: CanRecordKind,
    pub line_number: usize,
    pub byte_offset: usize,
    pub raw: Vec<u8>,
    pub literal: String,
    pub reason: Option<String>,
    pub frame: Option<CanFrame>,
}
#[derive(Debug, Clone)]
struct RecordIndex {
    start: u32,
    length: u32,
    frame: Option<(u32, u32)>,
    reason: Option<&'static str>,
    ignored: bool,
}
#[derive(Debug, Clone)]
pub struct CanDocument {
    source: Arc<[u8]>,
    text: Arc<[u8]>,
    source_name: String,
    source_hash: String,
    decompressed_hash: String,
    gzip: bool,
    records: Vec<RecordIndex>,
    frames: Vec<u32>,
    clocks: Vec<CanClock>,
    summary: CanSummary,
    disk: Option<Arc<stream::DiskStorage>>,
}
/// Complete source sizes and temporary storage; streamed documents retain no source Vec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanStorageStats {
    pub source_bytes: u64,
    pub decompressed_bytes: u64,
    pub scratch_bytes: u64,
}

/// Sequential, fallible frame access with a bounded independent read cache.
pub struct CanFrames<'a> {
    document: &'a CanDocument,
    disk: Option<stream::FrameCursor>,
    index: usize,
    failed: bool,
}
impl Iterator for CanFrames<'_> {
    type Item = Result<CanFrame, CanError>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.index >= self.document.summary.complete_frames {
            return None;
        }
        let next = match &mut self.disk {
            Some(cursor) => cursor.frame(self.index),
            None => self.document.try_frame(self.index),
        };
        self.index += 1;
        match next {
            Ok(Some(frame)) => Some(Ok(frame)),
            Ok(None) => {
                self.failed = true;
                Some(Err(failure(
                    "CAN_INDEX_INTEGRITY",
                    None,
                    "A complete indexed CAN frame is unavailable",
                )))
            }
            Err(error) => {
                self.failed = true;
                Some(Err(error))
            }
        }
    }
}
impl CanDocument {
    /// Scan and validate the entire source before publishing disk-backed evidence.
    pub fn from_reader_with(
        reader: impl Read,
        name: impl Into<String>,
        gzip: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CanError> {
        Self::from_reader_with_limits(reader, name, gzip, cancelled, CanStreamLimits::default())
    }
    pub fn from_reader_with_limits(
        reader: impl Read,
        name: impl Into<String>,
        gzip: bool,
        cancelled: &dyn Fn() -> bool,
        limits: CanStreamLimits,
    ) -> Result<Self, CanError> {
        stream::read_document(reader, name.into(), gzip, cancelled, limits)
    }
    pub fn from_bytes_with(
        source: &[u8],
        name: impl Into<String>,
        gzip: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CanError> {
        cancel(cancelled)?;
        let name = name.into();
        if source.len() > MAX_CAN_BYTES || name.len() > 65536 {
            return Err(failure(
                "CAN_LIMIT",
                None,
                "CAN source or source name exceeds its native bound",
            ));
        }
        let source: Arc<[u8]> = source.into();
        let text: Arc<[u8]> = if gzip {
            decompress(&source, cancelled)?.into()
        } else {
            source.clone()
        };
        let source_hash = crate::offline_file::hash(&source);
        let decompressed_hash = if gzip {
            crate::offline_file::hash(&text)
        } else {
            source_hash.clone()
        };
        let mut result = Self {
            text,
            source_hash,
            decompressed_hash,
            source,
            source_name: name,
            gzip,
            records: Vec::new(),
            frames: Vec::new(),
            clocks: Vec::new(),
            summary: CanSummary {
                complete_scan: true,
                physical_records: 0,
                complete_frames: 0,
                unparsed_records: 0,
                blank_records: 0,
                ignored_tail_records: 0,
                clock_segments: 0,
            },
            disk: None,
        };
        let mut previous: BTreeMap<String, (CanTimestamp, u32, usize)> = BTreeMap::new();
        let mut start = 0;
        for raw in result.text.split_inclusive(|b| *b == b'\n') {
            cancel(cancelled)?;
            let line = result.records.len() + 1;
            if line > MAX_CAN_RECORDS {
                return Err(failure(
                    "CAN_RECORD_LIMIT",
                    Some(line),
                    "CAN exceeds one million physical records; no partial document was published",
                ));
            }
            if raw.len() > MAX_CAN_LINE_BYTES {
                return Err(failure(
                    "CAN_LINE_LIMIT",
                    Some(line),
                    "CAN physical line exceeds 65536 bytes",
                ));
            }
            if !raw.is_ascii() {
                return Err(failure(
                    "CAN_ENCODING",
                    Some(line),
                    "CAN text must be ASCII",
                ));
            }
            let literal = std::str::from_utf8(raw)
                .unwrap()
                .trim_end_matches(['\r', '\n']);
            let mut index = RecordIndex {
                start: start as u32,
                length: raw.len() as u32,
                frame: None,
                reason: None,
                ignored: false,
            };
            match parse_frame(literal) {
                Ok(frame) => {
                    let sequence = result.frames.len();
                    let (segment, clock_index) = if let Some((time, segment, clock)) =
                        previous.get(frame.bus)
                    {
                        if frame.time.compare_coordinate(time) == Ordering::Less {
                            let next = segment.checked_add(1).ok_or_else(|| {
                                failure("CAN_CLOCK_LIMIT", Some(line), "CAN clock segment overflow")
                            })?;
                            (next, result.clocks.len())
                        } else {
                            (*segment, *clock)
                        }
                    } else {
                        if previous.len() >= MAX_CAN_BUSES {
                            return Err(failure(
                                "CAN_BUS_LIMIT",
                                Some(line),
                                "CAN exceeds 4096 recorded interfaces",
                            ));
                        }
                        (0, result.clocks.len())
                    };
                    if clock_index == result.clocks.len() {
                        if result.clocks.len() >= MAX_CAN_CLOCKS {
                            return Err(failure(
                                "CAN_CLOCK_LIMIT",
                                Some(line),
                                "CAN exceeds 16384 arrival-clock segments",
                            ));
                        }
                        result.clocks.push(CanClock {
                            id: clock_id(frame.bus, segment),
                            bus: frame.bus.into(),
                            segment,
                            first_frame: sequence,
                            last_frame: sequence,
                        });
                    }
                    result.clocks[clock_index].last_frame = sequence;
                    previous.insert(frame.bus.into(), (frame.time, segment, clock_index));
                    index.frame = Some((sequence as u32, segment));
                    result.frames.push(result.records.len() as u32);
                }
                Err(reason) => {
                    if start + raw.len() == result.text.len() && incomplete_tail(literal, reason) {
                        index.ignored = true;
                        index.reason = Some("incomplete final candump record at confirmed EOF");
                        result.summary.ignored_tail_records += 1;
                    } else {
                        index.reason = Some(reason);
                        result.summary.unparsed_records += 1;
                        if literal.trim_matches(recorded_space).is_empty() {
                            result.summary.blank_records += 1;
                        }
                    }
                }
            }
            result.records.push(index);
            start += raw.len();
        }
        cancel(cancelled)?;
        if result.frames.is_empty() {
            return Err(failure(
                "NO_SUPPORTED_CAN_FRAMES",
                None,
                "No complete classic CAN frames were found",
            ));
        }
        result.summary.physical_records = result.records.len();
        result.summary.complete_frames = result.frames.len();
        result.summary.clock_segments = result.clocks.len();
        Ok(result)
    }
    /// In-memory compatibility accessor. Disk-backed documents require `try_frame`.
    pub fn frame(&self, index: usize) -> Option<CanFrame> {
        self.record(*self.frames.get(index)? as usize)?.frame
    }
    /// Checked access is required for disk-backed sources; storage errors remain visible.
    pub fn try_frame(&self, index: usize) -> Result<Option<CanFrame>, CanError> {
        match &self.disk {
            Some(disk) => disk.frame(index),
            None => Ok(self.frame(index)),
        }
    }
    pub fn try_record(&self, index: usize) -> Result<Option<CanRecord>, CanError> {
        match &self.disk {
            Some(disk) => disk.record(index),
            None => Ok(self.record(index)),
        }
    }
    pub fn frames_with(&self) -> Result<CanFrames<'_>, CanError> {
        Ok(CanFrames {
            document: self,
            disk: self.disk.as_ref().map(|disk| disk.cursor()).transpose()?,
            index: 0,
            failed: false,
        })
    }
    /// In-memory compatibility accessor. Disk-backed documents require `try_record`.
    pub fn record(&self, index: usize) -> Option<CanRecord> {
        let entry = self.records.get(index)?;
        let raw = &self.text[entry.start as usize..(entry.start + entry.length) as usize];
        let literal = std::str::from_utf8(raw)
            .ok()?
            .trim_end_matches(['\r', '\n']);
        let frame = entry.frame.map(|(sequence, segment)| {
            let parsed = parse_frame(literal).expect("immutable indexed CAN frame");
            CanFrame {
                sequence: sequence as usize,
                line_number: index + 1,
                byte_offset: entry.start as usize,
                byte_length: entry.length as usize,
                time: parsed.time,
                bus: parsed.bus.into(),
                clock_id: clock_id(parsed.bus, segment),
                segment,
                id_literal: parsed.id_literal.into(),
                frame_id: parsed.ident,
                extended: parsed.extended,
                payload: parsed.payload,
            }
        });
        Some(CanRecord {
            kind: if frame.is_some() {
                CanRecordKind::Frame
            } else if entry.ignored {
                CanRecordKind::IgnoredTail
            } else {
                CanRecordKind::Unparsed
            },
            line_number: index + 1,
            byte_offset: entry.start as usize,
            raw: raw.to_vec(),
            literal: literal.into(),
            reason: entry.reason.map(str::to_owned),
            frame,
        })
    }
    pub fn source_bytes(&self) -> Option<&[u8]> {
        self.disk.is_none().then_some(&self.source)
    }
    pub fn decompressed_bytes(&self) -> Option<&[u8]> {
        self.disk.is_none().then_some(&self.text)
    }
    pub fn is_disk_backed(&self) -> bool {
        self.disk.is_some()
    }
    pub fn storage_stats(&self) -> CanStorageStats {
        self.disk.as_ref().map_or_else(
            || CanStorageStats {
                source_bytes: self.source.len() as u64,
                decompressed_bytes: self.text.len() as u64,
                scratch_bytes: 0,
            },
            |disk| disk.stats,
        )
    }
    pub fn source_name(&self) -> &str {
        &self.source_name
    }
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn decompressed_hash(&self) -> &str {
        &self.decompressed_hash
    }
    pub fn is_gzip(&self) -> bool {
        self.gzip
    }
    pub fn summary(&self) -> &CanSummary {
        &self.summary
    }
    pub fn clocks(&self) -> &[CanClock] {
        &self.clocks
    }
}
fn cancel(cancelled: &dyn Fn() -> bool) -> Result<(), CanError> {
    if cancelled() {
        Err(failure(
            "IMPORT_CANCELLED",
            None,
            "CAN inspection cancelled; no partial document was published",
        ))
    } else {
        Ok(())
    }
}
fn decompress(source: &[u8], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, CanError> {
    let mut remaining = source;
    let mut output = Vec::new();
    let mut members = 0;
    let mut chunk = [0; 64 * 1024];
    while !remaining.is_empty() {
        cancel(cancelled)?;
        if members >= MAX_CAN_GZIP_MEMBERS {
            return Err(failure(
                "CAN_GZIP_MEMBER_LIMIT",
                None,
                "CAN gzip exceeds 65536 members",
            ));
        }
        let before = remaining.len();
        let mut member = flate2::bufread::GzDecoder::new(remaining);
        loop {
            cancel(cancelled)?;
            let count = member.read(&mut chunk).map_err(|_| {
                failure(
                    "CAN_GZIP_INTEGRITY",
                    None,
                    "Compressed CAN data is truncated or failed a member integrity check",
                )
            })?;
            if count == 0 {
                break;
            }
            if output.len() + count > MAX_CAN_BYTES {
                return Err(failure(
                    "CAN_DECOMPRESSED_LIMIT",
                    None,
                    "Decompressed CAN exceeds 128 MiB; no prefix document was published",
                ));
            }
            output.extend_from_slice(&chunk[..count]);
        }
        remaining = member.into_inner();
        if remaining.len() >= before {
            return Err(failure(
                "CAN_GZIP_INTEGRITY",
                None,
                "Compressed CAN member made no progress",
            ));
        }
        members += 1;
        // Python's audited GzipFile permits zero padding after complete members.
        // Padding never waives any member's CRC/ISIZE/trailer validation.
        loop {
            cancel(cancelled)?;
            let zeros = remaining
                .iter()
                .take(chunk.len())
                .take_while(|&&b| b == 0)
                .count();
            remaining = &remaining[zeros..];
            if zeros < chunk.len() {
                break;
            }
        }
    }
    cancel(cancelled)?;
    Ok(output)
}
fn clock_id(bus: &str, segment: u32) -> String {
    format!("can-arrival:{bus}:segment:{segment}")
}
fn recorded_space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1f'
    )
}
struct ParsedFrame<'a> {
    time: CanTimestamp,
    bus: &'a str,
    id_literal: &'a str,
    ident: u32,
    extended: bool,
    payload: Vec<u8>,
}
fn parse_frame(literal: &str) -> Result<ParsedFrame<'_>, &'static str> {
    let mut parts = literal.split(recorded_space).filter(|s| !s.is_empty());
    let Some(time) = parts
        .next()
        .and_then(|s| s.strip_prefix('('))
        .and_then(|s| s.strip_suffix(')'))
        .and_then(CanTimestamp::parse)
    else {
        return Err("unsupported or malformed candump record");
    };
    let Some(bus) = parts.next() else {
        return Err("unsupported or malformed candump record");
    };
    let Some((id, payload)) = parts.next().and_then(|s| s.split_once('#')) else {
        return Err("unsupported or malformed candump record");
    };
    if parts.next().is_some()
        || !(3..=8).contains(&id.len())
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
        || !payload.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("unsupported or malformed candump record");
    }
    let ident = u32::from_str_radix(id, 16).unwrap();
    let extended = id.len() == 8;
    if ident > if extended { 0x1fff_ffff } else { 0x7ff } {
        return Err("CAN identifier outside the supported range");
    }
    if payload.len() > 16 {
        return Err("payload is outside classic CAN support");
    }
    if !payload.len().is_multiple_of(2) {
        return Err("incomplete final CAN payload byte");
    }
    let payload = payload
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    Ok(ParsedFrame {
        time,
        bus,
        id_literal: id,
        ident,
        extended,
        payload,
    })
}
fn incomplete_tail(literal: &str, reason: &str) -> bool {
    if reason == "incomplete final CAN payload byte" {
        return true;
    }
    let line = literal.trim_matches(recorded_space);
    let Some(rest) = line.strip_prefix('(') else {
        return false;
    };
    let Some((time, after)) = rest.split_once(')') else {
        return rest.is_empty()
            || if let Some((whole, fraction)) = rest.split_once('.') {
                !whole.is_empty()
                    && whole.bytes().all(|b| b.is_ascii_digit())
                    && fraction.bytes().all(|b| b.is_ascii_digit())
            } else {
                rest.bytes().all(|b| b.is_ascii_digit())
            };
    };
    if CanTimestamp::parse(time).is_none() {
        return false;
    }
    if after.is_empty() {
        return true;
    }
    if !after.starts_with(recorded_space) {
        return false;
    }
    let mut parts = after.split(recorded_space).filter(|s| !s.is_empty());
    if parts.next().is_none() {
        return false;
    }
    match parts.next() {
        None => true,
        Some(id) => {
            id.len() <= 8 && id.bytes().all(|b| b.is_ascii_hexdigit()) && parts.next().is_none()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanRawInteger {
    Unsigned(u64),
    Signed(i64),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanCandidateValidity {
    Unknown,
    Invalid,
}
#[derive(Debug, Clone, PartialEq)]
pub struct DbcObservation {
    pub name: String,
    pub unit: String,
    pub raw: Option<CanRawInteger>,
    /// Legacy binary64 candidate: (raw as f64) * factor + offset.
    pub value: Option<f64>,
    pub source_validity: CanCandidateValidity,
    pub reason: Option<String>,
    pub dbc_sha256: String,
}
#[derive(Debug, Clone)]
pub struct DbcDocument {
    source: Arc<[u8]>,
    source_hash: String,
    messages: BTreeMap<CanMessageKey, DbcMessage>,
    issues: Vec<DbcIssue>,
    signal_index: BTreeMap<CanMessageKey, BTreeMap<String, Option<usize>>>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CanMessageKey {
    pub frame_id: u32,
    pub extended: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct DbcSignal {
    pub name: String,
    pub start: u8,
    pub width: u8,
    pub little: bool,
    pub signed: bool,
    pub factor: f64,
    pub offset: f64,
    pub factor_literal: String,
    pub offset_literal: String,
    pub unit: String,
}
#[derive(Debug, Clone, PartialEq)]
pub struct DbcMessage {
    pub key: CanMessageKey,
    pub name: String,
    pub length: usize,
    pub signals: Vec<DbcSignal>,
    pub unsupported_reasons: Vec<String>,
}
impl DbcMessage {
    pub fn supported(&self) -> bool {
        self.unsupported_reasons.is_empty()
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbcIssue {
    pub line_number: usize,
    pub literal: String,
    pub reason: String,
    pub message: Option<CanMessageKey>,
}
impl DbcDocument {
    pub fn from_bytes(source: &[u8]) -> Result<Self, CanError> {
        Self::from_bytes_with(source, &|| false)
    }
    pub fn from_bytes_with(source: &[u8], cancelled: &dyn Fn() -> bool) -> Result<Self, CanError> {
        cancel(cancelled)?;
        if source.len() > MAX_DBC_BYTES {
            return Err(failure(
                "DBC_SIZE_LIMIT",
                None,
                "DBC exceeds the 4 MiB native limit",
            ));
        }
        let text = std::str::from_utf8(source.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(source))
            .map_err(|_| failure("DBC_ENCODING", None, "DBC requires strict UTF-8 text"))?;
        let mut result = Self {
            source: source.into(),
            source_hash: crate::offline_file::hash(source),
            messages: BTreeMap::new(),
            issues: Vec::new(),
            signal_index: BTreeMap::new(),
        };
        let mut current = None;
        let mut signal_count = 0;
        let mut namespace_symbols = false;
        for (index, line) in text.lines().enumerate() {
            cancel(cancelled)?;
            let number = index + 1;
            if line.len() > MAX_CAN_LINE_BYTES {
                return Err(failure(
                    "DBC_LINE_LIMIT",
                    Some(number),
                    "DBC line exceeds 65536 bytes",
                ));
            }
            let trimmed = line.trim_start();
            let bare = trimmed.trim_end();
            if result.messages.is_empty()
                && bare
                    .strip_prefix("NS_")
                    .is_some_and(|rest| rest.trim() == ":")
            {
                namespace_symbols = true;
                continue;
            }
            if namespace_symbols {
                // NS_ lists names of grammar symbols, not actual declarations.
                // Arguments or another section terminate the list and must still
                // pass through the ordinary fail-closed declaration handling.
                if bare.is_empty() || dbc_namespace_symbol(bare) {
                    continue;
                }
                namespace_symbols = false;
            }
            if line.starts_with("BO_") {
                match dbc_message(line) {
                    Some((key, name, length)) => {
                        if result.messages.len() >= MAX_DBC_MESSAGES
                            && !result.messages.contains_key(&key)
                        {
                            return Err(failure(
                                "DBC_MESSAGE_LIMIT",
                                Some(number),
                                "DBC exceeds 4096 message identities",
                            ));
                        }
                        let duplicate = result.messages.contains_key(&key);
                        let reasons = result
                            .messages
                            .get(&key)
                            .map(|m| m.unsupported_reasons.clone())
                            .unwrap_or_default();
                        result.messages.insert(
                            key,
                            DbcMessage {
                                key,
                                name,
                                length,
                                signals: Vec::new(),
                                unsupported_reasons: reasons,
                            },
                        );
                        current = Some(key);
                        if duplicate {
                            result.issue(Some(key), number, line, "duplicate DBC message identity");
                        }
                        if length > 8 {
                            result.issue(
                                Some(key),
                                number,
                                line,
                                "CAN FD or oversized DBC message is outside classic CAN support",
                            );
                        }
                    }
                    None => {
                        current = None;
                        result.issue(
                            None,
                            number,
                            line,
                            "malformed or out-of-range DBC message identity",
                        );
                    }
                }
            } else if trimmed.starts_with("SIG_VALTYPE_") || trimmed.starts_with("SG_MUL_VAL_") {
                let ident = if matches!(bare, "SIG_VALTYPE_" | "SG_MUL_VAL_") {
                    current
                } else {
                    trimmed.split_whitespace().nth(1).and_then(dbc_id_token)
                };
                result.issue(
                    ident,
                    number,
                    line,
                    "floating-point or multiplexed DBC definitions are not supported",
                );
            } else if trimmed.starts_with("SG_") {
                let Some(key) = current else {
                    result.issue(
                        None,
                        number,
                        line,
                        "DBC signal has no supported message header",
                    );
                    continue;
                };
                match dbc_signal(trimmed) {
                    Some(signal) => {
                        signal_count += 1;
                        if signal_count > MAX_DBC_SIGNALS {
                            return Err(failure(
                                "DBC_SIGNAL_LIMIT",
                                Some(number),
                                "DBC exceeds 16384 integer signal declarations",
                            ));
                        }
                        if result.messages[&key]
                            .signals
                            .iter()
                            .any(|s| s.name == signal.name)
                        {
                            result.issue(Some(key), number, line, "duplicate DBC signal name");
                        }
                        result.messages.get_mut(&key).unwrap().signals.push(signal);
                    }
                    None => result.issue(
                        Some(key),
                        number,
                        line,
                        "unsupported or malformed DBC integer signal definition",
                    ),
                }
            }
        }
        // Declarations can precede BO_. Never activate a later message for an
        // identity already marked as floating-point or multiplexed.
        for issue in &result.issues {
            if let Some(message) = issue.message.and_then(|key| result.messages.get_mut(&key))
                && !message.unsupported_reasons.contains(&issue.reason)
            {
                message.unsupported_reasons.push(issue.reason.clone());
            }
        }
        for (key, message) in &result.messages {
            if !message.supported() {
                continue;
            }
            let mut index = BTreeMap::new();
            for (position, signal) in message.signals.iter().enumerate() {
                cancel(cancelled)?;
                index
                    .entry(signal.name.clone())
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(position));
            }
            result.signal_index.insert(*key, index);
        }
        cancel(cancelled)?;
        Ok(result)
    }
    fn issue(&mut self, key: Option<CanMessageKey>, line: usize, literal: &str, reason: &str) {
        if let Some(message) = key.and_then(|key| self.messages.get_mut(&key))
            && !message.unsupported_reasons.iter().any(|r| r == reason)
        {
            message.unsupported_reasons.push(reason.into());
        }
        self.issues.push(DbcIssue {
            line_number: line,
            literal: literal.into(),
            reason: reason.into(),
            message: key,
        });
    }
    /// Decode one explicitly named signal without calculating unrelated quantities.
    pub fn decode_signal(&self, frame: &CanFrame, signal_name: &str) -> Option<DbcObservation> {
        let key = CanMessageKey {
            frame_id: frame.frame_id,
            extended: frame.extended,
        };
        let message = self
            .messages
            .get(&key)
            .filter(|message| message.supported())?;
        let index = (*self.signal_index.get(&key)?.get(signal_name)?)?;
        let signal = message
            .signals
            .get(index)
            .filter(|signal| signal.name == signal_name)?;
        Some(self.decode_value(frame, message, signal))
    }
    /// The scaled quantity alone, for callers that decode a whole log. `None`
    /// wherever [`Self::decode`] would report no value.
    pub fn decode_number(
        &self,
        payload: &[u8],
        message: &DbcMessage,
        signal: &DbcSignal,
    ) -> Option<f64> {
        if payload.len() != message.length || payload.len() > 8 {
            return None;
        }
        let number = match dbc_integer(payload, signal).ok()? {
            CanRawInteger::Unsigned(value) => value as f64,
            CanRawInteger::Signed(value) => value as f64,
        };
        let value = number * signal.factor + signal.offset;
        value.is_finite().then_some(value)
    }
    pub fn decode(&self, frame: &CanFrame) -> Vec<DbcObservation> {
        let key = CanMessageKey {
            frame_id: frame.frame_id,
            extended: frame.extended,
        };
        let Some(message) = self.messages.get(&key).filter(|m| m.supported()) else {
            return Vec::new();
        };
        message
            .signals
            .iter()
            .map(|signal| self.decode_value(frame, message, signal))
            .collect()
    }
    fn decode_value(
        &self,
        frame: &CanFrame,
        message: &DbcMessage,
        signal: &DbcSignal,
    ) -> DbcObservation {
        let decoded = if frame.payload.len() != message.length || frame.payload.len() > 8 {
            Err("Recorded payload length differs from the selected DBC message")
        } else {
            dbc_integer(&frame.payload, signal)
        };
        let (raw, value, reason) = match decoded {
            Ok(raw) => {
                let number = match raw {
                    CanRawInteger::Unsigned(value) => value as f64,
                    CanRawInteger::Signed(value) => value as f64,
                };
                let value = number * signal.factor + signal.offset;
                if value.is_finite() {
                    (Some(raw), Some(value), None)
                } else {
                    (
                        Some(raw),
                        None,
                        Some("Decoded DBC quantity is not finite".into()),
                    )
                }
            }
            Err(reason) => (None, None, Some(reason.into())),
        };
        DbcObservation {
            name: signal.name.clone(),
            unit: signal.unit.clone(),
            raw,
            value,
            source_validity: if reason.is_some() {
                CanCandidateValidity::Invalid
            } else {
                CanCandidateValidity::Unknown
            },
            reason,
            dbc_sha256: self.source_hash.clone(),
        }
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn messages(&self) -> &BTreeMap<CanMessageKey, DbcMessage> {
        &self.messages
    }
    pub fn issues(&self) -> &[DbcIssue] {
        &self.issues
    }
}
fn dbc_namespace_symbol(name: &str) -> bool {
    matches!(
        name,
        "NS_DESC_"
            | "CM_"
            | "BA_DEF_"
            | "BA_"
            | "VAL_"
            | "CAT_DEF_"
            | "CAT_"
            | "FILTER"
            | "BA_DEF_DEF_"
            | "EV_DATA_"
            | "ENVVAR_DATA_"
            | "SGTYPE_"
            | "SGTYPE_VAL_"
            | "BA_DEF_SGTYPE_"
            | "BA_SGTYPE_"
            | "SIG_TYPE_REF_"
            | "VAL_TABLE_"
            | "SIG_GROUP_"
            | "SIG_VALTYPE_"
            | "SIGTYPE_VALTYPE_"
            | "BO_TX_BU_"
            | "BA_DEF_REL_"
            | "BA_REL_"
            | "BA_DEF_DEF_REL_"
            | "BU_SG_REL_"
            | "BU_EV_REL_"
            | "BU_BO_REL_"
            | "SG_MUL_VAL_"
    )
}
fn dbc_key(ident: u64) -> Option<CanMessageKey> {
    if ident > u32::MAX as u64 || ident & 0x6000_0000 != 0 {
        return None;
    }
    let extended = ident & 0x8000_0000 != 0;
    let frame_id = (ident & 0x1fff_ffff) as u32;
    if !extended && frame_id > 0x7ff {
        return None;
    }
    Some(CanMessageKey { frame_id, extended })
}
fn dbc_id_token(token: &str) -> Option<CanMessageKey> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse::<u64>().ok().and_then(dbc_key)
}
fn dbc_message(line: &str) -> Option<(CanMessageKey, String, usize)> {
    let rest = line.strip_prefix("BO_")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let split = rest.find(char::is_whitespace)?;
    let key = dbc_id_token(&rest[..split])?;
    let (name, after) = rest[split..].trim_start().split_once(':')?;
    if name.is_empty() || !after.starts_with(char::is_whitespace) {
        return None;
    }
    let mut fields = after.split_whitespace();
    let length = fields.next()?;
    if !length.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let length = length.parse::<usize>().ok()?;
    fields.next()?;
    Some((key, name.into(), length))
}
fn dbc_signal(line: &str) -> Option<DbcSignal> {
    let rest = line.strip_prefix("SG_")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let (name, after) = rest.trim_start().split_once(':')?;
    let name = name.trim();
    if name.is_empty() || !name.chars().all(|c| c == '_' || c.is_alphanumeric()) {
        return None;
    }
    let (bits, after) = after.trim_start().split_once('@')?;
    let (start, width) = bits.split_once('|')?;
    if !start.bytes().all(|b| b.is_ascii_digit()) || !width.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let start = start.parse::<u8>().ok()?;
    let width = width.parse::<u8>().ok()?;
    if start > 63 || !(1..=64).contains(&width) {
        return None;
    }
    let mut order = after.chars();
    let little = match order.next()? {
        '0' => false,
        '1' => true,
        _ => return None,
    };
    let signed = match order.next()? {
        '+' => false,
        '-' => true,
        _ => return None,
    };
    let parameters = order.as_str().trim_start().strip_prefix('(')?;
    let (parameters, after) = parameters.split_once(')')?;
    let (factor, offset) = parameters.split_once(',')?;
    let factor_literal = factor.trim().to_owned();
    let offset_literal = offset.trim().to_owned();
    let factor = factor_literal.parse::<f64>().ok()?;
    let offset = offset_literal.parse::<f64>().ok()?;
    if !factor.is_finite() || !offset.is_finite() {
        return None;
    }
    let after = after
        .trim_start()
        .strip_prefix('[')?
        .split_once(']')?
        .1
        .trim_start()
        .strip_prefix('"')?;
    let (unit, _) = after.split_once('"')?;
    if unit.contains(['\r', '\n']) {
        return None;
    }
    Some(DbcSignal {
        name: name.into(),
        start,
        width,
        little,
        signed,
        factor,
        offset,
        factor_literal,
        offset_literal,
        unit: unit.into(),
    })
}
fn dbc_integer(data: &[u8], signal: &DbcSignal) -> Result<CanRawInteger, &'static str> {
    let start = usize::from(signal.start);
    let width = usize::from(signal.width);
    let raw = if signal.little {
        if start + width > data.len() * 8 {
            return Err("Signal extends beyond the recorded payload");
        }
        let mut padded = [0; 8];
        padded[..data.len()].copy_from_slice(data);
        let value = u64::from_le_bytes(padded) >> start;
        if width == 64 {
            value
        } else {
            value & ((1_u64 << width) - 1)
        }
    } else {
        let mut bit = start;
        let mut value = 0_u64;
        for _ in 0..width {
            if bit >= data.len() * 8 {
                return Err("Signal extends beyond the recorded payload");
            }
            value = (value << 1) | u64::from((data[bit / 8] >> (bit % 8)) & 1);
            bit = if bit.is_multiple_of(8) {
                bit + 15
            } else {
                bit - 1
            };
        }
        value
    };
    if signal.signed {
        let value = if raw & (1_u64 << (width - 1)) != 0 {
            i128::from(raw) - (1_i128 << width)
        } else {
            i128::from(raw)
        };
        Ok(CanRawInteger::Signed(value as i64))
    } else {
        Ok(CanRawInteger::Unsigned(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn synthetic_classic_frames_preserve_source_and_separate_bus_clock_segments() {
        let bytes = b"(10.000001) can0 100#1234FE0000000000\r\n(10.000002) can1 100#1234FE0000000000\n(9.000000) can0 100#1234FE0000000000\n(10.1) can0 00000100#0102";
        let document =
            CanDocument::from_bytes_with(bytes, "SYNTHETIC.log", false, &|| false).unwrap();
        assert_eq!(document.source_bytes(), Some(bytes.as_slice()));
        assert_eq!(document.source_hash(), crate::offline_file::hash(bytes));
        let first = document.frame(0).unwrap();
        assert_eq!(first.time.literal, "10.000001");
        assert_eq!(first.time.whole, "10");
        assert_eq!(first.time.fractional, "000001");
        assert_eq!(first.clock_id, "can-arrival:can0:segment:0");
        assert_eq!(first.line_number, 1);
        assert_eq!(first.byte_offset, 0);
        assert_eq!(first.payload, [0x12, 0x34, 0xfe, 0, 0, 0, 0, 0]);
        assert!(!first.extended);
        assert_eq!(
            document.frame(1).unwrap().clock_id,
            "can-arrival:can1:segment:0"
        );
        assert_eq!(
            document.frame(2).unwrap().clock_id,
            "can-arrival:can0:segment:1"
        );
        assert!(document.frame(3).unwrap().extended);
        assert_eq!(document.frame(3).unwrap().id_literal, "00000100");
        assert!(document.frame(4).is_none());
    }
    const FRAME: &[u8] = b"(1788076814.100000) can0 641#001100640B1E0000\n";
    #[test]
    fn incomplete_tail_requires_confirmed_eof_and_preserves_every_raw_record() {
        for fragment in [
            b"(".as_slice(),
            b"(178807",
            b"(1788076814.",
            b"(1788076814.104377)",
            b"(1788076814.104377) can0",
            b"(1788076814.104377) can0 64",
            b"(1788076814.104377) can0 641#001100640B1E0",
        ] {
            let source = [FRAME, fragment].concat();
            let document =
                CanDocument::from_bytes_with(&source, "SYNTHETIC.log", false, &|| false).unwrap();
            let tail = document.record(1).unwrap();
            assert_eq!(tail.kind, CanRecordKind::IgnoredTail, "{}", tail.literal);
            assert_eq!(tail.raw, fragment);
            assert_eq!(tail.line_number, 2);
            assert!(tail.reason.unwrap().contains("confirmed EOF"));
            assert_eq!(document.summary().ignored_tail_records, 1);
            assert_eq!(
                document.decompressed_hash(),
                crate::offline_file::hash(&source)
            );
            let source = [FRAME, fragment, b"\n\n", FRAME].concat();
            let document =
                CanDocument::from_bytes_with(&source, "SYNTHETIC.log", false, &|| false).unwrap();
            assert_eq!(document.record(1).unwrap().kind, CanRecordKind::Unparsed);
            assert_eq!(document.record(2).unwrap().raw, b"\n");
            assert_eq!(document.frame(1).unwrap().line_number, 4);
            assert_eq!(document.summary().ignored_tail_records, 0);
        }
        for final_record in [
            b"garbage".as_slice(),
            b"(1) can0 641#001Z",
            b"(1) can0 100##10011",
            b"(1) can0 FFF#001",
            b"(1) can0 100#00000000000000000",
        ] {
            let source = [FRAME, final_record].concat();
            let document =
                CanDocument::from_bytes_with(&source, "SYNTHETIC.log", false, &|| false).unwrap();
            assert_eq!(document.record(1).unwrap().kind, CanRecordKind::Unparsed);
        }
        let source = [FRAME, b"(1788076814.104377) can0 641#"].concat();
        let document =
            CanDocument::from_bytes_with(&source, "SYNTHETIC.log", false, &|| false).unwrap();
        assert!(document.frame(1).unwrap().payload.is_empty());
        assert_eq!(document.summary().ignored_tail_records, 0);
    }
    const DBC: &[u8] = b"VERSION \"SYNTHETIC\"\nBO_ 256 Test: 8 ECU\n SG_ Big : 7|16@0+ (1,0) [0|65535] \"raw\" HOST\n SG_ Little : 0|16@1+ (1,0) [0|65535] \"raw\" HOST\n SG_ Signed : 16|8@1- (0.5,10) [-100|100] \"test\" HOST\n";
    #[test]
    fn selected_integer_dbc_retains_raw_integer_authority_and_candidate_quantities() {
        let database = DbcDocument::from_bytes(DBC).unwrap();
        assert_eq!(database.source_bytes(), DBC);
        assert_eq!(database.source_hash(), crate::offline_file::hash(DBC));
        let log = CanDocument::from_bytes_with(
            b"(1.000000000000000001) can0 100#1234FE0000000000",
            "SYNTHETIC.log",
            false,
            &|| false,
        )
        .unwrap();
        let values = database.decode(&log.frame(0).unwrap());
        assert_eq!(values.len(), 3);
        assert_eq!(values[0].raw, Some(CanRawInteger::Unsigned(0x1234)));
        assert_eq!(values[0].value, Some(4660.0));
        assert_eq!(values[1].raw, Some(CanRawInteger::Unsigned(0x3412)));
        assert_eq!(values[1].value, Some(13330.0));
        assert_eq!(values[2].raw, Some(CanRawInteger::Signed(-2)));
        assert_eq!(values[2].value, Some(9.0));
        assert_eq!(values[2].unit, "test");
        assert!(
            values
                .iter()
                .all(|v| v.source_validity == CanCandidateValidity::Unknown
                    && v.reason.is_none()
                    && v.dbc_sha256 == database.source_hash())
        );
    }
    #[test]
    fn single_signal_decode_matches_full_decoder_and_denies_unknown_or_ambiguous_definitions() {
        let dbc = DbcDocument::from_bytes(DBC).unwrap();
        let log=CanDocument::from_bytes_with(b"(1.0) can0 100#1234FE0000000000\n(1.1) can0 100#1234\n(1.2) can0 101#1234FE0000000000\n","SYNTHETIC.log",false,&||false).unwrap();
        for index in 0..2 {
            let frame = log.frame(index).unwrap();
            for observation in dbc.decode(&frame) {
                assert_eq!(
                    dbc.decode_signal(&frame, &observation.name),
                    Some(observation)
                );
            }
        }
        assert!(
            dbc.decode_signal(&log.frame(0).unwrap(), "Absent")
                .is_none()
        );
        assert!(dbc.decode_signal(&log.frame(2).unwrap(), "Big").is_none());
        let duplicate = [DBC, b" SG_ Big : 32|8@1+ (1,0) [0|255] \"raw\" HOST\n"].concat();
        let duplicate = DbcDocument::from_bytes(&duplicate).unwrap();
        assert!(
            duplicate
                .decode_signal(&log.frame(0).unwrap(), "Big")
                .is_none()
        );
        assert!(duplicate.decode(&log.frame(0).unwrap()).is_empty());
        let unsupported = [DBC, b"SIG_VALTYPE_ 256 Big : 1;\n"].concat();
        let unsupported = DbcDocument::from_bytes(&unsupported).unwrap();
        assert!(
            unsupported
                .decode_signal(&log.frame(0).unwrap(), "Big")
                .is_none()
        );
        assert_eq!(dbc.source_bytes(), DBC);
    }
    fn gzip(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        writer.write_all(bytes).unwrap();
        writer.finish().unwrap()
    }
    #[test]
    fn gzip_validates_all_members_trailers_and_padding_before_eof_tail_classification() {
        let tail = b"(2.0) can0 641#0";
        let plain = [FRAME, tail].concat();
        let packed = [gzip(FRAME), vec![0; 3], gzip(tail), vec![0; 4]].concat();
        let document =
            CanDocument::from_bytes_with(&packed, "SYNTHETIC.log.gz", true, &|| false).unwrap();
        assert_eq!(document.source_bytes(), Some(packed.as_slice()));
        assert_eq!(document.decompressed_bytes(), Some(plain.as_slice()));
        assert_eq!(document.source_hash(), crate::offline_file::hash(&packed));
        assert_eq!(
            document.decompressed_hash(),
            crate::offline_file::hash(&plain)
        );
        assert_eq!(document.record(1).unwrap().kind, CanRecordKind::IgnoredTail);
        assert!(document.is_gzip());
        for (mut invalid, distance) in [
            (gzip(&plain), 8),
            (gzip(&plain), 4),
            ([gzip(FRAME), gzip(tail)].concat(), 8),
        ] {
            let last = invalid.len();
            invalid[last - distance] ^= 1;
            assert_eq!(
                CanDocument::from_bytes_with(&invalid, "SYNTHETIC.log.gz", true, &|| false)
                    .unwrap_err()
                    .code(),
                "CAN_GZIP_INTEGRITY"
            );
        }
        let truncated = gzip(&plain);
        assert_eq!(
            CanDocument::from_bytes_with(
                &truncated[..truncated.len() - 5],
                "SYNTHETIC.log.gz",
                true,
                &|| false
            )
            .unwrap_err()
            .code(),
            "CAN_GZIP_INTEGRITY"
        );
        let trailing = [gzip(&plain), b"arbitrary trailing bytes".to_vec()].concat();
        assert_eq!(
            CanDocument::from_bytes_with(&trailing, "SYNTHETIC.log.gz", true, &|| false)
                .unwrap_err()
                .code(),
            "CAN_GZIP_INTEGRITY"
        );
    }
    #[test]
    fn dbc_identifiers_never_accept_signed_or_masked_out_of_range_declarations() {
        for ident in [
            "+256",
            "-256",
            "2048",
            "4294967552",
            "536871168",
            "1610612992",
        ] {
            let text = format!(
                "BO_ {ident} SYNTHETIC: 8 ECU\n SG_ raw : 0|8@1+ (1,0) [0|255] \"\" HOST\n"
            );
            let database = DbcDocument::from_bytes(text.as_bytes()).unwrap();
            assert!(
                database.messages().is_empty(),
                "invalid identifier {ident} activated"
            );
            assert!(!database.issues().is_empty());
        }
        let text = b"BO_ 2147483904 SYNTHETIC: 8 ECU\n SG_ raw : 0|8@1+ (1,0) [0|255] \"\" HOST\n";
        let database = DbcDocument::from_bytes(text).unwrap();
        let key = CanMessageKey {
            frame_id: 256,
            extended: true,
        };
        assert!(database.messages()[&key].supported());
    }
    #[test]
    fn candump_ascii_whitespace_and_exact_decimal_coordinates_match_recorded_text() {
        let bytes = b"\x1c(18446744073709551616.000000000000000001)\x1dcan0\x1e100#01\x1f\n(18446744073709551616.000000000000000002) can0 100#02\n(00018446744073709551616.0000000000000000020) can0 100#03";
        let document =
            CanDocument::from_bytes_with(bytes, "SYNTHETIC.log", false, &|| false).unwrap();
        assert_eq!(document.summary().complete_frames, 3);
        let first = document.frame(0).unwrap();
        let second = document.frame(1).unwrap();
        assert_eq!(first.time.compare_coordinate(&second.time), Ordering::Less);
        assert_eq!(
            second
                .time
                .compare_coordinate(&document.frame(2).unwrap().time),
            Ordering::Equal
        );
        assert_eq!(
            first.time.fraction_parts(),
            (
                "18446744073709551616000000000000000001".into(),
                "1000000000000000000".into()
            )
        );
        assert_eq!(document.clocks().len(), 1);
    }
    #[test]
    fn dbc_namespace_symbol_names_are_not_unsupported_definitions() {
        let declarations =
            "BO_ 256 SYNTHETIC: 1 ECU\n SG_ raw : 0|8@1+ (0.5,-1) [0|255] \"unit\" HOST\n";
        let plain = DbcDocument::from_bytes(declarations.as_bytes()).unwrap();
        let log =
            CanDocument::from_bytes_with(b"(1) can0 100#04\n", "SYNTHETIC.log", false, &|| false)
                .unwrap();
        let frame = log.frame(0).unwrap();
        for header in ["NS_ :", "NS_:", "NS_ : \t"] {
            let text = format!(
                "VERSION \"SYNTHETIC\"\n{header}\n\tNS_DESC_\n\tCM_\n\tSIG_VALTYPE_\n\tSG_MUL_VAL_\n\tSIGTYPE_VALTYPE_\n\nBS_:\nBU_: ECU\n{declarations}"
            );
            let parsed = DbcDocument::from_bytes(text.as_bytes()).unwrap();
            assert!(parsed.issues().is_empty());
            assert_eq!(parsed.source_bytes(), text.as_bytes());
            assert_eq!(
                parsed.source_hash(),
                crate::offline_file::hash(text.as_bytes())
            );
            let actual = parsed.decode(&frame);
            let expected = plain.decode(&frame);
            assert_eq!(actual.len(), 1);
            assert_eq!(actual[0].raw, expected[0].raw);
            assert_eq!(actual[0].value, expected[0].value);
            assert_eq!(actual[0].value, Some(1.0));
        }
    }
    #[test]
    fn dbc_namespace_list_never_hides_actual_float_or_mux_definitions() {
        for definition in ["SIG_VALTYPE_ 256 raw : 1;", "SG_MUL_VAL_ 256 raw mux 1-2;"] {
            let text = format!(
                "NS_ :\n\tSIG_VALTYPE_\n\tSG_MUL_VAL_\n{definition}\nBO_ 256 SYNTHETIC: 1 ECU\n SG_ raw : 0|8@1+ (1,0) [0|255] \"unit\" HOST\n"
            );
            let parsed = DbcDocument::from_bytes(text.as_bytes()).unwrap();
            assert_eq!(parsed.issues().len(), 1);
            assert_eq!(parsed.issues()[0].line_number, 4);
            assert_eq!(parsed.issues()[0].literal, definition);
            let key = CanMessageKey {
                frame_id: 256,
                extended: false,
            };
            assert!(!parsed.messages()[&key].supported());
            let log =
                CanDocument::from_bytes_with(b"(1) can0 100#04\n", "SYNTHETIC.log", false, &|| {
                    false
                })
                .unwrap();
            assert!(parsed.decode(&log.frame(0).unwrap()).is_empty());
        }
    }
    #[test]
    fn bare_unsupported_dbc_names_outside_namespace_are_reported_and_fail_closed() {
        let declarations =
            "BO_ 256 SYNTHETIC: 1 ECU\n SG_ raw : 0|8@1+ (1,0) [0|255] \"unit\" HOST\n";
        for symbol in ["SIG_VALTYPE_", "SG_MUL_VAL_"] {
            for prefix in [
                "",
                "NS_ :\n\tNS_DESC_\nBS_:\n",
                "NS_ : not-a-header\n",
                "NS_WRONG_ :\n",
            ] {
                let text = format!("{prefix}{declarations}\t{symbol}\n");
                let parsed = DbcDocument::from_bytes(text.as_bytes()).unwrap();
                assert_eq!(parsed.issues().len(), 1, "{text}");
                assert_eq!(parsed.issues()[0].literal, format!("\t{symbol}"));
                let key = CanMessageKey {
                    frame_id: 256,
                    extended: false,
                };
                assert!(!parsed.messages()[&key].supported(), "{text}");
                let log = CanDocument::from_bytes_with(
                    b"(1) can0 100#04\n",
                    "SYNTHETIC.log",
                    false,
                    &|| false,
                )
                .unwrap();
                assert!(parsed.decode(&log.frame(0).unwrap()).is_empty());
            }
            let outside =
                DbcDocument::from_bytes(format!("\t{symbol}\n{declarations}").as_bytes()).unwrap();
            assert_eq!(
                outside.issues().len(),
                1,
                "An unbound bare name is still reported"
            );
            assert!(outside.issues()[0].message.is_none());
        }
    }
    #[test]
    fn unsupported_dbc_messages_remain_unresolved_instead_of_partial_decoding() {
        let text = b"VERSION \"SYNTHETIC\"\nBO_ 256 Multiplexed: 8 ECU\n SG_ raw M : 0|8@1+ (1,0) [0|255] \"\" HOST\nBO_ 257 DuplicateSignal: 8 ECU\n SG_ raw : 0|8@1+ (1,0) [0|255] \"\" HOST\n SG_ raw : 8|8@1+ (1,0) [0|255] \"\" HOST\nBO_ 258 First: 8 ECU\nBO_ 258 Second: 8 ECU\n SG_ raw : 0|8@1+ (1,0) [0|255] \"\" HOST\nBO_ 259 FD: 9 ECU\n SG_ raw : 0|8@1+ (1,0) [0|255] \"\" HOST\nSIG_VALTYPE_ 260 raw : 1;\nBO_ 260 Floating: 8 ECU\n SG_ raw : 0|32@1+ (1,0) [0|255] \"\" HOST\nBO_ 261 ExtendedMux: 8 ECU\n SG_ raw : 0|8@1+ (1,0) [0|255] \"\" HOST\nSG_MUL_VAL_ 261 raw mux 1-2;\nBO_ 262 Nonfinite: 8 ECU\n SG_ raw : 0|8@1+ (1e309,0) [0|255] \"\" HOST\n";
        let database = DbcDocument::from_bytes(text).unwrap();
        let document = CanDocument::from_bytes_with(
            b"(1) can0 100#0000000000000000",
            "SYNTHETIC.log",
            false,
            &|| false,
        )
        .unwrap();
        for ident in 256..=262 {
            let key = CanMessageKey {
                frame_id: ident,
                extended: false,
            };
            assert!(
                !database.messages()[&key].supported(),
                "unsupported {ident} activated"
            );
            let mut frame = document.frame(0).unwrap();
            frame.frame_id = ident;
            assert!(database.decode(&frame).is_empty());
        }
        assert_eq!(database.source_bytes(), text);
        assert!(!database.issues().is_empty());
    }
    #[test]
    fn exact_64bit_raws_and_invalid_payload_observations_are_never_silently_dropped() {
        let text = b"BO_ 256 SYNTHETIC: 8 ECU\n SG_ Unsigned : 0|64@1+ (1,0) [0|0] \"raw\" HOST\n SG_ Signed : 0|64@1- (1,0) [0|0] \"raw\" HOST\n SG_ Outside : 63|64@1+ (1,0) [0|0] \"raw\" HOST\n SG_ MotorolaOutside : 56|16@0+ (1,0) [0|0] \"raw\" HOST\n SG_ Overflow : 0|8@1+ (1e308,0) [0|0] \"raw\" HOST\n";
        let database = DbcDocument::from_bytes(text).unwrap();
        let document = CanDocument::from_bytes_with(
            b"(1) can0 100#FFFFFFFFFFFFFFFF\n(2) can0 100#0000000000000080\n(3) can0 100#01",
            "SYNTHETIC.log",
            false,
            &|| false,
        )
        .unwrap();
        let values = database.decode(&document.frame(0).unwrap());
        assert_eq!(values[0].raw, Some(CanRawInteger::Unsigned(u64::MAX)));
        assert_eq!(values[1].raw, Some(CanRawInteger::Signed(-1)));
        assert_eq!(values[0].value, Some(u64::MAX as f64));
        for value in &values[2..] {
            assert_eq!(value.source_validity, CanCandidateValidity::Invalid);
            assert!(value.reason.is_some());
            assert_eq!(value.value, None);
        }
        assert_eq!(values[4].raw, Some(CanRawInteger::Unsigned(255)));
        assert_eq!(
            database.decode(&document.frame(1).unwrap())[1].raw,
            Some(CanRawInteger::Signed(i64::MIN))
        );
        let invalid = database.decode(&document.frame(2).unwrap());
        assert_eq!(invalid.len(), 5);
        assert!(invalid.iter().all(|v| v.value.is_none()
            && v.raw.is_none()
            && v.source_validity == CanCandidateValidity::Invalid));
    }
    #[test]
    fn source_encoding_bounds_and_cancellation_fail_without_partial_documents() {
        assert_eq!(
            CanDocument::from_bytes_with(FRAME, "x".repeat(65537), false, &|| false)
                .unwrap_err()
                .code(),
            "CAN_LIMIT"
        );
        let oversized = [FRAME, &vec![b'x'; MAX_CAN_LINE_BYTES + 1]].concat();
        let error = CanDocument::from_bytes_with(&oversized, "SYNTHETIC.log", false, &|| false)
            .unwrap_err();
        assert_eq!(error.code(), "CAN_LINE_LIMIT");
        assert_eq!(error.line(), Some(2));
        let nonascii = [FRAME, &[255]].concat();
        assert_eq!(
            CanDocument::from_bytes_with(&nonascii, "SYNTHETIC.log", false, &|| false)
                .unwrap_err()
                .code(),
            "CAN_ENCODING"
        );
        assert_eq!(
            DbcDocument::from_bytes(&vec![0; MAX_DBC_BYTES + 1])
                .unwrap_err()
                .code(),
            "DBC_SIZE_LIMIT"
        );
        assert_eq!(
            DbcDocument::from_bytes(&[255]).unwrap_err().code(),
            "DBC_ENCODING"
        );
        use std::cell::Cell;
        let checks = Cell::new(0);
        let cancelled = || {
            let count = checks.get() + 1;
            checks.set(count);
            count >= 3
        };
        assert_eq!(
            CanDocument::from_bytes_with(
                &[FRAME, FRAME].concat(),
                "SYNTHETIC.log",
                false,
                &cancelled
            )
            .unwrap_err()
            .code(),
            "IMPORT_CANCELLED"
        );
        assert_eq!(checks.get(), 3);
        assert_eq!(
            DbcDocument::from_bytes_with(DBC, &|| true)
                .unwrap_err()
                .code(),
            "IMPORT_CANCELLED"
        );
        assert_eq!(
            CanDocument::from_bytes_with(&gzip(FRAME), "SYNTHETIC.log.gz", true, &|| true)
                .unwrap_err()
                .code(),
            "IMPORT_CANCELLED"
        );
        assert_eq!(
            CanDocument::from_bytes_with(b"", "SYNTHETIC.log", false, &|| false)
                .unwrap_err()
                .code(),
            "NO_SUPPORTED_CAN_FRAMES"
        );
    }
    #[test]
    fn native_record_and_gzip_resource_caps_return_errors_without_prefix_success() {
        let mut records = vec![b'\n'; MAX_CAN_RECORDS];
        records.extend_from_slice(FRAME);
        let error =
            CanDocument::from_bytes_with(&records, "SYNTHETIC-many-lines.log", false, &|| false)
                .unwrap_err();
        assert_eq!(error.code(), "CAN_RECORD_LIMIT");
        assert_eq!(error.line(), Some(MAX_CAN_RECORDS + 1));
        let empty_member = gzip(b"");
        let mut members = gzip(FRAME);
        for _ in 0..MAX_CAN_GZIP_MEMBERS {
            members.extend_from_slice(&empty_member);
        }
        assert_eq!(
            CanDocument::from_bytes_with(&members, "SYNTHETIC-many-members.log.gz", true, &|| {
                false
            })
            .unwrap_err()
            .code(),
            "CAN_GZIP_MEMBER_LIMIT"
        );
        use std::io::Write;
        let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let chunk = [b'0'; 64 * 1024];
        for _ in 0..MAX_CAN_BYTES / chunk.len() {
            writer.write_all(&chunk).unwrap();
        }
        writer.write_all(b"0").unwrap();
        let packed = writer.finish().unwrap();
        assert_eq!(
            CanDocument::from_bytes_with(&packed, "SYNTHETIC-over-limit.log.gz", true, &|| false)
                .unwrap_err()
                .code(),
            "CAN_DECOMPRESSED_LIMIT"
        );
    }
}
