use super::*;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

const FRAME: &[u8] = b"(1788076814.100000000000001) can0 641#001100640B1E0000\n";

fn gzip(raw: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(raw).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn streamed_document_preserves_exact_memory_document_evidence() {
    let raw = b"(10.000000000000000001) can0 100#1234\r\n\n(9.25) can0 100#00\n(9.3) can1 00000100#FF\n(9.4) can0 100#0";
    let memory = CanDocument::from_bytes_with(raw, "SYNTHETIC.log", false, &|| false).unwrap();
    let disk =
        CanDocument::from_reader_with(raw.as_slice(), "SYNTHETIC.log", false, &|| false).unwrap();
    assert!(disk.is_disk_backed());
    assert!(disk.source_bytes().is_none());
    assert!(disk.decompressed_bytes().is_none());
    assert_eq!(memory.source_hash(), disk.source_hash());
    assert_eq!(memory.decompressed_hash(), disk.decompressed_hash());
    assert_eq!(memory.summary(), disk.summary());
    assert_eq!(memory.clocks(), disk.clocks());
    for index in 0..=memory.summary().physical_records {
        assert_eq!(disk.try_record(index).unwrap(), memory.record(index));
    }
    for index in 0..=memory.summary().complete_frames {
        assert_eq!(disk.try_frame(index).unwrap(), memory.frame(index));
    }
    let frames = disk
        .frames_with()
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(frames.len(), memory.summary().complete_frames);
    for frame in frames {
        assert_eq!(Some(frame.clone()), memory.frame(frame.sequence));
    }
}

struct PatternReader {
    pattern: Vec<u8>,
    position: u64,
    length: u64,
}
impl Read for PatternReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let count = output.len().min((self.length - self.position) as usize);
        let mut done = 0;
        while done < count {
            let start = self.position as usize % self.pattern.len();
            let n = (self.pattern.len() - start).min(count - done);
            output[done..done + n].copy_from_slice(&self.pattern[start..start + n]);
            done += n;
            self.position += n as u64;
        }
        Ok(count)
    }
}
#[test]
fn streamed_generated_source_above_128_mib_has_complete_hashes_and_bounded_indexes() {
    let mut padding = vec![b' '; MAX_CAN_LINE_BYTES];
    *padding.last_mut().unwrap() = b'\n';
    let repeats = MAX_CAN_BYTES / padding.len() + 1;
    let padding_bytes = (repeats * padding.len()) as u64;
    let suffix = b"(1788076814.100000000000002) can0 641#0000\n";
    let mut expected = Sha256::new();
    expected.update(FRAME);
    for _ in 0..repeats {
        expected.update(&padding);
    }
    expected.update(suffix);
    let expected = format!("{:x}", expected.finalize());
    let reader = FRAME
        .chain(PatternReader {
            pattern: padding,
            position: 0,
            length: padding_bytes,
        })
        .chain(suffix.as_slice());
    let document =
        CanDocument::from_reader_with(reader, "SYNTHETIC-over-128MiB.log", false, &|| false)
            .unwrap();
    assert_eq!(document.source_hash(), expected);
    assert_eq!(document.decompressed_hash(), expected);
    assert_eq!(document.summary().physical_records, repeats + 2);
    assert_eq!(document.summary().complete_frames, 2);
    assert_eq!(document.summary().blank_records, repeats);
    assert!(document.records.is_empty() && document.frames.is_empty());
    assert!(document.source.is_empty() && document.text.is_empty());
    let stats = document.storage_stats();
    eprintln!(
        "large CAN reader source_bytes={} decompressed_bytes={} scratch_bytes={} physical_records={} frames={}",
        stats.source_bytes,
        stats.decompressed_bytes,
        stats.scratch_bytes,
        document.summary().physical_records,
        document.summary().complete_frames
    );
    let bytes = FRAME.len() as u64 + padding_bytes + suffix.len() as u64;
    assert_eq!(stats.source_bytes, bytes);
    assert_eq!(stats.decompressed_bytes, bytes);
    assert!(stats.decompressed_bytes > MAX_CAN_BYTES as u64);
    assert_eq!(stats.scratch_bytes, bytes + ((repeats + 2 + 2) * 36) as u64);
    let last = document.try_frame(1).unwrap().unwrap();
    assert_eq!(last.line_number, repeats + 2);
    assert_eq!(last.byte_offset as u64, FRAME.len() as u64 + padding_bytes);
    assert_eq!(last.time.literal, "1788076814.100000000000002");
    assert_eq!(document.frames_with().unwrap().count(), 2);
}
#[test]
fn streamed_record_index_accepts_over_one_million_records_without_ram_vectors() {
    let repeats = MAX_CAN_RECORDS;
    let reader = FRAME.chain(PatternReader {
        pattern: vec![b'\n'],
        position: 0,
        length: repeats as u64,
    });
    let document =
        CanDocument::from_reader_with(reader, "SYNTHETIC-million.log", false, &|| false).unwrap();
    assert_eq!(document.summary().physical_records, repeats + 1);
    assert_eq!(document.summary().blank_records, repeats);
    assert!(document.records.is_empty() && document.frames.is_empty());
    assert_eq!(document.try_record(repeats).unwrap().unwrap().raw, b"\n");
}
#[test]
fn streamed_gzip_validates_all_members_crc_size_trailing_bytes_and_tail() {
    let tail = b"(1788076814.200000000000001) can0 641#0";
    let plain = [FRAME, tail].concat();
    let split = 13;
    let packed = [
        gzip(&plain[..split]),
        vec![0; 3],
        gzip(&plain[split..]),
        vec![0; 7],
    ]
    .concat();
    let document =
        CanDocument::from_reader_with(packed.as_slice(), "SYNTHETIC.log.gz", true, &|| false)
            .unwrap();
    assert_eq!(document.source_hash(), crate::offline_file::hash(&packed));
    assert_eq!(
        document.decompressed_hash(),
        crate::offline_file::hash(&plain)
    );
    assert_eq!(document.storage_stats().source_bytes, packed.len() as u64);
    assert_eq!(
        document.try_record(1).unwrap().unwrap().kind,
        CanRecordKind::IgnoredTail
    );
    let memory = CanDocument::from_bytes_with(&packed, "SYNTHETIC", true, &|| false).unwrap();
    assert_eq!(document.summary(), memory.summary());
    for (mut corrupt, offset) in [
        (gzip(&plain), 8),
        (gzip(&plain), 4),
        ([gzip(FRAME), gzip(tail)].concat(), 8),
    ] {
        let index = corrupt.len() - offset;
        corrupt[index] ^= 0x10;
        assert_eq!(
            CanDocument::from_reader_with(corrupt.as_slice(), "SYNTHETIC", true, &|| false)
                .unwrap_err()
                .code(),
            "CAN_GZIP_INTEGRITY"
        );
    }
    let compressed = gzip(&plain);
    for missing in [1, 4, 8, compressed.len() - 1] {
        assert_eq!(
            CanDocument::from_reader_with(
                &compressed[..compressed.len() - missing],
                "SYNTHETIC",
                true,
                &|| false
            )
            .unwrap_err()
            .code(),
            "CAN_GZIP_INTEGRITY"
        );
    }
    for suffix in [b"not a member".as_slice(), &[0, 0, 1], &[0x1f, 0x8b]] {
        let invalid = [compressed.as_slice(), suffix].concat();
        assert_eq!(
            CanDocument::from_reader_with(invalid.as_slice(), "SYNTHETIC", true, &|| false)
                .unwrap_err()
                .code(),
            "CAN_GZIP_INTEGRITY"
        );
    }
}
#[test]
fn streamed_gzip_header_strings_are_bounded_before_decoder_allocates() {
    let base = gzip(FRAME);
    let mut invalid = base[..10].to_vec();
    invalid[3] |= 8; // FNAME, with no terminating NUL inside the header limit.
    invalid.extend(std::iter::repeat_n(b'A', MAX_CAN_LINE_BYTES));
    invalid.push(0);
    invalid.extend_from_slice(&base[10..]);
    assert_eq!(
        CanDocument::from_reader_with(invalid.as_slice(), "SYNTHETIC", true, &|| false)
            .unwrap_err()
            .code(),
        "CAN_GZIP_HEADER_LIMIT"
    );
}
#[test]
fn streamed_line_ascii_and_eof_rules_match_memory_reader() {
    for fragment in [
        b"(".as_slice(),
        b"(178807",
        b"(1788076814.",
        b"(1788076814.2)",
        b"(1788076814.2) can0",
        b"(1788076814.2) can0 64",
        b"(1788076814.2) can0 641#0",
        b"(1788076814.2) can0 641#0\n",
    ] {
        for suffix in [b"".as_slice(), b"\n\n(1788076815) can0 641#00\n"] {
            let raw = [FRAME, fragment, suffix].concat();
            let memory = CanDocument::from_bytes_with(&raw, "SYNTHETIC", false, &|| false).unwrap();
            let stream =
                CanDocument::from_reader_with(raw.as_slice(), "SYNTHETIC", false, &|| false)
                    .unwrap();
            assert_eq!(memory.summary(), stream.summary());
            for index in 0..memory.summary().physical_records {
                assert_eq!(memory.record(index), stream.try_record(index).unwrap());
            }
        }
    }
    let mut line = b"(1) can0 100#00".to_vec();
    line.resize(MAX_CAN_LINE_BYTES - 1, b' ');
    line.push(b'\n');
    assert!(CanDocument::from_reader_with(line.as_slice(), "SYNTHETIC", false, &|| false).is_ok());
    line.insert(0, b' ');
    assert_eq!(
        CanDocument::from_reader_with(line.as_slice(), "SYNTHETIC", false, &|| false)
            .unwrap_err()
            .code(),
        "CAN_LINE_LIMIT"
    );
    let raw = [FRAME, b"\x80\n"].concat();
    let error =
        CanDocument::from_reader_with(raw.as_slice(), "SYNTHETIC", false, &|| false).unwrap_err();
    assert_eq!(error.code(), "CAN_ENCODING");
    assert_eq!(error.line(), Some(2));
}
#[test]
fn streamed_resource_quotas_are_exact_and_do_not_publish_prefixes() {
    let one = b"(1) can0 100#00\n";
    let base = CanStreamLimits::default();
    let limits = CanStreamLimits {
        source_bytes: one.len() as u64,
        decompressed_bytes: one.len() as u64,
        scratch_bytes: one.len() as u64 + 72,
        physical_records: 1,
        ..base
    };
    assert!(
        CanDocument::from_reader_with_limits(one.as_slice(), "SYNTHETIC", false, &|| false, limits)
            .is_ok()
    );
    for (limits, code) in [
        (
            CanStreamLimits {
                source_bytes: one.len() as u64 - 1,
                ..base
            },
            "CAN_SOURCE_LIMIT",
        ),
        (
            CanStreamLimits {
                decompressed_bytes: one.len() as u64 - 1,
                ..base
            },
            "CAN_DECOMPRESSED_LIMIT",
        ),
        (
            CanStreamLimits {
                scratch_bytes: one.len() as u64 + 71,
                ..base
            },
            "CAN_SCRATCH_LIMIT",
        ),
        (
            CanStreamLimits {
                physical_records: 0,
                ..base
            },
            "CAN_RECORD_LIMIT",
        ),
        (
            CanStreamLimits {
                metadata_bytes: 1,
                ..base
            },
            "CAN_METADATA_LIMIT",
        ),
    ] {
        assert_eq!(
            CanDocument::from_reader_with_limits(
                one.as_slice(),
                "SYNTHETIC",
                false,
                &|| false,
                limits
            )
            .unwrap_err()
            .code(),
            code
        );
    }
    let packed = gzip(one);
    let limits = CanStreamLimits {
        source_bytes: packed.len() as u64 - 1,
        ..base
    };
    assert_eq!(
        CanDocument::from_reader_with_limits(
            packed.as_slice(),
            "SYNTHETIC",
            true,
            &|| false,
            limits
        )
        .unwrap_err()
        .code(),
        "CAN_SOURCE_LIMIT"
    );
    let two = [one.as_slice(), one].concat();
    let limits = CanStreamLimits {
        physical_records: 1,
        ..base
    };
    assert_eq!(
        CanDocument::from_reader_with_limits(two.as_slice(), "SYNTHETIC", false, &|| false, limits)
            .unwrap_err()
            .code(),
        "CAN_RECORD_LIMIT"
    );
}
struct FailAfter<'a> {
    raw: &'a [u8],
}
struct Choppy<R>(R);
impl<R: Read> Read for Choppy<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let length = output.len().min(7);
        self.0.read(&mut output[..length])
    }
}
#[test]
fn streamed_small_read_boundaries_preserve_source_and_gzip_members() {
    let raw = [
        FRAME,
        b"(1788076814.100000000000002) can1 00000100#001122\r\n",
        b"(1) can0 100#0",
    ]
    .concat();
    let memory = CanDocument::from_bytes_with(&raw, "SYNTHETIC", false, &|| false).unwrap();
    let packed = [gzip(&raw[..21]), vec![0; 7], gzip(&raw[21..]), vec![0; 9]].concat();
    for (input, gzip) in [(raw.as_slice(), false), (packed.as_slice(), true)] {
        let disk =
            CanDocument::from_reader_with(Choppy(input), "SYNTHETIC", gzip, &|| false).unwrap();
        assert_eq!(disk.source_hash(), crate::offline_file::hash(input));
        assert_eq!(disk.decompressed_hash(), memory.decompressed_hash());
        assert_eq!(disk.summary(), memory.summary());
        for index in 0..memory.summary().physical_records {
            assert_eq!(disk.try_record(index).unwrap(), memory.record(index));
        }
    }
    let checks = std::cell::Cell::new(0);
    let error =
        CanDocument::from_reader_with(Choppy(packed.as_slice()), "SYNTHETIC", true, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 18
        })
        .unwrap_err();
    assert_eq!(error.code(), "IMPORT_CANCELLED");
}
impl Read for FailAfter<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.raw.is_empty() {
            Err(io::Error::other("injected late source I/O failure"))
        } else {
            self.raw.read(output)
        }
    }
}
#[test]
fn streamed_cancellation_and_late_source_io_refuse_complete_looking_prefix() {
    use std::cell::Cell;
    let checks = Cell::new(0);
    let reader = FRAME.chain(PatternReader {
        pattern: FRAME.to_vec(),
        position: 0,
        length: FRAME.len() as u64 * 10000,
    });
    let error = CanDocument::from_reader_with(reader, "SYNTHETIC", false, &|| {
        checks.set(checks.get() + 1);
        checks.get() >= 30
    })
    .unwrap_err();
    assert_eq!(error.code(), "IMPORT_CANCELLED");
    assert_eq!(
        CanDocument::from_reader_with(FailAfter { raw: FRAME }, "SYNTHETIC", false, &|| false)
            .unwrap_err()
            .code(),
        "CAN_SOURCE_IO"
    );
    let compressed = gzip(FRAME);
    assert_eq!(
        CanDocument::from_reader_with(FailAfter { raw: &compressed }, "SYNTHETIC", true, &|| false)
            .unwrap_err()
            .code(),
        "CAN_GZIP_INTEGRITY"
    );
}
#[test]
fn streamed_bus_and_backwards_clock_limits_remain_fail_closed() {
    let mut clocks = Vec::new();
    for time in (0..=MAX_CAN_CLOCKS).rev() {
        writeln!(clocks, "({time}.0000000000000001) can0 100#00").unwrap();
    }
    assert_eq!(
        CanDocument::from_reader_with(clocks.as_slice(), "SYNTHETIC", false, &|| false)
            .unwrap_err()
            .code(),
        "CAN_CLOCK_LIMIT"
    );
    let mut buses = Vec::new();
    for bus in 0..=MAX_CAN_BUSES {
        writeln!(buses, "(1) can{bus} 100#00").unwrap();
    }
    assert_eq!(
        CanDocument::from_reader_with(buses.as_slice(), "SYNTHETIC", false, &|| false)
            .unwrap_err()
            .code(),
        "CAN_BUS_LIMIT"
    );
}
