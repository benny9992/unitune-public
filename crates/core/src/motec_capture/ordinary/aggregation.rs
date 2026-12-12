//! Exact external medians for accepted CAN observations.
//!
//! Each observation contributes six records, sorted by native site, metric,
//! then `f64::total_cmp`. The correction is already an exactly widened binary32
//! value. No quantisation, rounding, resampling or approximate quantile is used.
//! Anonymous temporary runs disappear when an operation succeeds, fails or is
//! cancelled. Both cumulative writes and peak retained scratch have hard quotas.
//! Every immutable run is SHA-256 checked through complete EOF before its data
//! can become another trusted run or a published median map.

use super::CaptureError;
use sha2::{Digest, Sha256};
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};

const RECORD_BYTES: u64 = 24;
const IO_BUFFER_BYTES: usize = 64 * 1024;
const CANCEL_INTERVAL: u64 = 512;
const DEFAULT_SCRATCH_BYTES: u64 = 32 * 1024 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Limits {
    chunk_records: usize,
    fan_in: usize,
    max_sites: usize,
    max_written_bytes: u64,
    max_retained_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            chunk_records: 2 * 1024 * 1024 / std::mem::size_of::<Record>(),
            fan_in: 8,
            max_sites: 100_000,
            max_written_bytes: DEFAULT_SCRATCH_BYTES,
            max_retained_bytes: DEFAULT_SCRATCH_BYTES,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Record {
    site: [u32; 3],
    metric: u32,
    value: f64,
}

impl PartialEq for Record {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Record {}
impl PartialOrd for Record {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Record {
    fn cmp(&self, other: &Self) -> Ordering {
        self.site
            .cmp(&other.site)
            .then_with(|| self.metric.cmp(&other.metric))
            .then_with(|| self.value.total_cmp(&other.value))
    }
}

impl Record {
    fn bytes(self) -> [u8; RECORD_BYTES as usize] {
        let mut bytes = [0; RECORD_BYTES as usize];
        for (index, coordinate) in self.site.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&coordinate.to_le_bytes());
        }
        bytes[12..16].copy_from_slice(&self.metric.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.value.to_bits().to_le_bytes());
        bytes
    }

    fn read(bytes: [u8; RECORD_BYTES as usize]) -> Result<Self, CaptureError> {
        let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let metric = word(12);
        if metric >= 6 {
            return Err(failure("CAN_AGGREGATE_CORRUPT", "Invalid scratch metric."));
        }
        Ok(Self {
            site: [word(0), word(4), word(8)],
            metric,
            value: f64::from_bits(u64::from_le_bytes(bytes[16..24].try_into().unwrap())),
        })
    }
}

struct Run {
    file: File,
    count: u64,
    digest: [u8; 32],
}

struct RunReader {
    reader: BufReader<File>,
    remaining: u64,
    previous: Option<Record>,
    digest: Sha256,
    expected_digest: [u8; 32],
    verified: bool,
}

impl RunReader {
    fn new(run: Run) -> Self {
        Self {
            reader: BufReader::with_capacity(IO_BUFFER_BYTES, run.file),
            remaining: run.count,
            previous: None,
            digest: Sha256::new(),
            expected_digest: run.digest,
            verified: false,
        }
    }

    fn next(&mut self) -> Result<Option<Record>, CaptureError> {
        if self.remaining == 0 {
            if self.verified {
                return Ok(None);
            }
            let mut extra = [0];
            if self
                .reader
                .read(&mut extra)
                .map_err(|e| io_failure("checking scratch end", e))?
                != 0
            {
                return Err(failure("CAN_AGGREGATE_CORRUPT", "Extra scratch records."));
            }
            let actual: [u8; 32] = self.digest.clone().finalize().into();
            if actual != self.expected_digest {
                return Err(failure(
                    "CAN_AGGREGATE_CORRUPT",
                    "Median scratch SHA-256 mismatch; no partial aggregate was published.",
                ));
            }
            self.verified = true;
            return Ok(None);
        }
        let mut bytes = [0; RECORD_BYTES as usize];
        self.reader
            .read_exact(&mut bytes)
            .map_err(|e| io_failure("reading scratch record", e))?;
        self.digest.update(bytes);
        let record = Record::read(bytes)?;
        if self.previous.is_some_and(|previous| previous > record) {
            return Err(failure("CAN_AGGREGATE_CORRUPT", "Unsorted scratch run."));
        }
        self.remaining -= 1;
        self.previous = Some(record);
        Ok(Some(record))
    }
}

struct Budget {
    limits: Limits,
    written: u64,
    retained: u64,
}

impl Budget {
    fn output(&mut self, count: u64) -> Result<(), CaptureError> {
        let bytes = count
            .checked_mul(RECORD_BYTES)
            .ok_or_else(|| limit_failure("Scratch length overflow."))?;
        let written = self
            .written
            .checked_add(bytes)
            .ok_or_else(|| limit_failure("Scratch write count overflow."))?;
        let retained = self
            .retained
            .checked_add(bytes)
            .ok_or_else(|| limit_failure("Scratch retention count overflow."))?;
        if written > self.limits.max_written_bytes || retained > self.limits.max_retained_bytes {
            return Err(limit_failure(format!(
                "Exact CAN medians require {written} cumulative scratch bytes and {retained} retained scratch bytes; limits are {} and {} bytes. No partial aggregate was published.",
                self.limits.max_written_bytes, self.limits.max_retained_bytes
            )));
        }
        self.written = written;
        self.retained = retained;
        Ok(())
    }
}

pub(super) struct MetricSpool {
    buffer: Vec<Record>,
    // Each level retains fewer than fan_in runs. A full level merges and carries
    // immediately, so run metadata/handles grow logarithmically, never per sample.
    levels: Vec<Vec<Run>>,
    counts: BTreeMap<[u32; 3], u64>,
    budget: Budget,
    failed: Option<CaptureError>,
}

impl MetricSpool {
    pub(super) fn new() -> Result<Self, CaptureError> {
        Self::with_limits(Limits::default())
    }

    fn with_limits(limits: Limits) -> Result<Self, CaptureError> {
        if limits.chunk_records == 0 || !(2..=8).contains(&limits.fan_in) || limits.max_sites == 0 {
            return Err(limit_failure("Invalid exact-median resource limits."));
        }
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(limits.chunk_records)
            .map_err(|_| limit_failure("Cannot allocate the bounded median sort chunk."))?;
        Ok(Self {
            buffer,
            levels: Vec::new(),
            counts: BTreeMap::new(),
            budget: Budget {
                limits,
                written: 0,
                retained: 0,
            },
            failed: None,
        })
    }

    pub(super) fn push(
        &mut self,
        site: [u32; 3],
        values: [f64; 6],
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<(), CaptureError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let result = self.push_inner(site, values, cancelled);
        if let Err(error) = &result {
            self.failed = Some(error.clone());
        }
        result
    }

    fn push_inner(
        &mut self,
        site: [u32; 3],
        values: [f64; 6],
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<(), CaptureError> {
        check_cancelled(cancelled)?;
        if !self.counts.contains_key(&site) && self.counts.len() >= self.budget.limits.max_sites {
            return Err(limit_failure(
                "Exact median native-site count exceeds 100,000 or the configured limit.",
            ));
        }
        let count = self.counts.entry(site).or_default();
        *count = count
            .checked_add(1)
            .ok_or_else(|| limit_failure("Accepted observation count overflow."))?;
        for (metric, value) in values.into_iter().enumerate() {
            self.buffer.push(Record {
                site,
                metric: metric as u32,
                value,
            });
            if self.buffer.len() == self.budget.limits.chunk_records {
                self.spill(cancelled)?;
            }
        }
        Ok(())
    }

    fn spill(&mut self, cancelled: &mut impl FnMut() -> bool) -> Result<(), CaptureError> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        check_cancelled(cancelled)?;
        // Unstable sorting is in-place; equal keys contain identical value bits.
        // The chunk bound also bounds the only non-interruptible sorting phase.
        self.buffer.sort_unstable();
        check_cancelled(cancelled)?;
        let count = self.buffer.len() as u64;
        self.budget.output(count)?;
        let file = tempfile::tempfile().map_err(|e| io_failure("creating median scratch", e))?;
        let mut writer = BufWriter::with_capacity(IO_BUFFER_BYTES, file);
        let mut digest = Sha256::new();
        for (index, record) in self.buffer.iter().enumerate() {
            if (index as u64).is_multiple_of(CANCEL_INTERVAL) {
                check_cancelled(cancelled)?;
            }
            let bytes = record.bytes();
            writer
                .write_all(&bytes)
                .map_err(|e| io_failure("writing median scratch", e))?;
            digest.update(bytes);
        }
        let run = completed_run(writer, count, digest.finalize().into())?;
        self.buffer.clear();
        self.carry(run, 0, cancelled)
    }

    fn carry(
        &mut self,
        mut run: Run,
        mut level: usize,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<(), CaptureError> {
        loop {
            check_cancelled(cancelled)?;
            if level == self.levels.len() {
                self.levels.push(Vec::new());
            }
            self.levels[level].push(run);
            if self.levels[level].len() < self.budget.limits.fan_in {
                return Ok(());
            }
            let runs = std::mem::take(&mut self.levels[level]);
            run = merge(runs, &mut self.budget, cancelled)?;
            level += 1;
        }
    }

    pub(super) fn finish(
        mut self,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<BTreeMap<[u32; 3], [f64; 6]>, CaptureError> {
        if let Some(error) = self.failed.take() {
            return Err(error);
        }
        check_cancelled(cancelled)?;
        self.spill(cancelled)?;
        let mut runs: Vec<_> = self.levels.into_iter().flatten().collect();
        // Final consolidation retains the same fan-in bound as online carries.
        while runs.len() > 1 {
            let mut inputs = runs.into_iter();
            let mut next = Vec::new();
            loop {
                let group: Vec<_> = inputs.by_ref().take(self.budget.limits.fan_in).collect();
                if group.is_empty() {
                    break;
                }
                next.push(if group.len() == 1 {
                    group.into_iter().next().unwrap()
                } else {
                    merge(group, &mut self.budget, cancelled)?
                });
            }
            runs = next;
        }
        let Some(run) = runs.pop() else {
            return Ok(BTreeMap::new());
        };
        let mut reader = RunReader::new(run);
        let mut result = BTreeMap::new();
        let mut visited = 0_u64;
        for (site, count) in self.counts {
            let mut medians = [0.0; 6];
            for (metric, median) in medians.iter_mut().enumerate() {
                let lower = (count - 1) / 2;
                let upper = count / 2;
                let mut low_value = 0.0;
                for index in 0..count {
                    if visited.is_multiple_of(CANCEL_INTERVAL) {
                        check_cancelled(cancelled)?;
                    }
                    let record = reader.next()?.ok_or_else(|| {
                        failure("CAN_AGGREGATE_CORRUPT", "Missing median scratch records.")
                    })?;
                    if record.site != site || record.metric != metric as u32 {
                        return Err(failure(
                            "CAN_AGGREGATE_CORRUPT",
                            "Scratch group does not match accepted observations.",
                        ));
                    }
                    if index == lower {
                        low_value = record.value;
                    }
                    if index == upper {
                        // Preserve the legacy even-median operation exactly,
                        // including signed-zero and finite-overflow behaviour.
                        *median = if lower == upper {
                            record.value
                        } else {
                            (low_value + record.value) / 2.0
                        };
                    }
                    visited += 1;
                }
            }
            result.insert(site, medians);
        }
        if reader.next()?.is_some() {
            return Err(failure(
                "CAN_AGGREGATE_CORRUPT",
                "Unaccounted median scratch records.",
            ));
        }
        check_cancelled(cancelled)?;
        Ok(result)
    }
}

fn merge(
    runs: Vec<Run>,
    budget: &mut Budget,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<Run, CaptureError> {
    check_cancelled(cancelled)?;
    if !(2..=8).contains(&runs.len()) {
        return Err(limit_failure("Exact median merge fan-in is outside 2..=8."));
    }
    let count = runs.iter().try_fold(0_u64, |sum, run| {
        sum.checked_add(run.count)
            .ok_or_else(|| limit_failure("Scratch merge count overflow."))
    })?;
    budget.output(count)?;
    let file = tempfile::tempfile().map_err(|e| io_failure("creating merge scratch", e))?;
    let mut writer = BufWriter::with_capacity(IO_BUFFER_BYTES, file);
    let mut digest = Sha256::new();
    let mut readers: Vec<_> = runs.into_iter().map(RunReader::new).collect();
    let mut heap = BinaryHeap::new();
    for (index, reader) in readers.iter_mut().enumerate() {
        if let Some(record) = reader.next()? {
            heap.push(Reverse((record, index)));
        }
    }
    let mut written = 0_u64;
    while let Some(Reverse((record, index))) = heap.pop() {
        if written.is_multiple_of(CANCEL_INTERVAL) {
            check_cancelled(cancelled)?;
        }
        let bytes = record.bytes();
        writer
            .write_all(&bytes)
            .map_err(|e| io_failure("writing merged scratch", e))?;
        digest.update(bytes);
        written += 1;
        if let Some(record) = readers[index].next()? {
            heap.push(Reverse((record, index)));
        }
    }
    if written != count {
        return Err(failure(
            "CAN_AGGREGATE_CORRUPT",
            "Scratch merge length mismatch.",
        ));
    }
    let output = completed_run(writer, count, digest.finalize().into())?;
    drop(readers);
    budget.retained -= count * RECORD_BYTES;
    check_cancelled(cancelled)?;
    Ok(output)
}

fn completed_run(
    mut writer: BufWriter<File>,
    count: u64,
    digest: [u8; 32],
) -> Result<Run, CaptureError> {
    writer
        .flush()
        .map_err(|e| io_failure("flushing median scratch", e))?;
    let mut file = writer
        .into_inner()
        .map_err(|e| io_failure("closing median scratch writer", e.into_error()))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| io_failure("rewinding median scratch", e))?;
    Ok(Run {
        file,
        count,
        digest,
    })
}

fn check_cancelled(cancelled: &mut impl FnMut() -> bool) -> Result<(), CaptureError> {
    if cancelled() {
        return Err(failure(
            "TUNING_RETIRED",
            "The exact CAN aggregation was cancelled; no partial aggregate was published.",
        ));
    }
    Ok(())
}

fn failure(code: &'static str, message: impl Into<String>) -> CaptureError {
    CaptureError {
        code,
        message: message.into(),
    }
}
fn limit_failure(message: impl Into<String>) -> CaptureError {
    failure("CAN_AGGREGATE_LIMIT", message)
}
fn io_failure(operation: &str, error: std::io::Error) -> CaptureError {
    failure(
        "CAN_AGGREGATE_IO",
        format!("Failed {operation}: {error}. No partial aggregate was published."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_limits() -> Limits {
        Limits {
            chunk_records: 37,
            fan_in: 2,
            max_sites: 10_000,
            max_written_bytes: 64 * 1024 * 1024,
            max_retained_bytes: 64 * 1024 * 1024,
        }
    }

    fn reference(observations: &[([u32; 3], [f64; 6])]) -> BTreeMap<[u32; 3], [f64; 6]> {
        let mut grouped = BTreeMap::<[u32; 3], [Vec<f64>; 6]>::new();
        for (site, values) in observations {
            let metrics = grouped.entry(*site).or_default();
            for (metric, value) in metrics.iter_mut().zip(values) {
                metric.push(*value);
            }
        }
        grouped
            .into_iter()
            .map(|(site, metrics)| {
                let medians = metrics.map(|mut values| {
                    values.sort_by(f64::total_cmp);
                    let middle = values.len() / 2;
                    if values.len().is_multiple_of(2) {
                        (values[middle - 1] + values[middle]) / 2.0
                    } else {
                        values[middle]
                    }
                });
                (site, medians)
            })
            .collect()
    }

    fn assert_exact(
        actual: &BTreeMap<[u32; 3], [f64; 6]>,
        expected: &BTreeMap<[u32; 3], [f64; 6]>,
    ) {
        assert_eq!(actual.len(), expected.len());
        for (site, expected) in expected {
            assert_eq!(
                actual.get(site).unwrap().map(f64::to_bits),
                expected.map(f64::to_bits),
                "native site {site:?}"
            );
        }
    }

    #[test]
    fn exact_even_and_odd_medians_preserve_metric_values() {
        let mut spool = MetricSpool::new().unwrap();
        let mut never = || false;
        for value in [3.0, 1.0, 2.0] {
            spool.push([1, 2, 3], [value; 6], &mut never).unwrap();
        }
        for value in [2.0, 8.0] {
            spool.push([0, 0, 0], [value; 6], &mut never).unwrap();
        }
        let actual = spool.finish(&mut never).unwrap();
        assert_eq!(actual.get(&[1, 2, 3]), Some(&[2.0; 6]));
        assert_eq!(actual.get(&[0, 0, 0]), Some(&[5.0; 6]));
    }

    #[test]
    fn cancellation_never_returns_a_partial_aggregate() {
        let mut spool = MetricSpool::new().unwrap();
        let mut cancelled = || true;
        let error = spool.push([0; 3], [1.0; 6], &mut cancelled).unwrap_err();
        assert_eq!(error.code, "TUNING_RETIRED");
        let error = spool.finish(&mut || false).unwrap_err();
        assert_eq!(error.code, "TUNING_RETIRED");
    }

    #[test]
    fn multilevel_spills_match_total_order_reference_bit_for_bit() {
        let mut observations = Vec::new();
        let values = [
            -0.0,
            0.0,
            1.0,
            -1.0,
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE,
            f64::MAX,
            -f64::MAX,
            f64::from_bits(1),
            -f64::from_bits(1),
            1.0,
        ];
        for index in 0..1_001_u32 {
            let source = values[index as usize % values.len()];
            let ratio = f64::from(((index % 29) as f32 - 14.0) / 7.0);
            let metrics = [
                ratio,
                source,
                values[(index as usize + 3) % values.len()],
                f64::from(index % 13),
                -source,
                source,
            ];
            observations.push(([index % 17, (index / 17) % 3, 0], metrics));
        }
        // Dedicated signed-zero, odd and even-overflow groups.
        for values in [[-0.0; 6], [-0.0; 6]] {
            observations.push(([100, 0, 0], values));
        }
        observations.push(([101, 0, 0], [-0.0; 6]));
        observations.push(([101, 0, 0], [0.0; 6]));
        observations.push(([102, 0, 0], [f64::MAX; 6]));
        observations.push(([102, 0, 0], [f64::MAX; 6]));
        let mut spool = MetricSpool::with_limits(tiny_limits()).unwrap();
        for (site, values) in &observations {
            spool.push(*site, *values, &mut || false).unwrap();
        }
        assert!(spool.levels.len() >= 7);
        assert!(spool.levels.iter().all(|level| level.len() < 2));
        assert_exact(
            &spool.finish(&mut || false).unwrap(),
            &reference(&observations),
        );
    }

    #[test]
    fn many_sites_stream_stays_within_chunk_and_run_metadata_bounds() {
        let mut limits = tiny_limits();
        limits.chunk_records = 251;
        limits.fan_in = 8;
        let mut spool = MetricSpool::with_limits(limits).unwrap();
        let mut observations = Vec::new();
        for index in 0..20_003_u32 {
            let site = [index % 997, index % 7, 0];
            let values = [f64::from(index % 31); 6];
            observations.push((site, values));
            spool.push(site, values, &mut || false).unwrap();
            assert!(spool.buffer.len() < limits.chunk_records);
            assert!(spool.levels.iter().all(|runs| runs.len() < limits.fan_in));
            assert!(spool.levels.len() <= 4);
        }
        assert_exact(
            &spool.finish(&mut || false).unwrap(),
            &reference(&observations),
        );
    }

    #[test]
    fn written_and_retained_quotas_fail_closed_separately() {
        for written_quota in [false, true] {
            let mut limits = tiny_limits();
            limits.chunk_records = 6;
            if written_quota {
                limits.max_written_bytes = RECORD_BYTES * 6 - 1;
            } else {
                limits.max_retained_bytes = RECORD_BYTES * 6 - 1;
            }
            let mut spool = MetricSpool::with_limits(limits).unwrap();
            let error = spool.push([0; 3], [1.0; 6], &mut || false).unwrap_err();
            assert_eq!(error.code, "CAN_AGGREGATE_LIMIT");
            assert!(error.message.contains("cumulative scratch bytes"));
            assert_eq!(spool.finish(&mut || false).unwrap_err().code, error.code);
        }
        // Inputs fit, but retaining both inputs and their merge output does not.
        let mut limits = tiny_limits();
        limits.chunk_records = 6;
        limits.max_retained_bytes = 3 * 6 * RECORD_BYTES;
        let mut spool = MetricSpool::with_limits(limits).unwrap();
        spool.push([0; 3], [1.0; 6], &mut || false).unwrap();
        assert_eq!(
            spool
                .push([0; 3], [2.0; 6], &mut || false)
                .unwrap_err()
                .code,
            "CAN_AGGREGATE_LIMIT"
        );
    }

    #[test]
    fn native_site_limit_and_invalid_limits_are_explicit() {
        let mut limits = tiny_limits();
        limits.max_sites = 1;
        let mut spool = MetricSpool::with_limits(limits).unwrap();
        spool.push([0; 3], [1.0; 6], &mut || false).unwrap();
        assert_eq!(
            spool
                .push([1; 3], [1.0; 6], &mut || false)
                .unwrap_err()
                .code,
            "CAN_AGGREGATE_LIMIT"
        );
        for (chunk_records, fan_in) in [(0, 8), (6, 1), (6, 9)] {
            let limits = Limits {
                chunk_records,
                fan_in,
                ..tiny_limits()
            };
            assert!(MetricSpool::with_limits(limits).is_err());
        }
    }

    #[test]
    fn cancellation_interrupts_sort_boundary_merge_and_final_scan() {
        let mut limits = tiny_limits();
        limits.chunk_records = 6;
        let mut spool = MetricSpool::with_limits(limits).unwrap();
        let mut checks = 0;
        let error = spool
            .push([0; 3], [1.0; 6], &mut || {
                checks += 1;
                checks == 3 // Immediately after the bounded in-place sort.
            })
            .unwrap_err();
        assert_eq!(error.code, "TUNING_RETIRED");

        let mut spool = MetricSpool::with_limits(tiny_limits()).unwrap();
        for index in 0..300 {
            spool
                .push([0; 3], [f64::from(index); 6], &mut || false)
                .unwrap();
        }
        spool.spill(&mut || false).unwrap();
        let mut runs: Vec<_> = spool.levels.into_iter().flatten().collect();
        assert!(runs.len() >= 2);
        let inputs: Vec<_> = runs.drain(..2).collect();
        let mut checks = 0;
        let error = merge(inputs, &mut spool.budget, &mut || {
            checks += 1;
            checks == 3 // After at most 512 merge records.
        })
        .err()
        .unwrap();
        assert_eq!(error.code, "TUNING_RETIRED");

        let mut limits = tiny_limits();
        limits.chunk_records = 10_000;
        let mut spool = MetricSpool::with_limits(limits).unwrap();
        for index in 0..300 {
            spool
                .push([0; 3], [f64::from(index); 6], &mut || false)
                .unwrap();
        }
        spool.spill(&mut || false).unwrap();
        let mut checks = 0;
        let error = spool
            .finish(&mut || {
                checks += 1;
                checks == 3 // Final scan reaches its next 512-record checkpoint.
            })
            .unwrap_err();
        assert_eq!(error.code, "TUNING_RETIRED");
    }

    #[test]
    fn scratch_truncation_extra_bytes_and_unsorted_records_are_errors() {
        for mode in 0..3 {
            let file = tempfile::tempfile().unwrap();
            let mut writer = BufWriter::new(file);
            let first = Record {
                site: [0; 3],
                metric: 0,
                value: 2.0,
            };
            writer.write_all(&first.bytes()).unwrap();
            let mut run = completed_run(writer, 1, Sha256::digest(first.bytes()).into()).unwrap();
            match mode {
                0 => run.count = 2,
                1 => run.count = 0,
                _ => {
                    run.file.seek(SeekFrom::End(0)).unwrap();
                    run.file
                        .write_all(
                            &Record {
                                value: 1.0,
                                ..first
                            }
                            .bytes(),
                        )
                        .unwrap();
                    run.file.seek(SeekFrom::Start(0)).unwrap();
                    run.count = 2;
                }
            }
            let mut reader = RunReader::new(run);
            if mode != 1 {
                reader.next().unwrap();
            }
            let error = reader.next().unwrap_err();
            assert!(matches!(
                error.code,
                "CAN_AGGREGATE_IO" | "CAN_AGGREGATE_CORRUPT"
            ));
        }
    }

    #[test]
    fn finite_sorted_numeric_bitflip_cannot_publish_changed_median() {
        for merged in [false, true] {
            let limits = Limits {
                chunk_records: 6,
                fan_in: 2,
                ..tiny_limits()
            };
            let mut spool = MetricSpool::with_limits(limits).unwrap();
            spool.push([0; 3], [1.0; 6], &mut || false).unwrap();
            if merged {
                spool.push([0; 3], [3.0; 6], &mut || false).unwrap();
            }
            let run = &mut spool.levels[usize::from(merged)][0];
            flip_finite_payload_bit(run);
            let error = spool.finish(&mut || false).unwrap_err();
            assert_eq!(error.code, "CAN_AGGREGATE_CORRUPT");
            assert!(error.message.contains("SHA-256 mismatch"));
        }
    }

    fn flip_finite_payload_bit(run: &mut Run) {
        // One payload bit changes 1.0 to the next finite representable f64.
        // Site, metric, count and record ordering are all still valid.
        run.file.seek(SeekFrom::Start(16)).unwrap();
        run.file
            .write_all(&(1.0_f64.to_bits() ^ 1).to_le_bytes())
            .unwrap();
        run.file.seek(SeekFrom::Start(0)).unwrap();
    }

    #[test]
    fn corrupted_input_run_cannot_be_blessed_by_online_merge() {
        let limits = Limits {
            chunk_records: 6,
            fan_in: 2,
            ..tiny_limits()
        };
        let mut spool = MetricSpool::with_limits(limits).unwrap();
        spool.push([0; 3], [1.0; 6], &mut || false).unwrap();
        flip_finite_payload_bit(&mut spool.levels[0][0]);
        let error = spool.push([0; 3], [3.0; 6], &mut || false).unwrap_err();
        assert_eq!(error.code, "CAN_AGGREGATE_CORRUPT");
        assert!(error.message.contains("SHA-256 mismatch"));
        assert_eq!(spool.finish(&mut || false).unwrap_err(), error);
    }

    #[test]
    fn failed_scratch_flush_is_a_visible_domain_error() {
        let scratch = tempfile::NamedTempFile::new().unwrap();
        let read_only = File::open(scratch.path()).unwrap();
        let mut writer = BufWriter::new(read_only);
        writer
            .write_all(
                &Record {
                    site: [0; 3],
                    metric: 0,
                    value: 1.0,
                }
                .bytes(),
            )
            .unwrap();
        let error = completed_run(writer, 1, [0; 32]).err().unwrap();
        assert_eq!(error.code, "CAN_AGGREGATE_IO");
        assert!(error.message.contains("flushing median scratch"));
    }

    #[test]
    fn empty_spool_returns_no_cells() {
        assert!(
            MetricSpool::new()
                .unwrap()
                .finish(&mut || false)
                .unwrap()
                .is_empty()
        );
    }
}
