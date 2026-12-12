//! Bounded, source-bound graph membership indexes. No per-frame heap metadata.
use super::*;
use std::{
    fs::File,
    io::{Seek, SeekFrom, Write},
    sync::Mutex,
};

const BLOCK: usize = 256;
const ENTRY: usize = 13;
const MAX_GROUPS: usize = 4096;
const MAX_METADATA: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct CanGraphLimits {
    pub groups: usize,
    /// Total retained clock-string bytes during construction (two copies).
    pub metadata_bytes: u64,
    pub scratch_bytes: u64,
}
impl Default for CanGraphLimits {
    fn default() -> Self {
        Self {
            groups: MAX_GROUPS,
            metadata_bytes: MAX_METADATA,
            scratch_bytes: 32 * 1024 * 1024 * 1024,
        }
    }
}
#[derive(Debug, Clone)]
pub struct CanGraphGroup {
    pub clock_id: String,
    pub key: CanMessageKey,
    pub raw_count: usize,
    pub decoded_count: usize,
}
#[derive(Debug)]
struct Storage {
    groups: Vec<CanGraphGroup>,
    ranges: Vec<[u64; 2]>,
    source_hash: String,
    decompressed_hash: String,
    dbc_hash: Option<String>,
    frame_count: usize,
    scratch_bytes: u64,
    reader: Mutex<Reader>,
}
#[derive(Debug)]
struct Reader {
    file: File,
    cache: Vec<u8>,
    cached: Option<(usize, bool, usize)>,
}
/// Clones share immutable membership and a single bounded read cache/file handle.
#[derive(Debug, Clone)]
pub struct CanGraphIndex(Arc<Storage>);
fn io_error(error: impl fmt::Display) -> CanError {
    failure(
        "CAN_GRAPH_IO",
        None,
        format!("Graph scratch storage failed: {error}"),
    )
}
fn integrity() -> CanError {
    failure(
        "CAN_GRAPH_INTEGRITY",
        None,
        "Graph membership index failed validation",
    )
}
fn quota() -> CanError {
    failure(
        "CAN_GRAPH_LIMIT",
        None,
        "Graph index exceeds its bounded resource quota; no partial index was published",
    )
}
fn check_cancel(cancelled: &dyn Fn() -> bool) -> Result<(), CanError> {
    if cancelled() {
        Err(failure(
            "IMPORT_CANCELLED",
            None,
            "Graph indexing cancelled",
        ))
    } else {
        Ok(())
    }
}
fn decoded(frame: &CanFrame, dbc: Option<&DbcDocument>) -> bool {
    dbc.and_then(|d| {
        d.messages().get(&CanMessageKey {
            frame_id: frame.frame_id,
            extended: frame.extended,
        })
    })
    .is_some_and(|m| m.supported() && m.length == frame.payload.len())
}
fn checksum(source: &str, group: usize, subset: bool, slot: usize, bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(source.as_bytes());
    crc.update(&(group as u64).to_le_bytes());
    crc.update(&[u8::from(subset)]);
    crc.update(&(slot as u64).to_le_bytes());
    crc.update(bytes);
    crc.sum()
}
impl CanGraphIndex {
    pub fn build_with(
        document: &CanDocument,
        dbc: Option<&DbcDocument>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CanError> {
        Self::build_with_limits(document, dbc, cancelled, CanGraphLimits::default())
    }
    pub fn build_with_limits(
        document: &CanDocument,
        dbc: Option<&DbcDocument>,
        cancelled: &dyn Fn() -> bool,
        limits: CanGraphLimits,
    ) -> Result<Self, CanError> {
        check_cancel(cancelled)?;
        let mut counts = BTreeMap::<(String, CanMessageKey), [usize; 2]>::new();
        let mut metadata = 0u64;
        for frame in document.frames_with()? {
            check_cancel(cancelled)?;
            let frame = frame?;
            if frame.time.literal.len() > 512 {
                return Err(failure(
                    "CAN_GRAPH_COORDINATE",
                    None,
                    "CAN graph timestamp exceeds the 512-character exact coordinate bound",
                ));
            }
            let key = (
                frame.clock_id.clone(),
                CanMessageKey {
                    frame_id: frame.frame_id,
                    extended: frame.extended,
                },
            );
            if !counts.contains_key(&key) {
                metadata = metadata
                    .checked_add((key.0.len() as u64).checked_mul(2).ok_or_else(quota)?)
                    .ok_or_else(quota)?;
                if counts.len() >= limits.groups.min(MAX_GROUPS)
                    || metadata > limits.metadata_bytes.min(MAX_METADATA)
                {
                    return Err(quota());
                }
            }
            let count = counts.entry(key).or_default();
            count[0] = count[0].checked_add(1).ok_or_else(quota)?;
            if decoded(&frame, dbc) {
                count[1] = count[1].checked_add(1).ok_or_else(quota)?;
            }
        }
        let mut groups = Vec::with_capacity(counts.len());
        let mut ranges = Vec::with_capacity(counts.len());
        let mut lookup = BTreeMap::new();
        let mut total = 0u64;
        for ((clock_id, key), count) in counts {
            let mut range = [0u64; 2];
            for subset in 0..2 {
                range[subset] = total;
                total = total
                    .checked_add(
                        (count[subset] as u64)
                            .checked_mul(ENTRY as u64)
                            .ok_or_else(quota)?,
                    )
                    .ok_or_else(quota)?;
            }
            if total > limits.scratch_bytes {
                return Err(quota());
            }
            lookup.insert((clock_id.clone(), key), groups.len());
            ranges.push(range);
            groups.push(CanGraphGroup {
                clock_id,
                key,
                raw_count: count[0],
                decoded_count: count[1],
            });
        }
        check_cancel(cancelled)?;
        let mut file = tempfile::tempfile().map_err(io_error)?;
        file.set_len(total).map_err(io_error)?;
        // At most 2 * 4096 * 256 * 13 bytes, independent of recording length.
        let mut buffers: Vec<[Vec<u8>; 2]> = (0..groups.len())
            .map(|_| {
                [
                    Vec::with_capacity(BLOCK * ENTRY),
                    Vec::with_capacity(BLOCK * ENTRY),
                ]
            })
            .collect();
        let mut written = vec![[0usize; 2]; groups.len()];
        let mut seen = 0usize;
        // Fixed-size group state only: non-frame physical lines break all traces
        // that span them; wrong-length frames break only their decoded group.
        let mut previous_line = 0usize;
        let mut gap_epoch = 0u64;
        let mut last_epoch = vec![[None; 2]; groups.len()];
        let mut decoded_hole = vec![false; groups.len()];
        for frame in document.frames_with()? {
            check_cancel(cancelled)?;
            let frame = frame?;
            if frame.sequence != seen {
                return Err(integrity());
            }
            seen += 1;
            if frame.line_number <= previous_line {
                return Err(integrity());
            }
            if frame.line_number - previous_line > 1 {
                gap_epoch = gap_epoch.checked_add(1).ok_or_else(quota)?;
            }
            previous_line = frame.line_number;
            let key = (
                frame.clock_id.clone(),
                CanMessageKey {
                    frame_id: frame.frame_id,
                    extended: frame.extended,
                },
            );
            let group = *lookup.get(&key).ok_or_else(integrity)?;
            let is_decoded = decoded(&frame, dbc);
            if !is_decoded {
                decoded_hole[group] = true;
            }
            for subset in 0..=usize::from(is_decoded) {
                let buffer = &mut buffers[group][subset];
                let slot = written[group][subset] + buffer.len() / ENTRY;
                let expected = if subset == 0 {
                    groups[group].raw_count
                } else {
                    groups[group].decoded_count
                };
                if slot >= expected {
                    return Err(integrity());
                }
                let break_before = last_epoch[group][subset] != Some(gap_epoch)
                    || (subset == 1 && decoded_hole[group]);
                last_epoch[group][subset] = Some(gap_epoch);
                if subset == 1 {
                    decoded_hole[group] = false;
                }
                let mut payload = [0u8; 9];
                payload[..8].copy_from_slice(&(frame.sequence as u64).to_le_bytes());
                payload[8] = u8::from(break_before);
                let crc = checksum(document.source_hash(), group, subset != 0, slot, &payload);
                buffer.extend_from_slice(&payload);
                buffer.extend_from_slice(&crc.to_le_bytes());
                if buffer.len() == BLOCK * ENTRY {
                    flush(
                        &mut file,
                        ranges[group][subset],
                        &mut written[group][subset],
                        buffer,
                    )?;
                }
            }
        }
        if seen != document.summary().complete_frames {
            return Err(integrity());
        }
        for group in 0..groups.len() {
            check_cancel(cancelled)?;
            for subset in 0..2 {
                flush(
                    &mut file,
                    ranges[group][subset],
                    &mut written[group][subset],
                    &mut buffers[group][subset],
                )?;
            }
            if written[group] != [groups[group].raw_count, groups[group].decoded_count] {
                return Err(integrity());
            }
        }
        file.flush().map_err(io_error)?;
        check_cancel(cancelled)?;
        Ok(Self(Arc::new(Storage {
            groups,
            ranges,
            source_hash: document.source_hash().into(),
            decompressed_hash: document.decompressed_hash().into(),
            dbc_hash: dbc.map(|d| d.source_hash().into()),
            frame_count: seen,
            scratch_bytes: total,
            reader: Mutex::new(Reader {
                file,
                cache: vec![0; BLOCK * ENTRY],
                cached: None,
            }),
        })))
    }
    pub fn groups(&self) -> &[CanGraphGroup] {
        &self.0.groups
    }
    pub fn source_hash(&self) -> &str {
        &self.0.source_hash
    }
    pub fn decompressed_hash(&self) -> &str {
        &self.0.decompressed_hash
    }
    pub fn dbc_hash(&self) -> Option<&str> {
        self.0.dbc_hash.as_deref()
    }
    pub fn scratch_bytes(&self) -> u64 {
        self.0.scratch_bytes
    }
    /// Out-of-range requests are absent; corruption and I/O failures are errors.
    /// Consecutive accesses read one block per 256 memberships, not per frame.
    pub fn sequence(
        &self,
        group: usize,
        decoded: bool,
        ordinal: usize,
    ) -> Result<Option<usize>, CanError> {
        self.membership(group, decoded, ordinal)
            .map(|value| value.map(|(sequence, _)| sequence))
    }
    /// Source sequence and a conservative break before this observation.
    /// Breaks mark the first point, skipped physical lines, and (for decoded
    /// groups) rejected same-message payloads. They do not infer silent missing
    /// acquisition samples or a sampling cadence from timestamp distances.
    pub fn membership(
        &self,
        group: usize,
        decoded: bool,
        ordinal: usize,
    ) -> Result<Option<(usize, bool)>, CanError> {
        let Some(meta) = self.0.groups.get(group) else {
            return Ok(None);
        };
        let count = if decoded {
            meta.decoded_count
        } else {
            meta.raw_count
        };
        if ordinal >= count {
            return Ok(None);
        }
        let block = ordinal / BLOCK * BLOCK;
        let mut reader = self.0.reader.lock().map_err(io_error)?;
        if reader.cached != Some((group, decoded, block)) {
            reader.cached = None;
            let length = (count - block).min(BLOCK) * ENTRY;
            let offset = self.0.ranges[group][usize::from(decoded)] + block as u64 * ENTRY as u64;
            let Reader { file, cache, .. } = &mut *reader;
            file.seek(SeekFrom::Start(offset)).map_err(io_error)?;
            file.read_exact(&mut cache[..length]).map_err(io_error)?;
            // Validate every slot before publishing the cached block.
            for slot in 0..length / ENTRY {
                let bytes = &cache[slot * ENTRY..(slot + 1) * ENTRY];
                let sequence = u64::from_le_bytes(bytes[..8].try_into().unwrap());
                let crc = u32::from_le_bytes(bytes[9..].try_into().unwrap());
                if sequence >= self.0.frame_count as u64
                    || bytes[8] > 1
                    || crc
                        != checksum(
                            &self.0.source_hash,
                            group,
                            decoded,
                            block + slot,
                            &bytes[..9],
                        )
                {
                    return Err(integrity());
                }
            }
            reader.cached = Some((group, decoded, block));
        }
        let start = (ordinal - block) * ENTRY;
        let sequence = u64::from_le_bytes(reader.cache[start..start + 8].try_into().unwrap());
        Ok(Some((
            usize::try_from(sequence).map_err(|_| integrity())?,
            reader.cache[start + 8] != 0,
        )))
    }
}
fn flush(
    file: &mut File,
    start: u64,
    written: &mut usize,
    buffer: &mut Vec<u8>,
) -> Result<(), CanError> {
    if buffer.is_empty() {
        return Ok(());
    }
    file.seek(SeekFrom::Start(start + *written as u64 * ENTRY as u64))
        .map_err(io_error)?;
    file.write_all(buffer).map_err(io_error)?;
    *written += buffer.len() / ENTRY;
    buffer.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    const RAW: &[u8] = b"(10.000000000000000001) can0 100#12\n(10.1) can0 100#1234\n(10.2) can1 100#34\n(9) can0 100#56\n(9.1) can0 00000100#78\n";
    fn dbc() -> DbcDocument {
        DbcDocument::from_bytes(
            b"BO_ 256 Sample: 1 Vector__XXX\n SG_ Value : 0|8@1+ (1,0) [0|255] \"\" Vector__XXX\n",
        )
        .unwrap()
    }
    fn document() -> CanDocument {
        CanDocument::from_bytes_with(RAW, "SYNTHETIC", false, &|| false).unwrap()
    }
    #[test]
    fn graph_membership_matches_memory_and_streamed_sources() {
        let memory = document();
        let disk = CanDocument::from_reader_with(RAW, "SYNTHETIC", false, &|| false).unwrap();
        let dbc = dbc();
        let a = CanGraphIndex::build_with(&memory, Some(&dbc), &|| false).unwrap();
        let b = CanGraphIndex::build_with(&disk, Some(&dbc), &|| false).unwrap();
        assert_eq!(a.source_hash(), b.source_hash());
        assert_eq!(a.dbc_hash(), Some(dbc.source_hash()));
        assert_eq!(a.groups().len(), 4);
        for (group, meta) in a.groups().iter().enumerate() {
            for subset in [false, true] {
                let expected: Vec<_> = memory
                    .frames_with()
                    .unwrap()
                    .map(Result::unwrap)
                    .filter(|frame| {
                        frame.clock_id == meta.clock_id
                            && frame.frame_id == meta.key.frame_id
                            && frame.extended == meta.key.extended
                            && (!subset || decoded(frame, Some(&dbc)))
                    })
                    .map(|frame| frame.sequence)
                    .collect();
                assert_eq!(
                    expected.len(),
                    if subset {
                        meta.decoded_count
                    } else {
                        meta.raw_count
                    }
                );
                for (slot, sequence) in expected.iter().enumerate() {
                    assert_eq!(a.sequence(group, subset, slot).unwrap(), Some(*sequence));
                    assert_eq!(b.sequence(group, subset, slot).unwrap(), Some(*sequence));
                }
                assert_eq!(a.sequence(group, subset, expected.len()).unwrap(), None);
            }
        }
        assert_eq!(a.sequence(usize::MAX, false, 0).unwrap(), None);
        assert!(Arc::ptr_eq(&a.0, &a.clone().0));
    }
    #[test]
    fn continuity_breaks_known_holes_without_breaking_interleaved_messages() {
        let bytes = b"(1) can0 100#01\n(1.1) can0 101#02\n(2) can0 100#03\n(3) can0 100#0304\n(4) can0 101#05\n(5) can0 100#06\nSYNTHETIC unparsed\n(6) can0 101#07\n(7) can0 100#08\n(1000) can0 100#09\n\n(1001) can0 100#0A\n(0) can0 100#0B\n";
        let memory = CanDocument::from_bytes_with(bytes, "SYNTHETIC", false, &|| false).unwrap();
        let disk =
            CanDocument::from_reader_with(bytes.as_slice(), "SYNTHETIC", false, &|| false).unwrap();
        for document in [&memory, &disk] {
            let index = CanGraphIndex::build_with(document, Some(&dbc()), &|| false).unwrap();
            let raw = [
                (0, true),
                (2, false),
                (3, false),
                (5, false),
                (7, true),
                (8, false),
                (9, true),
            ];
            let decoded = [
                (0, true),
                (2, false),
                (5, true),
                (7, true),
                (8, false),
                (9, true),
            ];
            for (ordinal, expected) in raw.into_iter().enumerate() {
                assert_eq!(index.membership(0, false, ordinal).unwrap(), Some(expected));
            }
            for (ordinal, expected) in decoded.into_iter().enumerate() {
                assert_eq!(index.membership(0, true, ordinal).unwrap(), Some(expected));
            }
            for (ordinal, expected) in [(1, true), (4, false), (6, true)].into_iter().enumerate() {
                assert_eq!(index.membership(1, false, ordinal).unwrap(), Some(expected));
            }
            assert_eq!(index.membership(2, false, 0).unwrap(), Some((10, true)));
            assert_eq!(index.membership(2, true, 0).unwrap(), Some((10, true)));
        }
    }
    #[test]
    fn continuity_flag_corruption_is_rejected() {
        for flag in [0, 2] {
            let index = CanGraphIndex::build_with(&document(), None, &|| false).unwrap();
            {
                let mut reader = index.0.reader.lock().unwrap();
                let mut entry = [0u8; ENTRY];
                reader.file.seek(SeekFrom::Start(0)).unwrap();
                reader.file.read_exact(&mut entry).unwrap();
                entry[8] = flag;
                if flag == 2 {
                    let crc = checksum(index.source_hash(), 0, false, 0, &entry[..9]);
                    entry[9..].copy_from_slice(&crc.to_le_bytes());
                }
                reader.file.seek(SeekFrom::Start(0)).unwrap();
                reader.file.write_all(&entry).unwrap();
            }
            assert_eq!(
                index.membership(0, false, 0).unwrap_err().code(),
                "CAN_GRAPH_INTEGRITY"
            );
        }
    }
    #[test]
    fn graph_without_supported_dbc_has_no_decoded_memberships() {
        let document = document();
        let unsupported = DbcDocument::from_bytes(b"BO_ 256 Sample: 1 Vector__XXX\n SG_ Value M : 0|8@1+ (1,0) [0|255] \"\" Vector__XXX\n").unwrap();
        for dbc in [None, Some(&unsupported)] {
            let index = CanGraphIndex::build_with(&document, dbc, &|| false).unwrap();
            assert_eq!(index.groups().iter().map(|g| g.raw_count).sum::<usize>(), 5);
            assert!(index.groups().iter().all(|g| g.decoded_count == 0));
        }
    }
    #[test]
    fn graph_quotas_and_cancellation_fail_without_partial_publication() {
        let document = document();
        for limits in [
            CanGraphLimits {
                groups: 0,
                ..Default::default()
            },
            CanGraphLimits {
                metadata_bytes: 0,
                ..Default::default()
            },
            CanGraphLimits {
                scratch_bytes: 1,
                ..Default::default()
            },
        ] {
            assert_eq!(
                CanGraphIndex::build_with_limits(&document, None, &|| false, limits)
                    .unwrap_err()
                    .code(),
                "CAN_GRAPH_LIMIT"
            );
        }
        // Cancel in the count pass, write pass, final flush and publication boundary.
        for threshold in [0, 2, 7, 11, 13, 16] {
            let calls = Cell::new(0);
            let result = CanGraphIndex::build_with(&document, None, &|| {
                let n = calls.get();
                calls.set(n + 1);
                n >= threshold
            });
            assert_eq!(result.unwrap_err().code(), "IMPORT_CANCELLED");
        }
        let raw = format!("({}) can0 100#12\n", "1".repeat(513));
        let huge =
            CanDocument::from_bytes_with(raw.as_bytes(), "SYNTHETIC", false, &|| false).unwrap();
        assert_eq!(
            CanGraphIndex::build_with(&huge, None, &|| false)
                .unwrap_err()
                .code(),
            "CAN_GRAPH_COORDINATE"
        );
    }
    #[test]
    fn graph_corruption_slot_swaps_and_truncation_are_fallible() {
        let document = CanDocument::from_bytes_with(
            b"(1) can0 100#12\n(2) can0 100#34\n",
            "SYNTHETIC",
            false,
            &|| false,
        )
        .unwrap();
        for damage in 0..3 {
            let index = CanGraphIndex::build_with(&document, None, &|| false).unwrap();
            {
                let mut reader = index.0.reader.lock().unwrap();
                let file = &mut reader.file;
                if damage == 2 {
                    file.set_len(1).unwrap();
                } else {
                    let mut bytes = [0; ENTRY];
                    file.seek(SeekFrom::Start(0)).unwrap();
                    file.read_exact(&mut bytes).unwrap();
                    if damage == 0 {
                        bytes[0] ^= 1;
                    }
                    file.seek(SeekFrom::Start(if damage == 1 { ENTRY as u64 } else { 0 }))
                        .unwrap();
                    file.write_all(&bytes).unwrap();
                }
            }
            assert!(index.sequence(0, false, 0).is_err());
        }
    }
    #[test]
    fn graph_group_and_subset_swaps_are_detected() {
        let index = CanGraphIndex::build_with(&document(), Some(&dbc()), &|| false).unwrap();
        for target in [index.0.ranges[0][1], index.0.ranges[1][0]] {
            let mut reader = index.0.reader.lock().unwrap();
            let mut bytes = [0; ENTRY];
            reader.file.seek(SeekFrom::Start(0)).unwrap();
            reader.file.read_exact(&mut bytes).unwrap();
            reader.file.seek(SeekFrom::Start(target)).unwrap();
            reader.file.write_all(&bytes).unwrap();
        }
        assert_eq!(
            index.sequence(0, true, 0).unwrap_err().code(),
            "CAN_GRAPH_INTEGRITY"
        );
        assert_eq!(
            index.sequence(1, false, 0).unwrap_err().code(),
            "CAN_GRAPH_INTEGRITY"
        );
    }
    #[test]
    fn graph_crosses_cache_blocks_and_legacy_record_cap() {
        struct Repeated {
            remaining: usize,
            offset: usize,
        }
        const LINE: &[u8] = b"(1.000000000000000001) can0 100#12\n";
        impl Read for Repeated {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let count = out.len().min(self.remaining);
                for byte in &mut out[..count] {
                    *byte = LINE[self.offset];
                    self.offset = (self.offset + 1) % LINE.len();
                }
                self.remaining -= count;
                Ok(count)
            }
        }
        let count = MAX_CAN_RECORDS + 1;
        let document = CanDocument::from_reader_with(
            Repeated {
                remaining: count * LINE.len(),
                offset: 0,
            },
            "SYNTHETIC large",
            false,
            &|| false,
        )
        .unwrap();
        let index = CanGraphIndex::build_with(&document, Some(&dbc()), &|| false).unwrap();
        assert_eq!(index.groups()[0].raw_count, count);
        assert_eq!(index.groups()[0].decoded_count, count);
        assert_eq!(index.scratch_bytes(), count as u64 * ENTRY as u64 * 2);
        for slot in [0, 255, 256, 257, count - 1, 17] {
            assert_eq!(index.sequence(0, false, slot).unwrap(), Some(slot));
            assert_eq!(index.sequence(0, true, slot).unwrap(), Some(slot));
        }
        assert_eq!(index.0.reader.lock().unwrap().cache.len(), BLOCK * ENTRY);
    }
}
