//! Bounded offline CAN ingestion. Anonymous scratch survives only with its document.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Write},
    sync::Mutex,
};

const CHUNK: usize = 64 * 1024;
const ENTRY_PAYLOAD_BYTES: usize = 32;
const ENTRY_BYTES: u64 = ENTRY_PAYLOAD_BYTES as u64 + 4;
const GIB: u64 = 1024 * 1024 * 1024;
const MAX_GZIP_HEADER_BYTES: u64 = 65536;

/// Hard resource ceilings; exhaustion fails the whole import, never a prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanStreamLimits {
    pub source_bytes: u64,
    pub decompressed_bytes: u64,
    pub scratch_bytes: u64,
    pub physical_records: u64,
    pub metadata_bytes: u64,
}
impl Default for CanStreamLimits {
    fn default() -> Self {
        Self {
            source_bytes: MAX_CAN_STREAM_SOURCE_BYTES as u64,
            decompressed_bytes: 64 * GIB,
            scratch_bytes: 128 * GIB,
            physical_records: 1_000_000_000,
            metadata_bytes: 16 * 1024 * 1024,
        }
    }
}

fn scratch_error(error: impl fmt::Display) -> CanError {
    failure(
        "CAN_SCRATCH_IO",
        None,
        format!("CAN temporary storage is unavailable: {error}"),
    )
}
fn read_error(error: io::Error, gzip: bool) -> CanError {
    if let Some(error) = error
        .get_ref()
        .and_then(|error| error.downcast_ref::<CanError>())
    {
        return error.clone();
    }
    failure(
        if gzip {
            "CAN_GZIP_INTEGRITY"
        } else {
            "CAN_SOURCE_IO"
        },
        None,
        format!("CAN source could not be completely validated: {error}"),
    )
}
struct HashReader<'a, R> {
    source: R,
    cancelled: &'a dyn Fn() -> bool,
    hash: Sha256,
    bytes: u64,
    limit: u64,
}
impl<R: Read> Read for HashReader<'_, R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        cancel(self.cancelled).map_err(io::Error::other)?;
        // A single extra byte distinguishes exact-limit EOF from a truncated prefix.
        let remaining = self.limit.saturating_sub(self.bytes).saturating_add(1);
        let length = output
            .len()
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let count = self.source.read(&mut output[..length])?;
        let bytes = self.bytes.checked_add(count as u64).ok_or_else(|| {
            io::Error::other(failure(
                "CAN_SOURCE_LIMIT",
                None,
                "Encoded CAN size overflow",
            ))
        })?;
        if bytes > self.limit {
            return Err(io::Error::other(failure(
                "CAN_SOURCE_LIMIT",
                None,
                "Encoded CAN exceeds its configured byte quota; no partial document was published",
            )));
        }
        self.bytes = bytes;
        self.hash.update(&output[..count]);
        Ok(count)
    }
}

pub(super) fn read_document(
    reader: impl Read,
    name: String,
    gzip: bool,
    cancelled: &dyn Fn() -> bool,
    limits: CanStreamLimits,
) -> Result<CanDocument, CanError> {
    cancel(cancelled)?;
    if name.len() > 65536 {
        return Err(failure(
            "CAN_LIMIT",
            None,
            "CAN source name exceeds its native bound",
        ));
    }
    let mut source = HashReader {
        source: reader,
        cancelled,
        hash: Sha256::new(),
        bytes: 0,
        limit: limits.source_bytes,
    };
    let mut input = BufReader::with_capacity(CHUNK, &mut source);
    let mut builder = Builder::new(limits)?;
    let mut chunk = [0; CHUNK];
    if gzip {
        let mut members = 0;
        loop {
            cancel(cancelled)?;
            if input
                .fill_buf()
                .map_err(|error| read_error(error, true))?
                .is_empty()
            {
                break;
            }
            if members >= MAX_CAN_GZIP_MEMBERS {
                return Err(failure(
                    "CAN_GZIP_MEMBER_LIMIT",
                    None,
                    "CAN gzip exceeds 65536 members",
                ));
            }
            {
                // bufread keeps bytes past this member in input. GzDecoder validates
                // the member CRC and ISIZE before returning its successful EOF.
                // Gzip names/comments are otherwise unbounded allocations inside
                // the decoder. Limit only header parsing, then restore the body.
                let mut member =
                    flate2::bufread::GzDecoder::new((&mut input).take(MAX_GZIP_HEADER_BYTES));
                if member.header().is_none() && member.get_ref().limit() == 0 {
                    return Err(failure(
                        "CAN_GZIP_HEADER_LIMIT",
                        None,
                        "CAN gzip member header exceeds 65536 bytes",
                    ));
                }
                member.get_mut().set_limit(u64::MAX);
                loop {
                    cancel(cancelled)?;
                    let count = member
                        .read(&mut chunk)
                        .map_err(|error| read_error(error, true))?;
                    if count == 0 {
                        break;
                    }
                    builder.push(&chunk[..count], cancelled)?;
                }
            }
            members += 1;
            // Match the audited memory path: zero padding after complete members
            // is allowed; any subsequent nonzero bytes must be a full valid member.
            loop {
                cancel(cancelled)?;
                let bytes = input.fill_buf().map_err(|error| read_error(error, true))?;
                let zeros = bytes.iter().take_while(|&&byte| byte == 0).count();
                let more = zeros != 0 && zeros == bytes.len();
                input.consume(zeros);
                if !more {
                    break;
                }
            }
        }
    } else {
        loop {
            cancel(cancelled)?;
            let count = input
                .read(&mut chunk)
                .map_err(|error| read_error(error, false))?;
            if count == 0 {
                break;
            }
            builder.push(&chunk[..count], cancelled)?;
        }
    }
    drop(input);
    cancel(cancelled)?;
    builder.finish(
        name,
        gzip,
        format!("{:x}", source.hash.finalize()),
        source.bytes,
        cancelled,
    )
}

struct Builder {
    raw: BufWriter<File>,
    records: BufWriter<File>,
    frames: BufWriter<File>,
    limits: CanStreamLimits,
    bytes: u64,
    scratch_bytes: u64,
    hash: Sha256,
    line: Vec<u8>,
    pending: Option<Vec<u8>>,
    start: u64,
    previous: BTreeMap<String, (CanTimestamp, u32, usize)>,
    clocks: Vec<CanClock>,
    metadata_bytes: u64,
    summary: CanSummary,
}
impl Builder {
    fn new(limits: CanStreamLimits) -> Result<Self, CanError> {
        Ok(Self {
            raw: BufWriter::with_capacity(CHUNK, tempfile::tempfile().map_err(scratch_error)?),
            records: BufWriter::with_capacity(CHUNK, tempfile::tempfile().map_err(scratch_error)?),
            frames: BufWriter::with_capacity(CHUNK, tempfile::tempfile().map_err(scratch_error)?),
            limits,
            bytes: 0,
            scratch_bytes: 0,
            hash: Sha256::new(),
            line: Vec::new(),
            pending: None,
            start: 0,
            previous: BTreeMap::new(),
            clocks: Vec::new(),
            metadata_bytes: 0,
            summary: CanSummary {
                complete_scan: true,
                physical_records: 0,
                complete_frames: 0,
                unparsed_records: 0,
                blank_records: 0,
                ignored_tail_records: 0,
                clock_segments: 0,
            },
        })
    }
    fn reserve_scratch(&mut self, count: u64) -> Result<(), CanError> {
        self.scratch_bytes = self
            .scratch_bytes
            .checked_add(count)
            .filter(|&n| n <= self.limits.scratch_bytes)
            .ok_or_else(|| {
                failure(
                    "CAN_SCRATCH_LIMIT",
                    None,
                    "CAN text and indexes exceed the configured temporary-storage quota",
                )
            })?;
        Ok(())
    }
    fn push(&mut self, chunk: &[u8], cancelled: &dyn Fn() -> bool) -> Result<(), CanError> {
        cancel(cancelled)?;
        self.bytes = self
            .bytes
            .checked_add(chunk.len() as u64)
            .filter(|&n| n <= self.limits.decompressed_bytes && usize::try_from(n).is_ok())
            .ok_or_else(|| {
                failure(
                    "CAN_DECOMPRESSED_LIMIT",
                    None,
                    "Decompressed CAN exceeds the configured streaming byte quota",
                )
            })?;
        self.reserve_scratch(chunk.len() as u64)?;
        self.raw.write_all(chunk).map_err(scratch_error)?;
        self.hash.update(chunk);
        let mut rest = chunk;
        while !rest.is_empty() {
            cancel(cancelled)?;
            let count = rest
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(rest.len(), |index| index + 1);
            if self.line.len() + count > MAX_CAN_LINE_BYTES {
                return Err(failure(
                    "CAN_LINE_LIMIT",
                    Some(self.summary.physical_records + 1 + usize::from(self.pending.is_some())),
                    "CAN physical line exceeds 65536 bytes",
                ));
            }
            self.line.extend_from_slice(&rest[..count]);
            rest = &rest[count..];
            if self.line.last() == Some(&b'\n') {
                let line = std::mem::take(&mut self.line);
                self.complete_line(line)?;
            }
        }
        Ok(())
    }
    fn complete_line(&mut self, line: Vec<u8>) -> Result<(), CanError> {
        if let Some(mut previous) = self.pending.take() {
            self.record(&previous, false)?;
            previous.clear();
            self.line = previous;
        }
        self.pending = Some(line);
        Ok(())
    }
    fn record(&mut self, raw: &[u8], eof: bool) -> Result<(), CanError> {
        let line = self
            .summary
            .physical_records
            .checked_add(1)
            .ok_or_else(|| {
                failure(
                    "CAN_RECORD_LIMIT",
                    None,
                    "CAN physical record count overflow",
                )
            })?;
        if line as u64 > self.limits.physical_records {
            return Err(failure(
                "CAN_RECORD_LIMIT",
                Some(line),
                "CAN exceeds the configured physical-record quota; no partial document was published",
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
            .map_err(|_| failure("CAN_ENCODING", Some(line), "CAN text must be ASCII"))?
            .trim_end_matches(['\r', '\n']);
        let mut entry = Entry {
            start: self.start,
            length: raw.len() as u32,
            segment: 0,
            sequence: u64::MAX,
            record: (line - 1) as u64,
            reason: 0,
            checksum: checksum(raw),
        };
        match parse_frame(literal) {
            Ok(frame) => {
                let sequence = self.summary.complete_frames;
                let (segment, clock) = if let Some((time, segment, clock)) =
                    self.previous.get(frame.bus)
                {
                    if frame.time.compare_coordinate(time) == Ordering::Less {
                        (
                            segment.checked_add(1).ok_or_else(|| {
                                failure("CAN_CLOCK_LIMIT", Some(line), "CAN clock segment overflow")
                            })?,
                            self.clocks.len(),
                        )
                    } else {
                        (*segment, *clock)
                    }
                } else {
                    if self.previous.len() >= MAX_CAN_BUSES {
                        return Err(failure(
                            "CAN_BUS_LIMIT",
                            Some(line),
                            "CAN exceeds 4096 recorded interfaces",
                        ));
                    }
                    (0, self.clocks.len())
                };
                let time_bytes = |time: &CanTimestamp| {
                    (time.literal.len() + time.whole.len() + time.fractional.len()) as u64
                };
                let prior_bytes = self
                    .previous
                    .get(frame.bus)
                    .map_or(0, |(time, _, _)| time_bytes(time));
                let mut metadata = self.metadata_bytes - prior_bytes + time_bytes(&frame.time);
                if !self.previous.contains_key(frame.bus) {
                    metadata += frame.bus.len() as u64;
                }
                if clock == self.clocks.len() {
                    if clock >= MAX_CAN_CLOCKS {
                        return Err(failure(
                            "CAN_CLOCK_LIMIT",
                            Some(line),
                            "CAN exceeds 16384 arrival-clock segments",
                        ));
                    }
                    let id = clock_id(frame.bus, segment);
                    metadata += (id.len() + frame.bus.len()) as u64;
                    if metadata > self.limits.metadata_bytes {
                        return Err(failure(
                            "CAN_METADATA_LIMIT",
                            Some(line),
                            "CAN clock metadata exceeds its configured byte quota",
                        ));
                    }
                    self.clocks.push(CanClock {
                        id,
                        bus: frame.bus.into(),
                        segment,
                        first_frame: sequence,
                        last_frame: sequence,
                    });
                }
                if metadata > self.limits.metadata_bytes {
                    return Err(failure(
                        "CAN_METADATA_LIMIT",
                        Some(line),
                        "CAN clock metadata exceeds its configured byte quota",
                    ));
                }
                self.metadata_bytes = metadata;
                self.clocks[clock].last_frame = sequence;
                self.previous
                    .insert(frame.bus.into(), (frame.time, segment, clock));
                entry.segment = segment;
                entry.sequence = sequence as u64;
                self.reserve_scratch(ENTRY_BYTES)?;
                self.frames
                    .write_all(&entry.encode_frame())
                    .map_err(scratch_error)?;
                self.summary.complete_frames = sequence.checked_add(1).ok_or_else(|| {
                    failure("CAN_RECORD_LIMIT", Some(line), "CAN frame count overflow")
                })?;
            }
            Err(reason) => {
                if eof && incomplete_tail(literal, reason) {
                    entry.reason = 5;
                    self.summary.ignored_tail_records += 1;
                } else {
                    entry.reason = reason_tag(reason)?;
                    self.summary.unparsed_records += 1;
                    if literal.trim_matches(recorded_space).is_empty() {
                        self.summary.blank_records += 1;
                    }
                }
            }
        }
        self.reserve_scratch(ENTRY_BYTES)?;
        self.records
            .write_all(&entry.encode_record())
            .map_err(scratch_error)?;
        self.summary.physical_records = line;
        self.start += raw.len() as u64;
        Ok(())
    }
    fn finish(
        mut self,
        name: String,
        gzip: bool,
        source_hash: String,
        source_bytes: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<CanDocument, CanError> {
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.complete_line(line)?;
        }
        if let Some(line) = self.pending.take() {
            self.record(&line, true)?;
        }
        cancel(cancelled)?;
        if self.summary.complete_frames == 0 {
            return Err(failure(
                "NO_SUPPORTED_CAN_FRAMES",
                None,
                "No complete classic CAN frames were found",
            ));
        }
        self.summary.clock_segments = self.clocks.len();
        let raw = self.raw.into_inner().map_err(scratch_error)?;
        let records = self.records.into_inner().map_err(scratch_error)?;
        let frames = self.frames.into_inner().map_err(scratch_error)?;
        cancel(cancelled)?;
        let stats = CanStorageStats {
            source_bytes,
            decompressed_bytes: self.bytes,
            scratch_bytes: self.scratch_bytes,
        };
        let index_bytes = |count: usize| {
            (count as u64).checked_mul(ENTRY_BYTES).ok_or_else(|| {
                failure(
                    "CAN_SCRATCH_LIMIT",
                    None,
                    "CAN scratch-index byte size overflow",
                )
            })
        };
        let disk = DiskStorage {
            access: Mutex::new(Access {
                raw: CachedFile::new(raw, self.bytes),
                records: CachedFile::new(records, index_bytes(self.summary.physical_records)?),
                frames: CachedFile::new(frames, index_bytes(self.summary.complete_frames)?),
            }),
            record_count: self.summary.physical_records,
            frame_count: self.summary.complete_frames,
            stats,
        };
        Ok(CanDocument {
            source: Arc::from([]),
            text: Arc::from([]),
            source_name: name,
            source_hash,
            decompressed_hash: format!("{:x}", self.hash.finalize()),
            gzip,
            records: Vec::new(),
            frames: Vec::new(),
            clocks: self.clocks,
            summary: self.summary,
            disk: Some(Arc::new(disk)),
        })
    }
}

fn reason_tag(reason: &str) -> Result<u8, CanError> {
    match reason {
        "unsupported or malformed candump record" => Ok(1),
        "CAN identifier outside the supported range" => Ok(2),
        "payload is outside classic CAN support" => Ok(3),
        "incomplete final CAN payload byte" => Ok(4),
        _ => Err(failure(
            "CAN_INDEX_INTEGRITY",
            None,
            "Unknown CAN parser diagnostic",
        )),
    }
}
fn reason_text(tag: u8) -> Option<&'static str> {
    match tag {
        1 => Some("unsupported or malformed candump record"),
        2 => Some("CAN identifier outside the supported range"),
        3 => Some("payload is outside classic CAN support"),
        4 => Some("incomplete final CAN payload byte"),
        5 => Some("incomplete final candump record at confirmed EOF"),
        _ => None,
    }
}
#[derive(Debug)]
struct Entry {
    start: u64,
    length: u32,
    segment: u32,
    sequence: u64,
    record: u64,
    reason: u8,
    checksum: u32,
}
fn checksum(raw: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(raw);
    crc.sum()
}
fn index_checksum(payload: &[u8], ordinal: u64, frame_index: bool) -> u32 {
    let mut crc = flate2::Crc::new();
    // Bind all entry bytes to their index kind and slot, so moving a complete
    // valid entry cannot relabel its implicit sequence/physical-line identity.
    crc.update(&[u8::from(frame_index)]);
    crc.update(&ordinal.to_le_bytes());
    crc.update(payload);
    crc.sum()
}
impl Entry {
    fn encode_record(&self) -> [u8; ENTRY_BYTES as usize] {
        let mut bytes = [0; ENTRY_BYTES as usize];
        bytes[..8].copy_from_slice(&self.start.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.length.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.segment.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        bytes[24] = self.reason;
        bytes[25..29].copy_from_slice(&self.checksum.to_le_bytes());
        let checksum = index_checksum(&bytes[..ENTRY_PAYLOAD_BYTES], self.record, false);
        bytes[ENTRY_PAYLOAD_BYTES..].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }
    fn encode_frame(&self) -> [u8; ENTRY_BYTES as usize] {
        let mut bytes = self.encode_record();
        bytes[16..24].copy_from_slice(&self.record.to_le_bytes());
        let checksum = index_checksum(&bytes[..ENTRY_PAYLOAD_BYTES], self.sequence, true);
        bytes[ENTRY_PAYLOAD_BYTES..].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }
    fn decode(
        bytes: [u8; ENTRY_BYTES as usize],
        record: u64,
        sequence: Option<u64>,
    ) -> Result<Self, CanError> {
        let stored = u32::from_le_bytes(bytes[ENTRY_PAYLOAD_BYTES..].try_into().unwrap());
        if stored
            != index_checksum(
                &bytes[..ENTRY_PAYLOAD_BYTES],
                sequence.unwrap_or(record),
                sequence.is_some(),
            )
        {
            return Err(failure(
                "CAN_INDEX_INTEGRITY",
                None,
                "CAN scratch-index entry failed its metadata checksum",
            ));
        }
        if bytes[24] > 5 || bytes[29..ENTRY_PAYLOAD_BYTES].iter().any(|&byte| byte != 0) {
            return Err(failure(
                "CAN_INDEX_INTEGRITY",
                None,
                "Invalid CAN scratch-index entry",
            ));
        }
        let value = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
        let result = Self {
            start: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            length: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            segment: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            sequence: sequence.unwrap_or(value),
            record: if sequence.is_some() { value } else { record },
            reason: bytes[24],
            checksum: u32::from_le_bytes(bytes[25..29].try_into().unwrap()),
        };
        if result.length == 0
            || result.length as usize > MAX_CAN_LINE_BYTES
            || (result.sequence == u64::MAX) != (result.reason != 0)
            || (sequence.is_some() && result.reason != 0)
        {
            return Err(failure(
                "CAN_INDEX_INTEGRITY",
                None,
                "Inconsistent CAN scratch-index entry",
            ));
        }
        Ok(result)
    }
}

#[derive(Debug)]
struct CachedFile {
    file: File,
    length: u64,
    offset: u64,
    cache: Vec<u8>,
}
impl CachedFile {
    fn new(file: File, length: u64) -> Self {
        Self {
            file,
            length,
            offset: 0,
            cache: Vec::new(),
        }
    }
    fn clone_empty(&self) -> Result<Self, CanError> {
        Ok(Self::new(
            self.file.try_clone().map_err(scratch_error)?,
            self.length,
        ))
    }
    fn read_exact(&mut self, mut offset: u64, mut output: &mut [u8]) -> Result<(), CanError> {
        if offset
            .checked_add(output.len() as u64)
            .is_none_or(|end| end > self.length)
        {
            return Err(failure(
                "CAN_INDEX_INTEGRITY",
                None,
                "CAN scratch range is outside its complete file",
            ));
        }
        while !output.is_empty() {
            if offset < self.offset || offset >= self.offset + self.cache.len() as u64 {
                self.offset = offset;
                self.cache
                    .resize(CHUNK.min((self.length - offset) as usize), 0);
                let mut done = 0;
                while done < self.cache.len() {
                    let count = match positional_read(
                        &self.file,
                        &mut self.cache[done..],
                        offset + done as u64,
                    ) {
                        Ok(count) => count,
                        Err(error) => {
                            self.cache.clear();
                            return Err(scratch_error(error));
                        }
                    };
                    if count == 0 {
                        self.cache.clear();
                        return Err(scratch_error(
                            "unexpected EOF in complete CAN temporary storage",
                        ));
                    }
                    done += count;
                }
            }
            let start = (offset - self.offset) as usize;
            let count = output.len().min(self.cache.len() - start);
            output[..count].copy_from_slice(&self.cache[start..start + count]);
            output = &mut output[count..];
            offset += count as u64;
        }
        Ok(())
    }
    fn entry(
        &mut self,
        index: usize,
        record: u64,
        sequence: Option<u64>,
    ) -> Result<Entry, CanError> {
        let offset = (index as u64).checked_mul(ENTRY_BYTES).ok_or_else(|| {
            failure(
                "CAN_INDEX_INTEGRITY",
                None,
                "CAN scratch-index offset overflow",
            )
        })?;
        let mut bytes = [0; ENTRY_BYTES as usize];
        self.read_exact(offset, &mut bytes)?;
        Entry::decode(bytes, record, sequence)
    }
}
#[cfg(windows)]
fn positional_read(file: &File, output: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(output, offset)
}
#[cfg(unix)]
fn positional_read(file: &File, output: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(output, offset)
}

#[derive(Debug)]
struct Access {
    raw: CachedFile,
    records: CachedFile,
    frames: CachedFile,
}
#[derive(Debug)]
pub(super) struct DiskStorage {
    access: Mutex<Access>,
    record_count: usize,
    frame_count: usize,
    pub(super) stats: CanStorageStats,
}
impl DiskStorage {
    fn access(&self) -> Result<std::sync::MutexGuard<'_, Access>, CanError> {
        self.access
            .lock()
            .map_err(|_| scratch_error("CAN storage lock is poisoned"))
    }
    pub(super) fn frame(&self, index: usize) -> Result<Option<CanFrame>, CanError> {
        if index >= self.frame_count {
            return Ok(None);
        }
        let mut access = self.access()?;
        let entry = access.frames.entry(index, 0, Some(index as u64))?;
        validate_entry(&entry, self.record_count, self.frame_count)?;
        Ok(Some(frame_from_entry(&entry, &mut access.raw)?))
    }
    pub(super) fn record(&self, index: usize) -> Result<Option<CanRecord>, CanError> {
        if index >= self.record_count {
            return Ok(None);
        }
        let mut access = self.access()?;
        let entry = access.records.entry(index, index as u64, None)?;
        validate_entry(&entry, self.record_count, self.frame_count)?;
        let raw = raw_from_entry(&entry, &mut access.raw)?;
        let literal = std::str::from_utf8(&raw)
            .map_err(|_| {
                failure(
                    "CAN_INDEX_INTEGRITY",
                    None,
                    "CAN scratch text is no longer ASCII",
                )
            })?
            .trim_end_matches(['\r', '\n']);
        let frame = if entry.sequence == u64::MAX {
            None
        } else {
            Some(parsed_frame(&entry, literal)?)
        };
        Ok(Some(CanRecord {
            kind: if frame.is_some() {
                CanRecordKind::Frame
            } else if entry.reason == 5 {
                CanRecordKind::IgnoredTail
            } else {
                CanRecordKind::Unparsed
            },
            line_number: entry.record as usize + 1,
            byte_offset: entry.start as usize,
            literal: literal.into(),
            reason: reason_text(entry.reason).map(str::to_owned),
            raw,
            frame,
        }))
    }
    pub(super) fn cursor(&self) -> Result<FrameCursor, CanError> {
        let access = self.access()?;
        Ok(FrameCursor {
            raw: access.raw.clone_empty()?,
            frames: access.frames.clone_empty()?,
            record_count: self.record_count,
            frame_count: self.frame_count,
        })
    }
}
fn validate_entry(entry: &Entry, records: usize, frames: usize) -> Result<(), CanError> {
    if entry.record >= records as u64
        || (entry.sequence != u64::MAX && entry.sequence >= frames as u64)
        || usize::try_from(entry.start).is_err()
    {
        return Err(failure(
            "CAN_INDEX_INTEGRITY",
            None,
            "CAN scratch entry is outside complete record/frame bounds",
        ));
    }
    Ok(())
}
fn raw_from_entry(entry: &Entry, raw: &mut CachedFile) -> Result<Vec<u8>, CanError> {
    let mut result = vec![0; entry.length as usize];
    raw.read_exact(entry.start, &mut result)?;
    if checksum(&result) != entry.checksum {
        return Err(failure(
            "CAN_SCRATCH_INTEGRITY",
            None,
            "CAN temporary record failed its stored checksum",
        ));
    }
    if !result.is_ascii() {
        return Err(failure(
            "CAN_INDEX_INTEGRITY",
            None,
            "CAN scratch text is no longer ASCII",
        ));
    }
    Ok(result)
}
fn parsed_frame(entry: &Entry, literal: &str) -> Result<CanFrame, CanError> {
    let parsed = parse_frame(literal).map_err(|_| {
        failure(
            "CAN_INDEX_INTEGRITY",
            None,
            "CAN scratch frame no longer matches its validated index",
        )
    })?;
    Ok(CanFrame {
        sequence: entry.sequence as usize,
        line_number: entry.record as usize + 1,
        byte_offset: entry.start as usize,
        byte_length: entry.length as usize,
        time: parsed.time,
        bus: parsed.bus.into(),
        clock_id: clock_id(parsed.bus, entry.segment),
        segment: entry.segment,
        id_literal: parsed.id_literal.into(),
        frame_id: parsed.ident,
        extended: parsed.extended,
        payload: parsed.payload,
    })
}
fn frame_from_entry(entry: &Entry, raw: &mut CachedFile) -> Result<CanFrame, CanError> {
    let bytes = raw_from_entry(entry, raw)?;
    let literal = std::str::from_utf8(&bytes)
        .map_err(|_| {
            failure(
                "CAN_INDEX_INTEGRITY",
                None,
                "CAN scratch text is no longer ASCII",
            )
        })?
        .trim_end_matches(['\r', '\n']);
    parsed_frame(entry, literal)
}
pub(super) struct FrameCursor {
    raw: CachedFile,
    frames: CachedFile,
    record_count: usize,
    frame_count: usize,
}
impl FrameCursor {
    pub(super) fn frame(&mut self, index: usize) -> Result<Option<CanFrame>, CanError> {
        if index >= self.frame_count {
            return Ok(None);
        }
        let entry = self.frames.entry(index, 0, Some(index as u64))?;
        validate_entry(&entry, self.record_count, self.frame_count)?;
        Ok(Some(frame_from_entry(&entry, &mut self.raw)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scratch_offsets_are_64_bit_and_checked_reads_report_storage_failure() {
        let entry = Entry {
            start: u32::MAX as u64 + 64001,
            length: 40,
            segment: 3,
            sequence: 17,
            record: 19,
            reason: 0,
            checksum: 1234,
        };
        let roundtrip = Entry::decode(entry.encode_record(), 19, None).unwrap();
        assert_eq!(roundtrip.start, entry.start);
        assert_eq!(roundtrip.sequence, 17);
        assert_eq!(roundtrip.segment, 3);
        assert_eq!(roundtrip.checksum, 1234);
        let document = CanDocument::from_reader_with(
            b"(1) can0 100#00\n".as_slice(),
            "SYNTHETIC",
            false,
            &|| false,
        )
        .unwrap();
        let mut cursor = document.frames_with().unwrap();
        let storage = document.disk.as_ref().unwrap();
        // Anonymous files cannot be replaced by pathname. Inject a short read
        // internally to prove it stays an error, never an absent/empty frame.
        storage.access().unwrap().raw.file.set_len(0).unwrap();
        assert_eq!(document.try_frame(0).unwrap_err().code(), "CAN_SCRATCH_IO");
        assert_eq!(cursor.next().unwrap().unwrap_err().code(), "CAN_SCRATCH_IO");
        assert!(cursor.next().is_none());
    }
    #[test]
    fn scratch_handles_are_owned_by_last_document_and_index_tags_are_checked() {
        let document = CanDocument::from_reader_with(
            b"(1) can0 100#00\n".as_slice(),
            "SYNTHETIC",
            false,
            &|| false,
        )
        .unwrap();
        let weak = Arc::downgrade(document.disk.as_ref().unwrap());
        let clone = document.clone();
        drop(document);
        assert!(clone.try_frame(0).unwrap().is_some());
        drop(clone);
        assert!(weak.upgrade().is_none());
        let mut encoded = [0; ENTRY_BYTES as usize];
        encoded[24] = 9;
        assert_eq!(
            Entry::decode(encoded, 0, None).unwrap_err().code(),
            "CAN_INDEX_INTEGRITY"
        );
    }
    #[test]
    fn valid_looking_scratch_frame_mutation_is_detected_before_decoding() {
        use std::io::{Seek, SeekFrom};
        let document = CanDocument::from_reader_with(
            b"(1) can0 100#00\n".as_slice(),
            "SYNTHETIC",
            false,
            &|| false,
        )
        .unwrap();
        {
            let mut storage = document.disk.as_ref().unwrap().access().unwrap();
            storage.raw.file.seek(SeekFrom::Start(13)).unwrap();
            storage.raw.file.write_all(b"1").unwrap();
        }
        assert_eq!(
            document.try_frame(0).unwrap_err().code(),
            "CAN_SCRATCH_INTEGRITY"
        );
        assert_eq!(
            document.try_record(0).unwrap_err().code(),
            "CAN_SCRATCH_INTEGRITY"
        );
    }
    #[test]
    fn valid_looking_index_segment_and_locator_mutations_are_rejected() {
        use std::io::{Seek, SeekFrom};
        let frame = b"(1) can0 100#00\n";
        // Identical adjacent raw records make redirected raw locators remain
        // in bounds with the same raw checksum and a valid candump parse.
        let source = [frame.as_slice(), frame].concat();
        for (frame_index, offset, replacement, description) in [
            (
                false,
                12,
                1_u32.to_le_bytes().to_vec(),
                "record clock segment",
            ),
            (
                false,
                0,
                (frame.len() as u64).to_le_bytes().to_vec(),
                "record raw locator",
            ),
            (false, 16, 1_u64.to_le_bytes().to_vec(), "record sequence"),
            (
                true,
                12,
                1_u32.to_le_bytes().to_vec(),
                "frame clock segment",
            ),
            (
                true,
                16,
                1_u64.to_le_bytes().to_vec(),
                "frame record locator",
            ),
            (
                true,
                0,
                (frame.len() as u64).to_le_bytes().to_vec(),
                "frame raw locator",
            ),
        ] {
            let document =
                CanDocument::from_reader_with(source.as_slice(), "SYNTHETIC", false, &|| false)
                    .unwrap();
            let mut cursor = document.frames_with().unwrap();
            {
                let mut storage = document.disk.as_ref().unwrap().access().unwrap();
                let index = if frame_index {
                    &mut storage.frames
                } else {
                    &mut storage.records
                };
                index.file.seek(SeekFrom::Start(offset)).unwrap();
                index.file.write_all(&replacement).unwrap();
            }
            let error = if frame_index {
                document.try_frame(0).unwrap_err()
            } else {
                document.try_record(0).unwrap_err()
            };
            assert_eq!(error.code(), "CAN_INDEX_INTEGRITY", "{description}");
            if frame_index {
                assert_eq!(
                    cursor.next().unwrap().unwrap_err().code(),
                    "CAN_INDEX_INTEGRITY",
                    "{description}"
                );
                assert!(cursor.next().is_none());
            }
        }
    }
    #[test]
    fn index_checksum_covers_all_bytes_kind_and_slot() {
        let entry = Entry {
            start: u32::MAX as u64 + 16,
            length: 16,
            segment: 2,
            sequence: 17,
            record: 19,
            reason: 0,
            checksum: 1234,
        };
        for (encoded, sequence) in [
            (entry.encode_record(), None),
            (entry.encode_frame(), Some(entry.sequence)),
        ] {
            assert!(Entry::decode(encoded, entry.record, sequence).is_ok());
            for offset in 0..ENTRY_BYTES as usize {
                let mut corrupted = encoded;
                corrupted[offset] ^= 1;
                assert_eq!(
                    Entry::decode(corrupted, entry.record, sequence)
                        .unwrap_err()
                        .code(),
                    "CAN_INDEX_INTEGRITY",
                    "byte{offset},frame={}",
                    sequence.is_some()
                );
            }
        }
        assert_eq!(
            Entry::decode(entry.encode_record(), entry.record + 1, None)
                .unwrap_err()
                .code(),
            "CAN_INDEX_INTEGRITY"
        );
        assert_eq!(
            Entry::decode(entry.encode_frame(), 0, Some(entry.sequence + 1))
                .unwrap_err()
                .code(),
            "CAN_INDEX_INTEGRITY"
        );
        assert_eq!(
            Entry::decode(entry.encode_record(), 0, Some(entry.record))
                .unwrap_err()
                .code(),
            "CAN_INDEX_INTEGRITY"
        );
        assert_eq!(
            Entry::decode(entry.encode_frame(), entry.sequence, None)
                .unwrap_err()
                .code(),
            "CAN_INDEX_INTEGRITY"
        );
    }
}
