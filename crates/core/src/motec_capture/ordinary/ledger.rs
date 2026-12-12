//! Original CAN decisions with bounded resident storage and fallible evidence reads.
//!
//! At most 4096 decisions remain in memory. Larger ledgers use an anonymous,
//! immutable scratch file with a 1024-record read cache. Every fixed-size record
//! carries a SHA-256 digest; scratch failures never become substitute evidence.
use super::{CanDecision, CanInputRef, CaptureError, OrdinaryRole, error};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex},
};

const MEMORY_ROWS: usize = 4096;
const CACHE_ROWS: usize = 1024;
const RECORD_BYTES: usize = 208;
const PAYLOAD_BYTES: usize = RECORD_BYTES - 32;
const WRITE_BUFFER_BYTES: usize = MEMORY_ROWS * RECORD_BYTES;
const MAX_SCRATCH_BYTES: u64 = 32 * 1024 * 1024 * 1024;
const MAX_REASONS: usize = 256;
const MAX_REASON_BYTES: usize = 256;
const NONE_INPUT: u64 = u64::MAX;

// Twenty-one u64 words preserve ordinals, references and site coordinates.
// The last payload word packs flags and optional values without narrowing them.
const ACCEPTED: u64 = 1;
const CLAMPED: u64 = 1 << 1;
const SITE_PRESENT: u64 = 1 << 2;
const RESULT_PRESENT: u64 = 1 << 3;
const REASON_PRESENT: u64 = 1 << 4;
const ROLE_PRESENT: u64 = 1 << 5;
const REASON_SHIFT: u32 = 6;
const ROLE_SHIFT: u32 = 14;
const RESULT_SHIFT: u32 = 17;
const KNOWN_METADATA: u64 = (1 << 49) - 1;

enum BuildingStorage {
    Memory(Vec<CanDecision>),
    Disk(BufWriter<File>),
    Failed,
}

pub(super) struct DecisionBuilder {
    storage: BuildingStorage,
    reasons: Vec<&'static str>,
    len: usize,
    memory_rows: usize,
    maximum_bytes: u64,
}

impl DecisionBuilder {
    pub(super) fn new() -> Result<Self, CaptureError> {
        Ok(Self::with_limits(MEMORY_ROWS, MAX_SCRATCH_BYTES))
    }

    fn with_limits(memory_rows: usize, maximum_bytes: u64) -> Self {
        Self {
            storage: BuildingStorage::Memory(Vec::new()),
            reasons: Vec::new(),
            len: 0,
            memory_rows: memory_rows.min(MEMORY_ROWS),
            maximum_bytes: maximum_bytes.min(MAX_SCRATCH_BYTES),
        }
    }

    pub(super) fn push(&mut self, row: CanDecision) -> Result<(), CaptureError> {
        let result = self.push_inner(row);
        if result.is_err() {
            // A caller cannot accidentally finish and publish a successful prefix.
            self.storage = BuildingStorage::Failed;
        }
        result
    }

    fn push_inner(&mut self, row: CanDecision) -> Result<(), CaptureError> {
        if matches!(self.storage, BuildingStorage::Failed) {
            return Err(scratch_error(
                "This CAN decision builder has already failed.",
            ));
        }
        let next = self.len.checked_add(1).ok_or_else(limit_error)?;
        if byte_length(next)? > self.maximum_bytes {
            return Err(limit_error());
        }
        self.register_reason(row.reason)?;
        let encoded = encode(&row, &self.reasons)?;
        match &mut self.storage {
            BuildingStorage::Memory(rows) if self.len < self.memory_rows => rows.push(row),
            BuildingStorage::Memory(_) => {
                let previous = std::mem::replace(&mut self.storage, BuildingStorage::Failed);
                let BuildingStorage::Memory(rows) = previous else {
                    return Err(scratch_error("Invalid CAN decision builder state."));
                };
                let file = tempfile::tempfile().map_err(io_error)?;
                let mut writer = BufWriter::with_capacity(WRITE_BUFFER_BYTES, file);
                for previous in rows {
                    writer
                        .write_all(&encode(&previous, &self.reasons)?)
                        .map_err(io_error)?;
                }
                writer.write_all(&encoded).map_err(io_error)?;
                self.storage = BuildingStorage::Disk(writer);
            }
            BuildingStorage::Disk(writer) => writer.write_all(&encoded).map_err(io_error)?,
            BuildingStorage::Failed => {
                return Err(scratch_error(
                    "This CAN decision builder has already failed.",
                ));
            }
        }
        self.len = next;
        Ok(())
    }

    fn register_reason(&mut self, reason: Option<&'static str>) -> Result<(), CaptureError> {
        if let Some(reason) = reason {
            if reason.len() > MAX_REASON_BYTES {
                return Err(error(
                    "CAN_SCRATCH_LIMIT",
                    "A CAN decision reason exceeds the 256-byte dictionary limit.",
                ));
            }
            if !self.reasons.contains(&reason) {
                if self.reasons.len() >= MAX_REASONS {
                    return Err(error(
                        "CAN_SCRATCH_LIMIT",
                        "The CAN decision dictionary exceeds 256 distinct reasons.",
                    ));
                }
                self.reasons.push(reason);
            }
        }
        Ok(())
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn finish(self) -> Result<DecisionLedger, CaptureError> {
        match self.storage {
            BuildingStorage::Memory(rows) => Ok(DecisionLedger {
                storage: Storage::Memory(rows.into()),
            }),
            BuildingStorage::Disk(mut writer) => {
                writer.flush().map_err(io_error)?;
                let file = writer
                    .into_inner()
                    .map_err(|failure| io_error(failure.into_error()))?;
                if file.metadata().map_err(io_error)?.len() != byte_length(self.len)? {
                    return Err(scratch_error(
                        "The completed CAN decision file has the wrong size.",
                    ));
                }
                Ok(DecisionLedger {
                    storage: Storage::Disk(Arc::new(DiskLedger {
                        len: self.len,
                        reasons: self.reasons.into(),
                        reader: Mutex::new(CachedReader {
                            file,
                            start: 0,
                            bytes: Vec::new(),
                        }),
                    })),
                })
            }
            BuildingStorage::Failed => Err(scratch_error(
                "A failed CAN decision builder cannot publish a ledger.",
            )),
        }
    }
}

#[derive(Debug, Clone)]
enum Storage {
    Memory(Arc<[CanDecision]>),
    Disk(Arc<DiskLedger>),
}

#[derive(Debug)]
struct DiskLedger {
    len: usize,
    reasons: Arc<[&'static str]>,
    reader: Mutex<CachedReader>,
}

#[derive(Debug)]
struct CachedReader {
    file: File,
    start: usize,
    bytes: Vec<u8>,
}

/// Immutable decision evidence. Disk-backed reads explicitly report failures.
#[derive(Debug, Clone)]
pub struct DecisionLedger {
    storage: Storage,
}

impl DecisionLedger {
    pub fn len(&self) -> usize {
        match &self.storage {
            Storage::Memory(rows) => rows.len(),
            Storage::Disk(disk) => disk.len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, index: usize) -> Result<CanDecision, CaptureError> {
        if index >= self.len() {
            return Err(scratch_error(
                "The CAN decision index is outside this completed ledger.",
            ));
        }
        match &self.storage {
            Storage::Memory(rows) => Ok(rows[index].clone()),
            Storage::Disk(disk) => {
                let mut reader = disk.reader.lock().map_err(|_| {
                    scratch_error("The CAN decision scratch reader lock was poisoned.")
                })?;
                let cached_rows = reader.bytes.len() / RECORD_BYTES;
                if index < reader.start || index - reader.start >= cached_rows {
                    reader.bytes.clear();
                    let start = index / CACHE_ROWS * CACHE_ROWS;
                    let rows = CACHE_ROWS.min(disk.len - start);
                    if reader.file.metadata().map_err(io_error)?.len() != byte_length(disk.len)? {
                        return Err(scratch_error(
                            "The CAN decision scratch file was truncated or changed.",
                        ));
                    }
                    reader
                        .file
                        .seek(SeekFrom::Start(byte_length(start)?))
                        .map_err(io_error)?;
                    reader.bytes.resize(rows * RECORD_BYTES, 0);
                    let CachedReader { file, bytes, .. } = &mut *reader;
                    if let Err(failure) = file.read_exact(bytes) {
                        bytes.clear();
                        return Err(io_error(failure));
                    }
                    reader.start = start;
                }
                let position = (index - reader.start) * RECORD_BYTES;
                decode(
                    &reader.bytes[position..position + RECORD_BYTES],
                    &disk.reasons,
                )
            }
        }
    }

    pub fn iter(&self) -> DecisionIter<'_> {
        DecisionIter {
            ledger: self,
            next: 0,
            failed: false,
        }
    }

    /// Returns a bounded original-order evidence page, without changing storage.
    pub fn page(&self, offset: usize, limit: usize) -> Result<Vec<CanDecision>, CaptureError> {
        if !(1..=200).contains(&limit) {
            return Err(error(
                "EVIDENCE_LIMIT",
                "Inspect between 1 and 200 original CAN decisions per page.",
            ));
        }
        if offset >= self.len() {
            return Ok(Vec::new());
        }
        (offset..offset.saturating_add(limit).min(self.len()))
            .map(|index| self.get(index))
            .collect()
    }
}

/// Sequential reading shares the bounded chunk cache; the first failure ends it.
pub struct DecisionIter<'a> {
    ledger: &'a DecisionLedger,
    next: usize,
    failed: bool,
}

impl Iterator for DecisionIter<'_> {
    type Item = Result<CanDecision, CaptureError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.next >= self.ledger.len() {
            return None;
        }
        let index = self.next;
        self.next += 1;
        let row = self.ledger.get(index);
        self.failed = row.is_err();
        Some(row)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.failed {
            (0, Some(0))
        } else {
            (0, Some(self.ledger.len() - self.next))
        }
    }
}

impl std::iter::FusedIterator for DecisionIter<'_> {}

impl<'a> IntoIterator for &'a DecisionLedger {
    type Item = Result<CanDecision, CaptureError>;
    type IntoIter = DecisionIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

fn byte_length(rows: usize) -> Result<u64, CaptureError> {
    u64::try_from(rows)
        .ok()
        .and_then(|rows| rows.checked_mul(RECORD_BYTES as u64))
        .ok_or_else(limit_error)
}

fn put_word(bytes: &mut [u8], word: usize, value: u64) {
    bytes[word * 8..word * 8 + 8].copy_from_slice(&value.to_le_bytes());
}

fn word(bytes: &[u8], position: usize) -> u64 {
    let mut value = [0; 8];
    value.copy_from_slice(&bytes[position * 8..position * 8 + 8]);
    u64::from_le_bytes(value)
}

fn encode(row: &CanDecision, reasons: &[&'static str]) -> Result<[u8; RECORD_BYTES], CaptureError> {
    let mut bytes = [0; RECORD_BYTES];
    put_word(
        &mut bytes,
        0,
        u64::try_from(row.ordinal).map_err(|_| limit_error())?,
    );
    put_word(
        &mut bytes,
        1,
        u64::try_from(row.anchor_frame).map_err(|_| limit_error())?,
    );
    for (position, input) in row.inputs.iter().enumerate() {
        let (frame, channel) = match input {
            None => (NONE_INPUT, NONE_INPUT),
            Some(input) => {
                let frame = u64::try_from(input.frame_index).map_err(|_| limit_error())?;
                let channel = u64::try_from(input.channel_index).map_err(|_| limit_error())?;
                if frame == NONE_INPUT || channel == NONE_INPUT {
                    return Err(error(
                        "CAN_SCRATCH_LIMIT",
                        "A CAN decision reference exceeds the scratch codec range.",
                    ));
                }
                (frame, channel)
            }
        };
        put_word(&mut bytes, 2 + position * 2, frame);
        put_word(&mut bytes, 3 + position * 2, channel);
    }
    let mut metadata = if row.accepted { ACCEPTED } else { 0 };
    if row.clamped {
        metadata |= CLAMPED;
    }
    if let Some(site) = row.site {
        metadata |= SITE_PRESENT;
        for (position, coordinate) in site.into_iter().enumerate() {
            put_word(&mut bytes, 18 + position, u64::from(coordinate));
        }
    }
    if let Some(result) = row.result_native_bits {
        metadata |= RESULT_PRESENT | (u64::from(result) << RESULT_SHIFT);
    }
    if let Some(reason) = row.reason {
        let position = reasons
            .iter()
            .position(|known| *known == reason)
            .ok_or_else(|| {
                scratch_error("A CAN decision reason is absent from its bounded dictionary.")
            })?;
        if position >= MAX_REASONS || reason.len() > MAX_REASON_BYTES {
            return Err(limit_error());
        }
        metadata |= REASON_PRESENT | ((position as u64) << REASON_SHIFT);
    }
    if let Some(role) = row.failed_role {
        let position = OrdinaryRole::ALL
            .iter()
            .position(|known| *known == role)
            .ok_or_else(|| {
                scratch_error("A CAN decision contains an unknown ordinary-lambda role.")
            })?;
        metadata |= ROLE_PRESENT | ((position as u64) << ROLE_SHIFT);
    }
    put_word(&mut bytes, 21, metadata);
    let digest = Sha256::digest(&bytes[..PAYLOAD_BYTES]);
    bytes[PAYLOAD_BYTES..].copy_from_slice(&digest);
    Ok(bytes)
}

fn decode(bytes: &[u8], reasons: &[&'static str]) -> Result<CanDecision, CaptureError> {
    if bytes.len() != RECORD_BYTES {
        return Err(scratch_error(
            "A CAN decision scratch record is incomplete.",
        ));
    }
    let digest = Sha256::digest(&bytes[..PAYLOAD_BYTES]);
    if digest[..] != bytes[PAYLOAD_BYTES..] {
        return Err(scratch_error(
            "A CAN decision scratch record failed its integrity digest.",
        ));
    }
    let ordinal = usize::try_from(word(bytes, 0)).map_err(|_| invalid_codec())?;
    let anchor_frame = usize::try_from(word(bytes, 1)).map_err(|_| invalid_codec())?;
    let mut inputs = [None; 8];
    for (position, input) in inputs.iter_mut().enumerate() {
        let frame = word(bytes, 2 + position * 2);
        let channel = word(bytes, 3 + position * 2);
        match (frame == NONE_INPUT, channel == NONE_INPUT) {
            (true, true) => {}
            (false, false) => {
                *input = Some(CanInputRef {
                    frame_index: usize::try_from(frame).map_err(|_| invalid_codec())?,
                    channel_index: usize::try_from(channel).map_err(|_| invalid_codec())?,
                });
            }
            _ => return Err(invalid_codec()),
        }
    }
    let metadata = word(bytes, 21);
    if metadata & !KNOWN_METADATA != 0 {
        return Err(invalid_codec());
    }
    let mut site = [0; 3];
    for (position, coordinate) in site.iter_mut().enumerate() {
        *coordinate = u32::try_from(word(bytes, 18 + position)).map_err(|_| invalid_codec())?;
    }
    let site = if metadata & SITE_PRESENT != 0 {
        Some(site)
    } else if site == [0; 3] {
        None
    } else {
        return Err(invalid_codec());
    };
    let reason_index = ((metadata >> REASON_SHIFT) & 255) as usize;
    let reason = if metadata & REASON_PRESENT != 0 {
        Some(*reasons.get(reason_index).ok_or_else(invalid_codec)?)
    } else if reason_index == 0 {
        None
    } else {
        return Err(invalid_codec());
    };
    let role_index = ((metadata >> ROLE_SHIFT) & 7) as usize;
    let failed_role = if metadata & ROLE_PRESENT != 0 {
        Some(OrdinaryRole::ALL[role_index])
    } else if role_index == 0 {
        None
    } else {
        return Err(invalid_codec());
    };
    let result = (metadata >> RESULT_SHIFT) as u32;
    let result_native_bits = if metadata & RESULT_PRESENT != 0 {
        Some(result)
    } else if result == 0 {
        None
    } else {
        return Err(invalid_codec());
    };
    Ok(CanDecision {
        ordinal,
        anchor_frame,
        inputs,
        site,
        accepted: metadata & ACCEPTED != 0,
        reason,
        failed_role,
        result_native_bits,
        clamped: metadata & CLAMPED != 0,
    })
}

fn scratch_error(message: impl Into<String>) -> CaptureError {
    error("CAN_SCRATCH_IO", message)
}

fn invalid_codec() -> CaptureError {
    scratch_error("A CAN decision scratch record contains invalid or noncanonical fields.")
}

fn limit_error() -> CaptureError {
    error(
        "CAN_SCRATCH_LIMIT",
        "CAN decision scratch storage exceeds its 32 GiB quota or addressable range.",
    )
}

fn io_error(failure: std::io::Error) -> CaptureError {
    scratch_error(format!("CAN decision scratch I/O failed: {failure}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(ordinal: usize) -> CanDecision {
        CanDecision {
            ordinal,
            anchor_frame: ordinal * 17,
            inputs: std::array::from_fn(|role| {
                (!ordinal.is_multiple_of(role + 2)).then_some(CanInputRef {
                    frame_index: ordinal * 3 + role,
                    channel_index: role * 2,
                })
            }),
            site: (!ordinal.is_multiple_of(3)).then_some([u32::MAX, ordinal as u32, 2]),
            accepted: ordinal.is_multiple_of(2),
            reason: match ordinal % 4 {
                0 => None,
                1 => Some("temperature"),
                2 => Some("missing source sample"),
                _ => Some("\u{03bb} invalid"),
            },
            failed_role: (!ordinal.is_multiple_of(3)).then_some(OrdinaryRole::ALL[ordinal % 8]),
            result_native_bits: (!ordinal.is_multiple_of(5))
                .then_some(0x7fc0_0001_u32.wrapping_add(ordinal as u32)),
            clamped: ordinal.is_multiple_of(7),
        }
    }

    fn assert_row(actual: &CanDecision, expected: &CanDecision) {
        assert_eq!(actual.ordinal, expected.ordinal);
        assert_eq!(actual.anchor_frame, expected.anchor_frame);
        assert_eq!(actual.inputs, expected.inputs);
        assert_eq!(actual.site, expected.site);
        assert_eq!(actual.accepted, expected.accepted);
        assert_eq!(actual.reason, expected.reason);
        assert_eq!(actual.failed_role, expected.failed_role);
        assert_eq!(actual.result_native_bits, expected.result_native_bits);
        assert_eq!(actual.clamped, expected.clamped);
    }

    fn ledger(rows: usize, memory_rows: usize) -> DecisionLedger {
        let mut builder = DecisionBuilder::with_limits(memory_rows, MAX_SCRATCH_BYTES);
        for ordinal in 0..rows {
            builder.push(row(ordinal)).unwrap();
        }
        assert_eq!(builder.len(), rows);
        builder.finish().unwrap()
    }

    fn disk(ledger: &DecisionLedger) -> &DiskLedger {
        match &ledger.storage {
            Storage::Disk(disk) => disk,
            Storage::Memory(_) => panic!("test requires disk-backed decisions"),
        }
    }

    #[test]
    fn default_builder_spills_without_retaining_all_rows() {
        let mut builder = DecisionBuilder::new().unwrap();
        for ordinal in 0..4097 {
            builder.push(row(ordinal)).unwrap();
        }
        assert_eq!(builder.len(), 4097);
        let ledger = builder.finish().unwrap();
        assert!(
            matches!(&ledger.storage, Storage::Disk(_)),
            "resident decision storage must stay bounded after spill"
        );
        assert_eq!(ledger.get(4096).unwrap().ordinal, 4096);
        assert!(disk(&ledger).reader.lock().unwrap().bytes.len() <= CACHE_ROWS * RECORD_BYTES);
    }

    #[test]
    fn memory_and_spill_preserve_every_field_original_order_and_clones() {
        let memory = ledger(4096, MEMORY_ROWS);
        assert!(matches!(&memory.storage, Storage::Memory(_)));
        let spilled = ledger(4096, 3);
        let clone = spilled.clone();
        for (ordinal, actual) in memory.iter().enumerate() {
            assert_row(&actual.unwrap(), &row(ordinal));
            assert_row(&spilled.get(ordinal).unwrap(), &row(ordinal));
        }
        drop(spilled);
        for (ordinal, actual) in (&clone).into_iter().enumerate() {
            assert_row(&actual.unwrap(), &row(ordinal));
        }
        for index in [4095, 0, 1024, 4094, 2048, 1023] {
            assert_row(&clone.get(index).unwrap(), &row(index));
        }
        assert_eq!(clone.len(), 4096);
        assert!(!clone.is_empty());
    }

    #[test]
    fn empty_pages_limits_offsets_and_chunk_boundaries_are_explicit() {
        let empty = ledger(0, 0);
        assert!(empty.is_empty());
        assert_eq!(empty.iter().count(), 0);
        assert!(empty.page(0, 200).unwrap().is_empty());
        let ledger = ledger(1200, 0);
        let page = ledger.page(1000, 200).unwrap();
        assert_eq!(page.len(), 200);
        for (index, actual) in page.iter().enumerate() {
            assert_row(actual, &row(1000 + index));
        }
        assert_eq!(ledger.page(1199, 200).unwrap().len(), 1);
        assert!(ledger.page(usize::MAX, 200).unwrap().is_empty());
        for limit in [0, 201, usize::MAX] {
            assert_eq!(ledger.page(0, limit).unwrap_err().code, "EVIDENCE_LIMIT");
        }
        assert_eq!(ledger.get(1200).unwrap_err().code, "CAN_SCRATCH_IO");
    }

    #[test]
    fn quota_is_checked_before_the_next_row_and_failed_prefix_cannot_publish() {
        let mut builder = DecisionBuilder::with_limits(1, RECORD_BYTES as u64 * 2);
        builder.push(row(0)).unwrap();
        builder.push(row(1)).unwrap();
        assert_eq!(builder.push(row(2)).unwrap_err().code, "CAN_SCRATCH_LIMIT");
        assert_eq!(builder.len(), 2);
        assert_eq!(builder.finish().unwrap_err().code, "CAN_SCRATCH_IO");
        assert_eq!(
            byte_length(usize::MAX).unwrap_err().code,
            "CAN_SCRATCH_LIMIT"
        );
        assert_eq!(
            DecisionBuilder::with_limits(0, 0)
                .push(row(0))
                .unwrap_err()
                .code,
            "CAN_SCRATCH_LIMIT"
        );
    }

    #[test]
    fn bounded_reason_dictionary_rejects_long_or_excess_reasons() {
        static TOO_LONG: &str = concat!(
            "012345678901234567890123456789012345678901234567890123456789012345",
            "012345678901234567890123456789012345678901234567890123456789012345",
            "012345678901234567890123456789012345678901234567890123456789012345",
            "012345678901234567890123456789012345678901234567890123456789012345X"
        );
        let mut builder = DecisionBuilder::new().unwrap();
        let mut long = row(1);
        long.reason = Some(TOO_LONG);
        assert_eq!(builder.push(long).unwrap_err().code, "CAN_SCRATCH_LIMIT");
        assert_eq!(builder.finish().unwrap_err().code, "CAN_SCRATCH_IO");
        let mut builder = DecisionBuilder::new().unwrap();
        for index in 0..MAX_REASONS {
            let mut decision = row(index);
            decision.reason = Some(Box::leak(format!("reason {index}").into_boxed_str()));
            builder.push(decision).unwrap();
        }
        let mut excess = row(MAX_REASONS);
        excess.reason = Some("257th distinct reason");
        assert_eq!(builder.push(excess).unwrap_err().code, "CAN_SCRATCH_LIMIT");
        assert_eq!(builder.finish().unwrap_err().code, "CAN_SCRATCH_IO");
    }

    #[test]
    fn truncation_extra_data_and_bit_corruption_are_errors_without_fallback() {
        for length in [0, RECORD_BYTES as u64 - 1, RECORD_BYTES as u64 * 4 + 1] {
            let ledger = ledger(4, 0);
            disk(&ledger)
                .reader
                .lock()
                .unwrap()
                .file
                .set_len(length)
                .unwrap();
            assert_eq!(ledger.get(0).unwrap_err().code, "CAN_SCRATCH_IO");
        }
        let ledger = ledger(4, 0);
        {
            let mut reader = disk(&ledger).reader.lock().unwrap();
            reader.file.seek(SeekFrom::Start(0)).unwrap();
            reader.file.write_all(&[0x01]).unwrap();
        }
        let mut iter = ledger.iter();
        assert_eq!(iter.next().unwrap().unwrap_err().code, "CAN_SCRATCH_IO");
        assert!(iter.next().is_none());
        assert!(iter.next().is_none());
        assert_eq!(ledger.page(0, 4).unwrap_err().code, "CAN_SCRATCH_IO");
    }

    #[test]
    fn codec_rejects_checksum_valid_noncanonical_or_unavailable_fields() {
        let reasons = ["temperature", "missing source sample", "\u{03bb} invalid"];
        let encoded = encode(&row(1), &reasons).unwrap();
        for (position, invalid) in [
            (2, NONE_INPUT),
            (18, u64::from(u32::MAX) + 1),
            (21, word(&encoded, 21) | (1 << 63)),
            (
                21,
                (word(&encoded, 21) & !(255 << REASON_SHIFT)) | (255 << REASON_SHIFT),
            ),
            (21, word(&encoded, 21) & !SITE_PRESENT),
            (21, word(&encoded, 21) & !RESULT_PRESENT),
            (21, word(&encoded, 21) & !ROLE_PRESENT),
        ] {
            let mut corrupted = encoded;
            put_word(&mut corrupted, position, invalid);
            let digest = Sha256::digest(&corrupted[..PAYLOAD_BYTES]);
            corrupted[PAYLOAD_BYTES..].copy_from_slice(&digest);
            assert_eq!(
                decode(&corrupted, &reasons).unwrap_err().code,
                "CAN_SCRATCH_IO"
            );
        }
        assert_eq!(
            decode(&encoded[..RECORD_BYTES - 1], &reasons)
                .unwrap_err()
                .code,
            "CAN_SCRATCH_IO"
        );
    }

    #[test]
    fn sequential_and_random_reads_use_bounded_shared_chunks() {
        let ledger = ledger(CACHE_ROWS * 3 + 1, 0);
        for index in 0..ledger.len() {
            assert_row(&ledger.get(index).unwrap(), &row(index));
            let reader = disk(&ledger).reader.lock().unwrap();
            assert_eq!(reader.start, index / CACHE_ROWS * CACHE_ROWS);
            assert!(reader.bytes.len() <= CACHE_ROWS * RECORD_BYTES);
            // The file cursor remains at this chunk's end throughout its reads.
            assert_eq!(
                reader.file.try_clone().unwrap().stream_position().unwrap(),
                byte_length((reader.start + CACHE_ROWS).min(ledger.len())).unwrap()
            );
        }
    }

    #[test]
    fn operating_system_read_write_and_flush_failures_propagate() {
        let scratch = tempfile::NamedTempFile::new().unwrap();
        let read_only = File::open(scratch.path()).unwrap();
        let mut writer_failure = DecisionBuilder::with_limits(0, MAX_SCRATCH_BYTES);
        writer_failure.storage = BuildingStorage::Disk(BufWriter::with_capacity(1, read_only));
        assert_eq!(
            writer_failure.push(row(0)).unwrap_err().code,
            "CAN_SCRATCH_IO"
        );
        assert_eq!(writer_failure.finish().unwrap_err().code, "CAN_SCRATCH_IO");

        let read_only = File::open(scratch.path()).unwrap();
        let mut flush_failure = DecisionBuilder::with_limits(0, MAX_SCRATCH_BYTES);
        flush_failure.storage =
            BuildingStorage::Disk(BufWriter::with_capacity(WRITE_BUFFER_BYTES, read_only));
        flush_failure.push(row(0)).unwrap();
        assert_eq!(flush_failure.finish().unwrap_err().code, "CAN_SCRATCH_IO");

        let ledger = ledger(4, 0);
        let write_only = std::fs::OpenOptions::new()
            .write(true)
            .open(scratch.path())
            .unwrap();
        write_only
            .set_len(byte_length(ledger.len()).unwrap())
            .unwrap();
        disk(&ledger).reader.lock().unwrap().file = write_only;
        assert_eq!(ledger.get(0).unwrap_err().code, "CAN_SCRATCH_IO");
        assert!(disk(&ledger).reader.lock().unwrap().bytes.is_empty());
    }

    #[test]
    fn optional_zero_and_maximum_values_are_not_missing() {
        for value in [0, u32::MAX] {
            let expected = CanDecision {
                ordinal: usize::MAX,
                anchor_frame: usize::MAX,
                inputs: [Some(CanInputRef {
                    frame_index: usize::MAX - 1,
                    channel_index: 0,
                }); 8],
                site: Some([value; 3]),
                accepted: true,
                reason: Some(""),
                failed_role: Some(OrdinaryRole::EngineSpeed),
                result_native_bits: Some(value),
                clamped: true,
            };
            let mut builder = DecisionBuilder::with_limits(0, MAX_SCRATCH_BYTES);
            builder.push(expected.clone()).unwrap();
            assert_row(&builder.finish().unwrap().get(0).unwrap(), &expected);
        }
        let mut invalid = row(0);
        invalid.inputs[0] = Some(CanInputRef {
            frame_index: usize::MAX,
            channel_index: 0,
        });
        if usize::BITS == 64 {
            let mut builder = DecisionBuilder::new().unwrap();
            assert_eq!(builder.push(invalid).unwrap_err().code, "CAN_SCRATCH_LIMIT");
        }
    }
}
