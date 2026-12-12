//! Synthetic ordinary-file tests. These never invoke vendor apps, ports, or ECUs.
use super::*;
use std::cell::Cell;

fn snapshot(path: &Path, maximum: usize, streamed: bool) -> SourceFile {
    if streamed {
        SourceFile::open_streamed_with(path, maximum, &|| false).unwrap()
    } else {
        SourceFile::open_with(path, maximum, &|| false).unwrap()
    }
}

#[test]
fn streamed_snapshot_retains_no_file_bytes_and_hashes_the_complete_large_file() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-multichunk.bin");
    let mut file = File::create(&input).unwrap();
    let mut expected = Sha256::new();
    let mut chunk = [0_u8; 64 * 1024];
    let mut length = 0;
    for index in 0..145 {
        chunk.fill(index as u8);
        file.write_all(&chunk).unwrap();
        expected.update(chunk);
        length += chunk.len();
    }
    file.write_all(b"last partial chunk").unwrap();
    expected.update(b"last partial chunk");
    length += b"last partial chunk".len();
    drop(file);
    let source = SourceFile::open_streamed_with(&input, length, &|| false).unwrap();
    assert!(source.is_streamed());
    assert_eq!(source.byte_len(), length);
    assert_eq!(source.bytes.len(), 0);
    assert_eq!(source.bytes.capacity(), 0);
    assert_eq!(source.sha256, format!("{:x}", expected.finalize()));
    source.check().unwrap();
    let mut reader = source.reader_with(&|| false).unwrap();
    assert_eq!(reader.stream_position().unwrap(), 0);
    let (read_length, read_hash) = streamed_hash(&mut reader, length, &|| false).unwrap();
    assert_eq!(read_length, length);
    assert_eq!(read_hash, source.sha256);
    assert!(source.bytes.is_empty());
}

#[test]
fn small_constructor_and_empty_streamed_snapshot_have_explicit_distinct_modes() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-mode.bin");
    std::fs::write(&input, b"unchanged small source").unwrap();
    let source = SourceFile::open(&input, usize::MAX).unwrap();
    assert!(!source.is_streamed());
    assert_eq!(source.bytes, b"unchanged small source");
    assert_eq!(source.byte_len(), source.bytes.len());
    assert_eq!(source.sha256, hash(&source.bytes));
    source.check().unwrap();
    std::fs::write(&input, []).unwrap();
    let source = SourceFile::open_streamed_with(&input, 0, &|| false).unwrap();
    assert!(source.is_streamed());
    assert_eq!(source.byte_len(), 0);
    assert_eq!(source.bytes.capacity(), 0);
    assert_eq!(source.sha256, hash(&[]));
    source.check().unwrap();
    assert_eq!(
        source
            .reader_with(&|| false)
            .unwrap()
            .stream_position()
            .unwrap(),
        0
    );
}

#[test]
fn opening_and_rechecking_observe_cancellation_between_hash_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-cancel-stream.bin");
    let original = vec![17_u8; 512 * 1024];
    std::fs::write(&input, &original).unwrap();
    let checks = Cell::new(0);
    let cancelled = || {
        checks.set(checks.get() + 1);
        checks.get() >= 4
    };
    assert!(
        SourceFile::open_streamed_with(&input, original.len(), &cancelled)
            .unwrap_err()
            .contains("cancelled")
    );
    assert_eq!(checks.get(), 4);
    for streamed in [false, true] {
        let source = snapshot(&input, original.len(), streamed);
        checks.set(0);
        assert!(
            source
                .reader_with(&cancelled)
                .unwrap_err()
                .contains("cancelled")
        );
        assert_eq!(checks.get(), 4);
        checks.set(0);
        assert!(
            source
                .check_with(&cancelled)
                .unwrap_err()
                .contains("cancelled")
        );
        assert_eq!(checks.get(), 4);
        source.check().unwrap();
    }
    assert_eq!(std::fs::read(&input).unwrap(), original);
}

#[test]
fn stream_hash_rejects_late_growth_within_or_above_the_limit_and_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-changing-during-hash.bin");
    let original = vec![7_u8; 3 * 64 * 1024];
    for (maximum, truncate, expected_error) in [
        (original.len() + 16, false, "length changed"),
        (original.len(), false, "format limit"),
        (original.len(), true, "length changed"),
    ] {
        std::fs::write(&input, &original).unwrap();
        // An ordinary shared handle deliberately models a writer during the hash.
        // Production reader_with holds a Windows lock that rejects this writer.
        let mut reader = File::open(&input).unwrap();
        let checks = Cell::new(0);
        let modify = || {
            checks.set(checks.get() + 1);
            if checks.get() == 3 {
                if truncate {
                    OpenOptions::new()
                        .write(true)
                        .open(&input)
                        .unwrap()
                        .set_len(1)
                        .unwrap();
                } else {
                    OpenOptions::new()
                        .append(true)
                        .open(&input)
                        .unwrap()
                        .write_all(b"late bytes")
                        .unwrap();
                }
            }
            false
        };
        let error = streamed_hash(&mut reader, maximum, &modify).unwrap_err();
        assert!(error.contains(expected_error), "{error}");
    }
}

#[test]
fn all_modes_reject_same_length_edits_shortening_growth_and_identity_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-source.bin");
    let previous = dir.path().join("SYNTHETIC-preserved-source.bin");
    for streamed in [false, true] {
        std::fs::write(&input, b"original").unwrap();
        let source = snapshot(&input, 32, streamed);
        for changed in [
            b"modified".as_slice(),
            b"short",
            b"original plus extra bytes",
        ] {
            std::fs::write(&input, changed).unwrap();
            assert!(source.check().is_err(), "accepted {changed:?}");
            assert!(source.reader_with(&|| false).is_err());
        }
        std::fs::write(&input, b"original").unwrap();
        source.check().unwrap();
        std::fs::rename(&input, &previous).unwrap();
        std::fs::write(&input, b"original").unwrap();
        let replacement = snapshot(&input, 32, streamed);
        assert!(!source.same_identity(&replacement));
        assert!(source.check().is_err());
        assert!(source.reader_with(&|| false).is_err());
        assert_eq!(std::fs::read(&previous).unwrap(), b"original");
        std::fs::remove_file(&previous).unwrap();
    }
}

#[test]
fn streamed_sources_keep_local_regular_file_and_size_restrictions() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-bounds.bin");
    std::fs::write(&input, b"12345").unwrap();
    assert!(SourceFile::open_streamed_with(&input, 4, &|| false).is_err());
    assert!(SourceFile::open_streamed_with(dir.path(), usize::MAX, &|| false).is_err());
    assert!(SourceFile::open_streamed_with(Path::new("relative.bin"), 16, &|| false).is_err());
    #[cfg(windows)]
    for path in [
        "//server/share/file.bin",
        r"C:\input.bin:stream",
        "C:/folder/COM1.log",
        "C:/folder/NUL.bin",
        "C:/folder/invalid\0suffix",
    ] {
        assert!(SourceFile::open_streamed_with(Path::new(path), 16, &|| false).is_err());
    }
    let source = SourceFile::open_streamed_with(&input, usize::MAX, &|| false).unwrap();
    assert_eq!(source.byte_len(), 5);
    std::fs::write(&input, b"123456").unwrap();
    assert!(source.reader_with(&|| false).is_err());
}

#[test]
fn redirecting_snapshot_path_to_an_alias_is_rejected_even_with_equal_file_identity() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-original.bin");
    let traversal = dir.path().join("SYNTHETIC-traversal");
    std::fs::create_dir(&traversal).unwrap();
    let alias = traversal.join("..").join("SYNTHETIC-original.bin");
    std::fs::write(&input, b"original").unwrap();
    for streamed in [false, true] {
        let mut source = snapshot(&input, 32, streamed);
        let alias_source = snapshot(&alias, 32, streamed);
        assert!(source.same_identity(&alias_source));
        source.path = alias.clone();
        assert!(
            source
                .reader_with(&|| false)
                .unwrap_err()
                .contains("path changed")
        );
    }
}

#[test]
#[cfg(windows)]
fn checked_reader_holds_the_source_read_lock_until_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-locked.bin");
    let moved = dir.path().join("SYNTHETIC-moved.bin");
    std::fs::write(&input, b"original").unwrap();
    for streamed in [false, true] {
        let source = snapshot(&input, 32, streamed);
        let reader = source.reader_with(&|| false).unwrap();
        assert!(OpenOptions::new().write(true).open(&input).is_err());
        assert!(std::fs::rename(&input, &moved).is_err());
        drop(reader);
        assert!(OpenOptions::new().write(true).open(&input).is_ok());
        source.check().unwrap();
    }
}

#[test]
fn source_cancellation_or_late_edit_never_publishes_output_and_valid_streamed_source_does() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC-publication-source.bin");
    let target = dir.path().join("SYNTHETIC-new-output.bin");
    let original = vec![31_u8; 256 * 1024];
    std::fs::write(&input, &original).unwrap();
    let source = SourceFile::open_streamed_with(&input, original.len(), &|| false).unwrap();
    let checks = Cell::new(0);
    let cancelled = || {
        checks.set(checks.get() + 1);
        checks.get() >= 5
    };
    assert!(
        publish_new_with(
            &target,
            b"candidate",
            std::slice::from_ref(&source),
            &cancelled
        )
        .is_err()
    );
    assert!(!target.exists());
    let mut writer = OpenOptions::new().write(true).open(&input).unwrap();
    writer.seek(SeekFrom::End(-1)).unwrap();
    writer.write_all(&[32]).unwrap();
    drop(writer);
    assert!(publish_new(&target, b"candidate", std::slice::from_ref(&source)).is_err());
    assert!(!target.exists());
    std::fs::write(&input, &original).unwrap();
    let receipt = publish_new(&target, b"candidate", &[source]).unwrap();
    assert!(receipt.readback_verified);
    assert_eq!(std::fs::read(&target).unwrap(), b"candidate");
    assert_eq!(std::fs::read(&input).unwrap(), original);
}
