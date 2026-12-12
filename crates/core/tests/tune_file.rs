use ecuworkbench_core::{
    CalibrationSession,
    tune_file::{LoadedTune, build_staged_merge, export_staged_merge_file},
};
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;

#[allow(dead_code)]
#[path = "support/synthetic_package.rs"]
mod synthetic;

const FIRMWARE: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
struct Fixture {
    xml: String,
    memory: Vec<u8>,
    flags: Vec<u8>,
    current: bool,
    duplicate_current: bool,
    clone: bool,
    raw_modifier: [u8; 2],
    firmware: [u8; 16],
    block_start: u32,
    flags_present: bool,
    split_at: Option<usize>,
    duplicate_package: bool,
}
impl Fixture {
    fn new() -> Self {
        let mut xml = synthetic::DEFINITION_XML.replace("<TuneData FileName=\"data.bin\" FirmwareID=\"00000000000000000000000000000001\"/>",
            "<TuneData FileName=\"data.bin\" FirmwareID=\"00000000000000000000000000000001\"><Section Name=\".ecu_cal\" Base=\"0\" Read=\"1\" Write=\"1\" Size=\"512\"/></TuneData>");
        let mut position = 0;
        let mut output = String::new();
        let mut memory = vec![0u8; 512];
        for (index, (body, count, axes)) in [
            (0, 8, [256, 264, 272]),
            (32, 8, [288, 296, 304]),
            (64, 12, [320, 328, 340]),
            (112, 12, [352, 360, 372]),
        ]
        .into_iter()
        .enumerate()
        {
            let start = position + xml[position..].find("<BuiltIn.Table ").unwrap();
            let end =
                start + xml[start..].find("</BuiltIn.Table>").unwrap() + "</BuiltIn.Table>".len();
            output.push_str(&xml[position..start]);
            let mut table = add_address(&xml[start..end], "Body", body);
            table = add_address(&table, "X", axes[0]);
            table = add_address(&table, "Y", axes[1]);
            if index == 2 {
                table = add_address(&table, "Z", axes[2]);
            }
            output.push_str(&table);
            position = end;
            for site in 0..count {
                put_f32(
                    &mut memory,
                    body + site * 4,
                    if index < 2 {
                        -5.0 - site as f32
                    } else {
                        0.5 + site as f32 / 32.0
                    },
                );
            }
            for (site, value) in [3000.0, 6000.0].into_iter().enumerate() {
                put_f32(&mut memory, axes[0] + site * 4, value);
            }
            for site in 0..if index < 2 { 2 } else { 3 } {
                put_f32(
                    &mut memory,
                    axes[1] + site * 4,
                    if index < 2 {
                        0.2 + site as f32 * 0.2
                    } else {
                        100000.0 + site as f32 * 100000.0
                    },
                );
            }
            if index == 2 {
                put_f32(&mut memory, axes[2], 5000.0);
                put_f32(&mut memory, axes[2] + 4, 5000.0);
            }
        }
        output.push_str(&xml[position..]);
        xml = output.replace("</EnumTable>", "<Enum ID=\"199\"><EnumItem Name=\"Reverse\" Value=\"-1\"/><EnumItem Name=\"Forward\" Value=\"1\"/></Enum></EnumTable>");
        xml = xml.replace("</Items></Device>", concat!(
            "<BuiltIn.Parameter Name=\"Test Scalar\"><Properties><Value Type=\"f32\" Unit=\"Pa\"><Address Base=\"0\" Offset=\"400\"/></Value></Properties></BuiltIn.Parameter>",
            "<BuiltIn.Parameter Name=\"Test Enum\"><Properties><Value Type=\"enum\" EnumID=\"199\"><Address Base=\"0\" Offset=\"404\"/></Value></Properties></BuiltIn.Parameter>",
            "<BuiltIn.Parameter Name=\"Fixed Point\"><Properties><Value Type=\"s32e7\"><Address Base=\"0\" Offset=\"408\"/></Value></Properties></BuiltIn.Parameter>",
            "<BuiltIn.IOResourceParameter Name=\"Hardware Assignment\"><Properties><Value><Address Base=\"0\" Offset=\"416\"/></Value></Properties></BuiltIn.IOResourceParameter>",
            "<BuiltIn.CalibrationParameter Name=\"Factory Value\"><Properties><Value Type=\"f32\"><Address Base=\"0\" Offset=\"480\"/></Value></Properties></BuiltIn.CalibrationParameter>",
            "</Items></Device>"));
        put_f32(&mut memory, 400, 101300.0);
        memory[404..408].copy_from_slice(&u32::MAX.to_be_bytes());
        let mut flags = vec![0; 512];
        flags[60 / 4] = 4;
        Self {
            xml,
            memory,
            flags,
            current: true,
            duplicate_current: false,
            clone: true,
            raw_modifier: [0, 0],
            firmware: FIRMWARE,
            block_start: 0,
            flags_present: true,
            split_at: None,
            duplicate_package: false,
        }
    }
    fn archive(&self) -> Vec<u8> {
        let definition = synthetic::package_from_xml(&self.xml);
        let mut branches = Vec::new();
        if self.clone {
            branches.push(branch(record(0x02000041, [0, 20], b"unused signed clone")));
        }
        if self.current {
            let mut pieces = vec![
                record(0x02010009, [0, 0], &[0, 0, 0x69, 0]),
                record(0x02010044, [0, 0], &self.firmware),
            ];
            for (index, (start, end)) in self.ranges().into_iter().enumerate() {
                pieces.push(block(
                    &self.memory[start..end],
                    self.block_start + start as u32,
                    [12 + index as u8, 0],
                    self.raw_modifier,
                ));
            }
            let data = children(&pieces);
            let current = branch(record(0x02000007, [0, 0], &data));
            if self.duplicate_current {
                branches.push(current.clone());
            }
            branches.push(current);
        }
        let calibration = record(0x0100000d, [0, 0], &children(&branches));
        let mut package_parts = vec![calibration, record(0x00010007, [0, 0], &definition[12..])];
        if self.flags_present {
            let mut pieces = vec![
                record(0x02010009, [0, 0], &[0, 0, 0x7d, 0]),
                record(0x02010044, [0, 0], &[0; 16]),
            ];
            for (start, end) in self.ranges() {
                let mut flags = vec![0; end - start];
                flags[..(end - start) / 4].copy_from_slice(&self.flags[start / 4..end / 4]);
                pieces.push(block(&flags, start as u32, [0, 0], [0, 0]));
            }
            let flags = record(0x02000007, [0, 0], &children(&pieces));
            let name = record(
                0x0100000a,
                [0, 0],
                &children(&[
                    record(0x00010000, [0, 0], b"name"),
                    record(0x00010000, [0, 0], b"cal_flags.bin"),
                ]),
            );
            let file = record(
                0x01000003,
                [0, 0],
                &children(&[
                    record(0x01000009, [0, 0], &children(&[name])),
                    record(0x00010007, [0, 0], &flags),
                ]),
            );
            let directory = record(0x01000004, [0, 0], &children(&[file]));
            package_parts.push(record(0x00010007, [0, 0], &xz(&directory)));
        }
        let package = record(0x0100000e, [0, 0], &children(&package_parts));
        let payload = record(
            0x01000014,
            [0, 0],
            &if self.duplicate_package {
                children(&[package.clone(), package])
            } else {
                package
            },
        );
        let mut compressed = ZlibEncoder::new(Vec::new(), Compression::default());
        compressed.write_all(&payload).unwrap();
        let compressed = compressed.finish().unwrap();
        let mut archive = b"\xff\xff\0\0Mo\0\x1e\x01\0\0\x14".to_vec();
        archive.extend_from_slice(&((compressed.len() + 4) as u32).to_be_bytes());
        archive.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        archive.extend_from_slice(&compressed);
        archive
    }
    fn ranges(&self) -> Vec<(usize, usize)> {
        self.split_at
            .map(|split| vec![(0, split), (split, self.memory.len())])
            .unwrap_or_else(|| vec![(0, self.memory.len())])
    }
}
fn add_address(xml: &str, section: &str, offset: usize) -> String {
    let section = xml.find(&format!("<{section}")).unwrap();
    let start = section + xml[section..].find("<Value ").unwrap();
    let end = start + xml[start..].find("/>").unwrap();
    format!(
        "{}><Address Base=\"0\" Offset=\"{offset}\"/></Value>{}",
        &xml[..end],
        &xml[end + 2..]
    )
}
fn put_f32(data: &mut [u8], offset: usize, value: f32) {
    data[offset..offset + 4].copy_from_slice(&value.to_bits().to_be_bytes());
}
fn record(kind: u32, modifier: [u8; 2], data: &[u8]) -> Vec<u8> {
    let mut out = b"Mo".to_vec();
    out.extend_from_slice(&modifier);
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}
fn children(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for record in records {
        out.extend_from_slice(record);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    out
}
fn branch(data: Vec<u8>) -> Vec<u8> {
    record(
        0x0100000c,
        [0, 0],
        &record(0x01000000, [0, 0], &record(0x01000007, [0, 0], &data)),
    )
}
fn block(data: &[u8], start: u32, modifier: [u8; 2], raw_modifier: [u8; 2]) -> Vec<u8> {
    let mut metadata = vec![0u8; 68];
    metadata[..4].copy_from_slice(&start.to_be_bytes());
    record(
        0x0200000a,
        modifier,
        &children(&[
            record(0x0201000a, [0, 0], &metadata),
            record(0x00010007, raw_modifier, data),
        ]),
    )
}
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 0 { 0 } else { 0xedb8_8320 };
        }
    }
    !crc
}
fn vli(mut value: usize, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        out.push(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}
fn xz(layer: &[u8]) -> Vec<u8> {
    let mut out = b"\xfd7zXZ\0".to_vec();
    let flags = [0, 1];
    out.extend_from_slice(&flags);
    out.extend_from_slice(&crc32(&flags).to_le_bytes());
    let header = [2, 0, 0x21, 1, 0, 0, 0, 0];
    out.extend_from_slice(&header);
    out.extend_from_slice(&crc32(&header).to_le_bytes());
    let start = out.len();
    for (index, chunk) in layer.chunks(65536).enumerate() {
        out.push(if index == 0 { 1 } else { 2 });
        out.extend_from_slice(&((chunk.len() - 1) as u16).to_be_bytes());
        out.extend_from_slice(chunk);
    }
    out.push(0);
    let compressed = out.len() - start;
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out.extend_from_slice(&crc32(layer).to_le_bytes());
    let mut index = vec![0, 1];
    vli(12 + compressed + 4, &mut index);
    vli(layer.len(), &mut index);
    while !index.len().is_multiple_of(4) {
        index.push(0);
    }
    index.extend_from_slice(&crc32(&index).to_le_bytes());
    let mut footer = ((index.len() / 4 - 1) as u32).to_le_bytes().to_vec();
    footer.extend_from_slice(&flags);
    out.extend_from_slice(&index);
    out.extend_from_slice(&crc32(&footer).to_le_bytes());
    out.extend_from_slice(&footer);
    out.extend_from_slice(b"YZ");
    out
}

#[test]
fn cfg_bytes_and_file_backed_provenance_keep_the_existing_workflow() {
    let loaded = LoadedTune::from_bytes(synthetic::CONFIGURATION, "native.m1cfg").unwrap();
    assert!(loaded.package_units.is_none() && loaded.archive_source.is_none());
    assert_eq!(
        CalibrationSession::new(loaded.document)
            .build_export()
            .unwrap(),
        synthetic::CONFIGURATION
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("original.m1cfg");
    std::fs::write(&path, synthetic::CONFIGURATION).unwrap();
    let loaded = LoadedTune::load_file(&path).unwrap();
    assert_eq!(
        loaded.document.source_path(),
        Some(std::fs::canonicalize(&path).unwrap().as_path())
    );
    assert!(
        CalibrationSession::new(loaded.document)
            .export_file(&path)
            .is_err()
    );
}

#[test]
fn archive_imports_current_values_axes_signed_enum_and_flags_with_explicit_omissions() {
    let fixture = Fixture::new();
    let bytes = fixture.archive();
    let loaded = LoadedTune::from_bytes(&bytes, "Synthetic.m1pkg.archive").unwrap();
    let info = loaded.archive_source.as_ref().unwrap();
    assert_eq!(info.imported_items, 6);
    assert_eq!(info.omitted_items, 3);
    assert_eq!(info.omissions.len(), 3);
    assert_eq!(info.warnings.len(), 2);
    assert_eq!(loaded.document.source_name(), "Synthetic-imported.m1cfg");
    assert!(loaded.document.source_path().is_none());
    let timing = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Ignition.Timing.Main")
        .unwrap();
    assert_eq!(timing.cells().len(), 8);
    assert_eq!(timing.cells()[0].original_text(), "-5");
    assert_eq!(timing.cells()[7].original_text(), "-12");
    assert_eq!(timing.cells()[7].coordinates(), [1, 1, 1]);
    assert_eq!(timing.cells()[7].state(), Some("4"));
    assert!(!timing.cells()[7].is_editable());
    assert_eq!(timing.axes()[0].cells()[1].original_text(), "6000");
    assert_eq!(timing.axes()[2].cells()[1].original_text(), "1");
    assert_eq!(
        loaded
            .document
            .items()
            .iter()
            .find(|i| i.name() == "Test Enum")
            .unwrap()
            .cells()[0]
            .original_text(),
        "Reverse"
    );
    assert_eq!(
        loaded
            .document
            .items()
            .iter()
            .find(|i| i.name() == "Test Scalar")
            .unwrap()
            .cells()[0]
            .original_text(),
        "101300"
    );
    assert_eq!(fixture.archive(), bytes);
    loaded
        .package_units
        .as_ref()
        .unwrap()
        .bind(&loaded.document)
        .unwrap();
}

#[test]
fn derived_merge_cfg_edits_export_and_undo_without_changing_archive_or_protected_flags() {
    let bytes = Fixture::new().archive();
    let loaded = LoadedTune::from_bytes(&bytes, "Synthetic.m1pkg-archive").unwrap();
    let timing = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Ignition.Timing.Main")
        .unwrap();
    let id = timing.cells()[0].id().to_owned();
    let protected = timing.cells()[7].id().to_owned();
    let mut session = CalibrationSession::new(loaded.document);
    let before = session.build_export().unwrap();
    assert!(session.stage(&protected, "-10").is_err());
    assert!(session.stage(&id, "-15.5").unwrap());
    let exported = session.build_export().unwrap();
    let original = std::str::from_utf8(&before).unwrap();
    let table_start = original
        .find("<Table Name=\"Ignition.Timing.Main\">")
        .unwrap();
    let body_start = table_start + original[table_start..].find("<Body>").unwrap();
    let value_start = body_start
        + original[body_start..]
            .find("<Cell Site=\"0,0,0\">-5</Cell>")
            .unwrap()
        + "<Cell Site=\"0,0,0\">".len();
    let expected = [
        &original.as_bytes()[..value_start],
        b"-15.5",
        &original.as_bytes()[value_start + 2..],
    ]
    .concat();
    assert_eq!(exported, expected);
    assert_eq!(session.changes().len(), 1);
    assert!(session.undo());
    assert_eq!(session.build_export().unwrap(), before);
    assert!(LoadedTune::from_bytes(&bytes, "again.m1pkg-archive").is_ok());
}

#[test]
fn known_unsupported_nonfinite_table_is_omitted_whole_with_a_reason() {
    let mut fixture = Fixture::new();
    put_f32(&mut fixture.memory, 0, f32::NEG_INFINITY);
    let loaded = LoadedTune::from_bytes(&fixture.archive(), "sentinel.m1pkg-archive").unwrap();
    let source = loaded.archive_source.unwrap();
    assert_eq!(source.imported_items, 5);
    assert_eq!(source.omitted_items, 4);
    assert!(
        source.omissions.iter().any(
            |o| o.name == "Alternative Fuel.Ignition Timing" && o.reason.contains("Non-finite")
        )
    );
    assert!(
        !loaded
            .document
            .items()
            .iter()
            .any(|i| i.name() == "Alternative Fuel.Ignition Timing")
    );
}

#[test]
fn missing_or_ambiguous_current_data_never_falls_back_to_the_signed_clone() {
    let mut fixture = Fixture::new();
    fixture.current = false;
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "clone-only.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("current calibration")
    );
    fixture.current = true;
    fixture.duplicate_current = true;
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "ambiguous.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("current calibration")
    );
}

#[test]
fn firmware_missing_flags_and_block_range_contradictions_reject_atomically() {
    let mut fixture = Fixture::new();
    fixture.firmware[15] = 2;
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "wrong.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("firmware")
    );
    fixture.firmware = FIRMWARE;
    fixture.flags_present = false;
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "no-flags.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("cal_flags")
    );
    fixture.flags_present = true;
    fixture.block_start = 4;
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "range.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("address blocks")
    );
}

#[test]
fn plain_record_compression_modifiers_are_rejected_instead_of_reading_raw_bytes() {
    let mut fixture = Fixture::new();
    fixture.raw_modifier = [0, 31];
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "unsupported.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("modifiers")
    );
}

#[test]
fn readonly_section_and_malformed_known_item_are_fatal_not_named_omissions() {
    let mut fixture = Fixture::new();
    fixture.xml = fixture.xml.replace("Write=\"1\"", "Write=\"0\"");
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "readonly.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("writable")
    );
    fixture = Fixture::new();
    fixture.xml = fixture.xml.replace("Offset=\"400\"", "Offset=\"4096\"");
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "bad-address.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("unavailable")
    );
    fixture = Fixture::new();
    fixture.xml = fixture.xml.replace("MaxSites=\"2\"", "MaxSites=\"0\"");
    assert!(LoadedTune::from_bytes(&fixture.archive(), "bad-capacity.m1pkg-archive").is_err());
}

#[test]
fn flags_use_the_matching_block_local_word_index_including_scalar_protection() {
    let mut fixture = Fixture::new();
    fixture.split_at = Some(32);
    fixture.flags[400 / 4] = 4;
    let loaded = LoadedTune::from_bytes(&fixture.archive(), "split.m1pkg-archive").unwrap();
    let timing = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Ignition.Timing.Main")
        .unwrap();
    assert_eq!(timing.cells()[7].state(), Some("4"));
    let scalar = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Test Scalar")
        .unwrap();
    assert_eq!(scalar.cells()[0].state(), Some("4"));
    assert!(!scalar.cells()[0].is_editable());
}

#[test]
fn overlapping_storage_and_undefined_known_enum_are_fatal_even_when_other_items_are_valid() {
    let mut fixture = Fixture::new();
    fixture.xml = fixture.xml.replace("Offset=\"400\"", "Offset=\"404\"");
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "alias.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("overlapping")
    );
    fixture = Fixture::new();
    fixture.memory[404..408].copy_from_slice(&2u32.to_be_bytes());
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "enum.m1pkg-archive")
            .unwrap_err()
            .to_string()
            .contains("enum value is undefined")
    );
}

#[test]
fn multiple_complete_sibling_packages_are_rejected_instead_of_selecting_the_last() {
    let mut fixture = Fixture::new();
    fixture.duplicate_package = true;
    assert!(
        LoadedTune::from_bytes(&fixture.archive(), "ambiguous-packages.m1pkg-archive").is_err()
    );
}

#[test]
fn duplicate_enum_labels_for_different_values_reject_instead_of_losing_scalar_identity() {
    let mut fixture = Fixture::new();
    fixture.xml = fixture.xml.replace(
        "<EnumItem Name=\"Forward\" Value=\"1\"/>",
        "<EnumItem Name=\"Reverse\" Value=\"1\"/>",
    );
    fixture.memory[404..408].copy_from_slice(&1u32.to_be_bytes());
    assert!(LoadedTune::from_bytes(&fixture.archive(), "ambiguous-label.m1pkg-archive").is_err());
}

const ONE_SCALAR_MERGE: &[u8] = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Configuration><Group Name=\"\">\n<Parameter Name=\"Test Scalar\"><Cell Type=\"f32\" Unit=\"Pa\">101400</Cell></Parameter>\n</Group></Configuration>\n";

#[test]
fn staged_archive_merge_contains_only_the_explicit_scalar_and_tracks_undo_noop() {
    let loaded = LoadedTune::from_bytes(&Fixture::new().archive(), "merge.m1pkg-archive").unwrap();
    let scalar = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Test Scalar")
        .unwrap()
        .cells()[0]
        .id()
        .to_owned();
    let mut session = CalibrationSession::new(loaded.document);
    let original = session.build_export().unwrap();
    assert!(
        build_staged_merge(&session)
            .unwrap_err()
            .to_string()
            .contains("at least one edit")
    );
    assert!(session.stage(&scalar, "101400").unwrap());
    let revision = session.revision();
    assert_eq!(build_staged_merge(&session).unwrap(), ONE_SCALAR_MERGE);
    assert_eq!(session.revision(), revision);
    assert_eq!(session.changes().len(), 1);
    assert!(session.undo());
    assert!(build_staged_merge(&session).is_err());
    assert_eq!(session.build_export().unwrap(), original);
    assert!(session.redo());
    assert_eq!(build_staged_merge(&session).unwrap(), ONE_SCALAR_MERGE);
}

#[test]
fn staged_archive_merge_keeps_complete_edited_tables_and_excludes_unedited_items() {
    let loaded = LoadedTune::from_bytes(&Fixture::new().archive(), "merge.m1pkg-archive").unwrap();
    let timing = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Ignition.Timing.Main")
        .unwrap();
    let first = timing.cells()[0].id().to_owned();
    let plane_b = timing.cells()[4].id().to_owned();
    let scalar = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Test Scalar")
        .unwrap()
        .cells()[0]
        .id()
        .to_owned();
    let mut session = CalibrationSession::new(loaded.document);
    session.stage(&scalar, "101400").unwrap();
    session.stage(&plane_b, "-16.5").unwrap();
    session.stage(&first, "-15.5").unwrap();
    let expected = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Configuration><Group Name=\"\">\n",
        "<Table Name=\"Ignition.Timing.Main\">",
        "<X><Cells Type=\"f32\" Unit=\"deg/s\"><Cell Site=\"0,0,0\">3000</Cell><Cell Site=\"1,0,0\">6000</Cell></Cells></X>",
        "<Y><Cells Type=\"f32\" Unit=\"ratio\"><Cell Site=\"0,0,0\">0.2</Cell><Cell Site=\"0,1,0\">0.4</Cell></Cells></Y>",
        "<Z><Cells Type=\"enum\" Unit=\"\"><Cell Site=\"0,0,0\">0</Cell><Cell Site=\"0,0,1\">1</Cell></Cells></Z>",
        "<Body><Cells Type=\"f32\" Unit=\"deg\">",
        "<Cell Site=\"0,0,0\">-15.5</Cell><Cell Site=\"1,0,0\">-6</Cell><Cell Site=\"0,1,0\">-7</Cell><Cell Site=\"1,1,0\">-8</Cell>",
        "<Cell Site=\"0,0,1\">-16.5</Cell><Cell Site=\"1,0,1\">-10</Cell><Cell Site=\"0,1,1\">-11</Cell><Cell Site=\"1,1,1\" State=\"4\">-12</Cell>",
        "</Cells></Body></Table>\n",
        "<Parameter Name=\"Test Scalar\"><Cell Type=\"f32\" Unit=\"Pa\">101400</Cell></Parameter>\n</Group></Configuration>\n"
    ).as_bytes();
    assert_eq!(build_staged_merge(&session).unwrap(), expected);
    assert_eq!(session.changes().len(), 3);
    assert!(
        std::str::from_utf8(&session.build_export().unwrap())
            .unwrap()
            .contains("State=\"4\"")
    );
}

#[test]
fn staged_merge_escapes_native_item_names_and_units_without_changing_the_staged_value() {
    let mut fixture = Fixture::new();
    fixture.xml = fixture.xml.replace(
        "<BuiltIn.Parameter Name=\"Test Scalar\"><Properties><Value Type=\"f32\" Unit=\"Pa\">",
        "<BuiltIn.Parameter Name=\"A &amp; B &lt;x&gt; &quot;q&quot; &apos;p&apos;\"><Properties><Value Type=\"f32\" Unit=\"u&amp;&lt;&quot;&apos;\">",
    );
    let loaded = LoadedTune::from_bytes(&fixture.archive(), "escaped.m1pkg-archive").unwrap();
    let id = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "A & B <x> \"q\" 'p'")
        .unwrap()
        .cells()[0]
        .id()
        .to_owned();
    let mut session = CalibrationSession::new(loaded.document);
    session.stage(&id, "2").unwrap();
    let expected = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Configuration><Group Name=\"\">\n<Parameter Name=\"A &amp; B &lt;x&gt; &quot;q&quot; &apos;p&apos;\"><Cell Type=\"f32\" Unit=\"u&amp;&lt;&quot;&apos;\">2</Cell></Parameter>\n</Group></Configuration>\n";
    assert_eq!(build_staged_merge(&session).unwrap(), expected);
}

#[test]
fn staged_merge_uses_verified_exclusive_publication_and_reports_original_change_count() {
    let loaded = LoadedTune::from_bytes(&Fixture::new().archive(), "merge.m1pkg-archive").unwrap();
    let id = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Test Scalar")
        .unwrap()
        .cells()[0]
        .id()
        .to_owned();
    let table_id = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Ignition.Timing.Main")
        .unwrap()
        .cells()[0]
        .id()
        .to_owned();
    let mut session = CalibrationSession::new(loaded.document);
    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let path = directory.path().join("new-merge.m1cfg");
    assert!(export_staged_merge_file(&session, &path).is_err());
    assert!(!path.exists());
    session.stage(&id, "101400").unwrap();
    session.stage(&table_id, "-15.5").unwrap();
    let expected = build_staged_merge(&session).unwrap();
    let parsed = roxmltree::Document::parse(std::str::from_utf8(&expected).unwrap()).unwrap();
    assert_eq!(
        parsed
            .descendants()
            .filter(|node| node.has_tag_name("Cell"))
            .count(),
        15
    );
    let receipt = export_staged_merge_file(&session, &path).unwrap();
    assert!(receipt.readback_verified);
    assert_eq!(receipt.change_count, 2);
    assert_eq!(receipt.byte_count, expected.len() as u64);
    assert_eq!(std::fs::read(&path).unwrap(), expected);
    assert_eq!(session.changes().len(), 2);
    assert!(export_staged_merge_file(&session, &path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), expected);
}

#[test]
fn staged_merge_adapter_refuses_file_backed_cfg_without_changing_legacy_full_export() {
    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let source = directory.path().join("original.m1cfg");
    std::fs::write(&source, synthetic::CONFIGURATION).unwrap();
    let loaded = LoadedTune::load_file(&source).unwrap();
    let id = loaded
        .document
        .items()
        .iter()
        .find(|i| i.name() == "Other.Angle")
        .unwrap()
        .cells()[0]
        .id()
        .to_owned();
    let mut session = CalibrationSession::new(loaded.document);
    session.stage(&id, "-10").unwrap();
    let expected = std::str::from_utf8(synthetic::CONFIGURATION)
        .unwrap()
        .replacen(">-12.5<", ">-10<", 1)
        .into_bytes();
    assert_eq!(session.build_export().unwrap(), expected);
    assert!(
        build_staged_merge(&session)
            .unwrap_err()
            .to_string()
            .contains("ordinary configuration exporter")
    );
    let rejected = directory.path().join("rejected.m1cfg");
    assert!(export_staged_merge_file(&session, &rejected).is_err());
    assert!(!rejected.exists());
    let full = directory.path().join("ordinary-new.m1cfg");
    let receipt = session.export_file(&full).unwrap();
    assert!(receipt.readback_verified);
    assert_eq!(receipt.change_count, 1);
    assert_eq!(std::fs::read(full).unwrap(), expected);
    assert_eq!(std::fs::read(source).unwrap(), synthetic::CONFIGURATION);
}

#[test]
fn archive_file_provenance_is_explicit_and_propagates_to_bound_units() {
    let bytes = Fixture::new().archive();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("SYNTHETIC-current.m1pkg-archive");
    std::fs::write(&path, &bytes).unwrap();
    let from_bytes = LoadedTune::from_bytes(&bytes, path.to_string_lossy()).unwrap();
    assert!(
        from_bytes
            .archive_source
            .as_ref()
            .unwrap()
            .source_path
            .is_none()
    );
    assert!(
        from_bytes
            .package_units
            .as_ref()
            .unwrap()
            .source_path()
            .is_none()
    );
    let loaded = LoadedTune::load_file(&path).unwrap();
    let canonical = ecuworkbench_core::offline_file::SourceFile::open(&path, 64 * 1024 * 1024)
        .unwrap()
        .path;
    assert_eq!(
        loaded
            .archive_source
            .as_ref()
            .unwrap()
            .source_path
            .as_deref(),
        Some(canonical.as_path())
    );
    let units = loaded.package_units.as_ref().unwrap();
    assert_eq!(units.source_path(), Some(canonical.as_path()));
    assert_eq!(
        units.bind(&loaded.document).unwrap().source_path(),
        Some(canonical.as_path())
    );
    assert!(
        loaded.document.source_path().is_none(),
        "The derived calibration is not an original CFG file"
    );
    assert_eq!(
        loaded.archive_source.as_ref().unwrap().sha256,
        from_bytes.archive_source.as_ref().unwrap().sha256
    );
    assert_eq!(
        loaded.document.source_hash(),
        from_bytes.document.source_hash()
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn relative_archive_input_retains_absolute_verified_provenance() {
    let cwd = std::env::current_dir().unwrap();
    let dir = tempfile::tempdir_in(&cwd).unwrap();
    let path = dir.path().join("SYNTHETIC-relative.m1pkg-archive");
    let bytes = Fixture::new().archive();
    std::fs::write(&path, &bytes).unwrap();
    let relative = path.strip_prefix(&cwd).unwrap();
    assert!(!relative.is_absolute());
    let loaded = LoadedTune::load_file(relative).unwrap();
    assert!(
        loaded
            .archive_source
            .as_ref()
            .unwrap()
            .source_path
            .as_ref()
            .unwrap()
            .is_absolute()
    );
    assert_eq!(
        loaded.archive_source.as_ref().unwrap().sha256,
        ecuworkbench_core::offline_file::hash(&bytes)
    );
}

// A tune opened from a package archive exports a merge file holding only the
// changed tables, and refuses an export with nothing changed.
#[test]
fn archive_tunes_export_the_existing_changed_table_merge() {
    use ecuworkbench_core::ecu::{
        AdapterRegistry, EcuErrorKind, SourceBytes, TableDraft, motec_m1,
    };
    use std::collections::BTreeMap;
    let archive = Fixture::new().archive();
    let document = AdapterRegistry::builtin()
        .find(motec_m1::ID)
        .unwrap()
        .open(&[SourceBytes {
            key: "tune",
            file_name: "SYNTHETIC.m1pkg-archive",
            bytes: &archive,
        }])
        .expect("synthetic archive opens");
    assert_eq!(
        document.export("m1cfg", &[]).unwrap_err().kind,
        EcuErrorKind::Invalid
    );

    let tables = document.tables();
    assert!(!tables.is_empty());
    let Some(summary) = tables.iter().find(|table| table.edit.is_editable()) else {
        panic!("the synthetic archive has an editable table");
    };
    let table = document.table(&summary.id).unwrap();
    let target = table.cells.iter().find(|cell| cell.editable).unwrap();
    let other = table
        .cells
        .iter()
        .find(|cell| cell.text != target.text)
        .expect("the table has two different values");
    let output = document
        .export(
            "m1cfg",
            &[TableDraft {
                table: summary.id.clone(),
                changes: BTreeMap::from([(target.site, other.text.clone())]),
            }],
        )
        .unwrap();
    assert_eq!(output.changed_cells, 1);

    let direct = LoadedTune::from_bytes(&archive, "SYNTHETIC.m1pkg-archive").unwrap();
    let profile = direct
        .package_units
        .as_ref()
        .unwrap()
        .bind(&direct.document)
        .unwrap();
    let item = direct
        .document
        .items()
        .iter()
        .find(|item| item.id() == summary.id.as_str())
        .unwrap();
    let cell = item
        .cells()
        .iter()
        .find(|cell| cell.coordinates().map(u64::from) == target.site)
        .unwrap();
    let stored = profile.native_input(cell, &other.text).unwrap();
    let mut session = CalibrationSession::new(direct.document.clone());
    assert!(session.stage(cell.id(), &stored).unwrap());
    assert_eq!(output.bytes, build_staged_merge(&session).unwrap());
}
