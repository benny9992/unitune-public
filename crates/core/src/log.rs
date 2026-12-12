//! Immutable CSV observations and native M1 stored samples, independent of tuning.
use std::{cmp::Ordering, fmt, path::Path, sync::Arc};
pub mod can;
mod csv;
mod ld;
pub mod mlg;
pub mod pcap;
pub mod piglog;

pub const MAX_LOG_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_LOG_CHANNELS: usize = 4096;
pub const MAX_LOG_OBSERVATIONS: usize = 1_000_000;
pub const MAX_LOG_PREAMBLE_RECORDS: usize = 128;
pub const MAX_LOG_FIELD_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct LogError {
    code: &'static str,
    record: Option<usize>,
    column: Option<usize>,
    message: String,
}
impl LogError {
    pub fn code(&self) -> &'static str {
        self.code
    }
    /// Logical CSV record, starting at one (quoted newlines do not increment it).
    pub fn record(&self) -> Option<usize> {
        self.record
    }
    /// Source column, starting at zero for Time.
    pub fn column(&self) -> Option<usize> {
        self.column
    }
}
impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code)?;
        if let Some(record) = self.record {
            write!(f, " at CSV record {record}")?;
        }
        if let Some(column) = self.column {
            write!(f, ", column {column}")?;
        }
        write!(f, ": {}", self.message)
    }
}
impl std::error::Error for LogError {}
fn error(
    code: &'static str,
    record: Option<usize>,
    column: Option<usize>,
    message: impl Into<String>,
) -> LogError {
    LogError {
        code,
        record,
        column,
        message: message.into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumericValue {
    Finite(f64),
    Blank,
    NonFinite,
    OutOfRange,
    Unsupported,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceValidity {
    Unknown,
    /// Stored native validity marker only, not verification of a sensor reading.
    NativeValid,
    NativeInvalid,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    MotecCsv,
    NativeM1Ld,
}
#[derive(Debug, Clone)]
pub struct LogValue {
    literal: String,
    numeric: NumericValue,
    validity: SourceValidity,
}
impl LogValue {
    pub fn literal(&self) -> &str {
        &self.literal
    }
    pub fn numeric(&self) -> NumericValue {
        self.numeric
    }
    pub fn source_validity(&self) -> SourceValidity {
        self.validity
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogMetadataKind {
    Preamble,
    ChannelNames,
    Units,
    Separator,
}
#[derive(Debug, Clone)]
pub struct LogMetadataRecord {
    kind: LogMetadataKind,
    record: usize,
    fields: Arc<[String]>,
}
impl LogMetadataRecord {
    pub fn kind(&self) -> LogMetadataKind {
        self.kind
    }
    pub fn record(&self) -> usize {
        self.record
    }
    pub fn fields(&self) -> &[String] {
        &self.fields
    }
}
#[derive(Debug, Clone)]
pub struct LogChannel {
    id: String,
    name: String,
    unit: String,
    values: Arc<[LogValue]>,
    native: Option<ld::NativeSamples>,
    states: Arc<[(i64, String)]>,
}
impl LogChannel {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn unit(&self) -> &str {
        &self.unit
    }
    /// What each value means, for a native channel that holds one of a few
    /// named states, as the log's own table of states names them. Empty for
    /// a plain number, and for a log that does not say.
    pub fn states(&self) -> &[(i64, String)] {
        &self.states
    }
    /// CSV literal observations only. Native samples are decoded by `sample`.
    pub fn values(&self) -> &[LogValue] {
        &self.values
    }
    pub fn sample_count(&self) -> usize {
        self.native.as_ref().map_or(self.values.len(), |n| n.count)
    }
    pub fn sample_rate_hz(&self) -> Option<u16> {
        self.native.as_ref().map(|n| n.rate)
    }
    /// Returns the stored payload even for a native-invalid marker. Consumers
    /// deciding usability must inspect the independent validity status.
    pub fn sample(&self, index: usize) -> Option<LogValue> {
        self.native
            .as_ref()
            .map_or_else(|| self.values.get(index).cloned(), |n| n.sample(index))
    }
    /// Decodes the payload without allocating a decimal string; not a validity filter.
    pub fn numeric_at(&self, index: usize) -> Option<NumericValue> {
        self.native.as_ref().map_or_else(
            || self.values.get(index).map(LogValue::numeric),
            |n| n.numeric(index),
        )
    }
    pub fn validity_at(&self, index: usize) -> Option<SourceValidity> {
        self.native.as_ref().map_or_else(
            || self.values.get(index).map(LogValue::source_validity),
            |n| n.validity(index),
        )
    }
}
#[derive(Debug, Clone)]
pub struct LogTimestamp {
    literal: String,
    record: usize,
    approximate: Option<f64>,
    exact: csv::Decimal,
}
impl LogTimestamp {
    pub fn literal(&self) -> &str {
        &self.literal
    }
    pub fn record(&self) -> usize {
        self.record
    }
    /// Display coordinate only; consumers must also check strict ordering of the grid.
    pub fn approximate_seconds(&self) -> Option<f64> {
        self.approximate
    }
}
impl PartialEq for LogTimestamp {
    fn eq(&self, other: &Self) -> bool {
        self.exact == other.exact
    }
}
impl Eq for LogTimestamp {}
impl PartialOrd for LogTimestamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for LogTimestamp {
    fn cmp(&self, other: &Self) -> Ordering {
        self.exact.cmp(&other.exact)
    }
}

/// What a native M1 log's header says about where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeDetails {
    /// The kind of logger, `M1` for an M1 ECU.
    pub device: String,
    pub serial: u32,
    /// As the ECU wrote them, such as `06/12/2026` and `19:37:40`.
    pub date: String,
    pub time: String,
    /// The log's short comment, often empty.
    pub comment: String,
}

#[derive(Debug)]
struct LogData {
    source: Arc<[u8]>,
    name: String,
    hash: String,
    metadata: Arc<[LogMetadataRecord]>,
    channels: Arc<[LogChannel]>,
    times: Arc<[LogTimestamp]>,
    native_grid: Option<(u16, usize)>,
    details: Option<NativeDetails>,
}
/// Clones share the same immutable source and arrays. CSV channels use one common
/// exported-seconds grid; no acquisition clock or origin is inferred.
#[derive(Debug, Clone)]
pub struct LogDocument {
    data: Arc<LogData>,
}
impl LogDocument {
    pub fn from_motec_csv(bytes: &[u8], name: impl Into<String>) -> Result<Self, LogError> {
        csv::parse(bytes, name.into(), &|| false)
    }
    pub fn from_motec_csv_with(
        bytes: &[u8],
        name: impl Into<String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, LogError> {
        csv::parse(bytes, name.into(), cancelled)
    }
    pub fn from_motec_ld(bytes: &[u8], name: impl Into<String>) -> Result<Self, LogError> {
        ld::parse(bytes, name.into(), &|| false)
    }
    pub fn from_motec_ld_with(
        bytes: &[u8],
        name: impl Into<String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, LogError> {
        ld::parse(bytes, name.into(), cancelled)
    }
    pub fn format(&self) -> LogFormat {
        if self.data.native_grid.is_some() {
            LogFormat::NativeM1Ld
        } else {
            LogFormat::MotecCsv
        }
    }
    pub fn native_reference_rate_hz(&self) -> Option<u16> {
        self.data.native_grid.map(|(rate, _)| rate)
    }
    /// The logger, its serial number and when the log began, for a native
    /// M1 log. `None` for a CSV export.
    pub fn native_details(&self) -> Option<&NativeDetails> {
        self.data.details.as_ref()
    }
    /// Native ticks are navigation coordinates, not a claim of acquired rows.
    pub fn row_seconds(&self, row: usize) -> Option<f64> {
        if let Some((rate, count)) = self.data.native_grid {
            (row < count).then_some(row as f64 / f64::from(rate))
        } else {
            self.times().get(row)?.approximate_seconds()
        }
    }
    pub fn sample_seconds(&self, channel: usize, index: usize) -> Option<f64> {
        let channel = self.channels().get(channel)?;
        if index >= channel.sample_count() {
            return None;
        }
        if let Some(rate) = channel.sample_rate_hz() {
            Some(index as f64 / f64::from(rate))
        } else {
            self.row_seconds(index)
        }
    }
    /// Only exact integer-grid intersections exist; no hold, nearest or interpolation.
    pub fn sample_index_at_row(&self, channel: usize, row: usize) -> Option<usize> {
        let channel = self.channels().get(channel)?;
        if row >= self.row_count() {
            return None;
        }
        let index = if let Some((reference, _)) = self.data.native_grid {
            let numerator = (row as u64).checked_mul(u64::from(channel.sample_rate_hz()?))?;
            if !numerator.is_multiple_of(u64::from(reference)) {
                return None;
            }
            usize::try_from(numerator / u64::from(reference)).ok()?
        } else {
            row
        };
        (index < channel.sample_count()).then_some(index)
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.data.source
    }
    pub fn source_hash(&self) -> &str {
        &self.data.hash
    }
    pub fn source_name(&self) -> &str {
        &self.data.name
    }
    pub fn metadata(&self) -> &[LogMetadataRecord] {
        &self.data.metadata
    }
    pub fn channels(&self) -> &[LogChannel] {
        &self.data.channels
    }
    pub fn row_count(&self) -> usize {
        self.data
            .native_grid
            .map_or(self.data.times.len(), |(_, count)| count)
    }
    /// Exact CSV exported timestamps only; native channels have independent grids.
    pub fn times(&self) -> &[LogTimestamp] {
        &self.data.times
    }
    pub fn row_source_record(&self, index: usize) -> Option<usize> {
        self.times().get(index).map(LogTimestamp::record)
    }
}
pub fn load_motec_log_with(
    path: impl AsRef<Path>,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<LogDocument, LogError> {
    let path = path.as_ref();
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("csv") => csv::load(path, cancelled, progress),
        Some("ld") => ld::load(path, cancelled, progress),
        _ => Err(error(
            "LOG_FORMAT",
            None,
            None,
            "select an explicitly supported .csv or native M1 .ld file",
        )),
    }
}
pub fn load_motec_csv(path: impl AsRef<Path>) -> Result<LogDocument, LogError> {
    load_motec_csv_with(path, &|| false, &mut |_, _| {})
}
pub fn load_motec_csv_with(
    path: impl AsRef<Path>,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<LogDocument, LogError> {
    csv::load(path.as_ref(), cancelled, progress)
}
