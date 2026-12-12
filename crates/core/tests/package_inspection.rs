use ecuworkbench_core::package_inspection::{PackageInspection, compare_packages};

// Parameter tests below use only synthetic declarations and arbitrary bytes.

fn record(kind: u32, data: &[u8]) -> Vec<u8> {
    let mut b = b"Mo\0\0".to_vec();
    b.extend(kind.to_be_bytes());
    b.extend((data.len() as u32).to_be_bytes());
    b.extend(data);
    b
}
fn sequence(children: Vec<Vec<u8>>) -> Vec<u8> {
    let mut bytes = Vec::new();
    let n = children.len();
    for (i, child) in children.into_iter().enumerate() {
        bytes.extend(child);
        if i + 1 < n {
            while bytes.len() % 4 != 0 {
                bytes.push(0);
            }
        }
    }
    bytes
}
fn memory(data: &[u8], kind: u32, start: u32) -> Vec<u8> {
    let mut descriptor = vec![0; 68];
    descriptor[..4].copy_from_slice(&start.to_be_bytes());
    record(
        kind,
        &sequence(vec![
            record(0x02010009, &[0, 0, 0x69, 0]),
            record(
                0x0200000a,
                &sequence(vec![
                    record(0x0201000a, &descriptor),
                    record(0x00010007, data),
                ]),
            ),
        ]),
    )
}
fn fixture(
    body: u32,
    axis: u32,
    flag: u8,
    unmapped: u8,
    opaque: &str,
    saved: Option<u32>,
    duplicate: bool,
) -> Vec<u8> {
    let mut data = vec![0; 64];
    for (i, bits) in [
        body, 0x40000000, 0x40400000, 0x40800000, 0x40a00000, 0x40c00000, 0x40e00000, 0x41000000,
        axis, 0x44fa0000, 0x47c35000, 0x48435000,
    ]
    .into_iter()
    .enumerate()
    {
        data[4 * i..4 * i + 4].copy_from_slice(&bits.to_be_bytes());
    }
    data[63] = unmapped;
    let mut flags = vec![0; 64];
    flags[7] = flag;
    let properties = record(
        0x01000009,
        &record(
            0x0100000a,
            &sequence(vec![
                record(0x00010000, b"name"),
                record(0x00010000, b"cal_flags.bin"),
            ]),
        ),
    );
    let flags = record(
        0x01000004,
        &record(
            0x01000003,
            &sequence(vec![
                properties,
                record(0x00010007, &memory(&flags, 0x02000007, 0)),
            ]),
        ),
    );
    let xml=br#"<TuneConfig FileVersion="104"><Project Name="Synthetic package"/><EnumTable><Enum ID="1"><EnumItem Name="A" Value="0"/><EnumItem Name="B" Value="1"/></Enum></EnumTable><Device><TuneData><Section Name=".ecu_cal" Base="0" Size="64"/></TuneData><Items><BuiltIn.GroupCompound Name="Engine"><Items><BuiltIn.Table Name="Main"><Properties><Body><Value Type="f32" Unit="ratio"><Address Base="0" Offset="0"/></Value></Body><X MaxSites="2"><Value Type="f32" Unit="deg/s"><Address Base="0" Offset="32"/></Value></X><Y MaxSites="2"><Value Type="f32" Unit="Pa"><Address Base="0" Offset="40"/></Value></Y><Z MaxSites="2"><Value Type="enum" EnumID="1"/></Z></Properties></BuiltIn.Table></Items></BuiltIn.GroupCompound></Items></Device></TuneConfig>"#;
    let mut children = vec![
        record(0x0201002c, xml),
        record(0x0201002d, b"BYTE_ORDER MSB_FIRST\n"),
        memory(&data, 0x02000041, 0),
    ];
    if let Some(word) = saved {
        let mut d = data.clone();
        d[..4].copy_from_slice(&word.to_be_bytes());
        children.push(memory(&d, 0x02000007, 0));
        if duplicate {
            children.push(memory(&d, 0x02000007, 0));
        }
    }
    children.extend([flags, record(0x04040004, opaque.as_bytes())]);
    record(0x01000014, &sequence(children))
}

fn root_children(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut children = Vec::new();
    let mut offset = 12;
    while offset < bytes.len() {
        let size = u32::from_be_bytes(bytes[offset + 8..offset + 12].try_into().unwrap()) as usize;
        let end = offset + 12 + size;
        children.push(bytes[offset..end].to_vec());
        offset = if end == bytes.len() {
            end
        } else {
            (end + 3) & !3
        };
    }
    children
}
fn with_schema(bytes: &[u8], edit: impl FnOnce(&str) -> String) -> Vec<u8> {
    let mut children = root_children(bytes);
    let xml = std::str::from_utf8(&children[0][12..]).unwrap();
    children[0] = record(0x0201002c, edit(xml).as_bytes());
    record(0x01000014, &sequence(children))
}

// Catch local declaration hashes omitting a referenced global enum's complete definition.
#[test]
fn referenced_enum_definitions_mark_only_affected_table_declarations() {
    let raw = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    let raw = with_schema(&raw, |xml| {
        xml.replace(
            "<Enum ID=\"1\">",
            "<Enum ID=\"1\" Name=\"Switch\" Default=\"A\" Code=\"original\">",
        )
        .replace(
            "Name=\"A\" Value=\"0\"",
            "Name=\"A\" Value=\"0\" Code=\"first\"",
        )
        .replace(
            "</EnumTable>",
            "<Enum ID=\"2\" Name=\"Unrelated\"><EnumItem Name=\"C\" Value=\"0\"/></Enum></EnumTable>",
        )
    });
    let before = PackageInspection::from_bytes(&raw, "before").unwrap();
    for (original, replacement) in [
        (
            "Name=\"A\" Value=\"0\"",
            "Name=\"Changed label\" Value=\"0\"",
        ),
        ("Name=\"A\" Value=\"0\"", "Name=\"A\" Value=\"2\""),
        ("Name=\"Switch\"", "Name=\"Changed enum name\""),
        ("Default=\"A\"", "Default=\"B\""),
        ("Code=\"original\"", "Code=\"changed\""),
        ("Code=\"first\"", "Code=\"changed item metadata\""),
    ] {
        let changed = with_schema(&raw, |xml| xml.replace(original, replacement));
        let after = PackageInspection::from_bytes(&changed, "after").unwrap();
        let delta = compare_packages(&before, &after).unwrap();
        assert!(delta.schema_changed);
        assert_eq!(
            delta.summary.table_declarations, 1,
            "Referenced enum change {original} -> {replacement} must identify its affected table"
        );
        assert_eq!(delta.table_metadata_changes, ["Engine.Main"]);
        assert_ne!(
            before.tables[0].axes[2].declaration_sha256,
            after.tables[0].axes[2].declaration_sha256
        );
        assert_eq!(delta.summary.body_words, 0);
        assert_eq!(delta.summary.axis_words, 0);
        assert!(delta.table_changes.is_empty());
    }
    let unrelated = with_schema(&raw, |xml| {
        xml.replace("Name=\"Unrelated\"", "Name=\"Changed unrelated enum\"")
    });
    let after = PackageInspection::from_bytes(&unrelated, "unrelated").unwrap();
    let delta = compare_packages(&before, &after).unwrap();
    assert!(delta.schema_changed);
    assert_eq!(delta.summary.table_declarations, 0);
    assert!(delta.table_metadata_changes.is_empty());
}

// Catch per-kind ordinal paths hiding sibling order while avoiding parent duplicates for ordinary payload edits.
#[test]
fn sibling_order_changes_are_structural_without_recounting_payload_changes() {
    let raw = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    let before = PackageInspection::from_bytes(&raw, "before").unwrap();
    let mut reordered = root_children(&raw);
    reordered.swap(0, 1);
    let root_reordered = record(0x01000014, &sequence(reordered));
    let mut nested = root_children(&raw);
    let mut section = root_children(&nested[2]);
    let mut memory = root_children(&section[1]);
    memory.swap(0, 1);
    section[1] = record(0x0200000a, &sequence(memory));
    nested[2] = record(0x02000041, &sequence(section));
    let nested_reordered = record(0x01000014, &sequence(nested));
    for (changed, parent) in [
        (root_reordered, "root"),
        (nested_reordered, "root/2000041[0]/200000a[0]"),
    ] {
        let after = PackageInspection::from_bytes(&changed, "after").unwrap();
        let delta = compare_packages(&before, &after).unwrap();
        assert!(!delta.file_equal);
        assert!(!delta.schema_changed);
        assert_eq!(
            delta.summary.structural_records, 1,
            "Child order at {parent}"
        );
        assert_eq!(delta.record_changes.len(), 1);
        assert_eq!(delta.record_changes[0].path, parent);
        assert_eq!(delta.summary.table_declarations, 0);
        assert!(delta.table_changes.is_empty());
        assert!(delta.byte_changes.is_empty());
    }
    let payload_changed = PackageInspection::from_bytes(
        &fixture(0x3f900000, 0x447a0000, 0, 0, "changed", None, false),
        "payload changed",
    )
    .unwrap();
    let delta = compare_packages(&before, &payload_changed).unwrap();
    assert_eq!(delta.summary.body_words, 1);
    assert_eq!(delta.summary.opaque_records, 1);
    assert_eq!(delta.summary.structural_records, 0);
}

// Catch omitted schema tables, incorrect BE decoding, inferred runtime shape and conflated flag images.
#[test]
fn reads_declared_capacity_bits_and_separate_flags() {
    let bytes = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    let result = PackageInspection::from_bytes(&bytes, "synthetic");
    assert!(
        result.is_ok(),
        "Complete synthetic package must be read: {:?}",
        result.err()
    );
    let m = result.unwrap();
    assert_eq!(m.tables.len(), 1);
    assert_eq!(m.tables[0].name, "Engine.Main");
    assert_eq!(m.tables[0].capacity, [2, 2, 2]);
    assert_eq!(m.tables[0].body.words[0], 0x3f800000);
    assert!(m.tables[0].active_shape.is_none());
    assert_eq!(m.tables[0].axes[2].enum_items[1], ("B".into(), "1".into()));
    assert_eq!(m.calibration[0].bytes.len(), 64);
    assert_eq!(m.flags[0].bytes.len(), 64);
}

// Catch selecting the retained wrapped bytes rather than the sole current saved image, or accepting an ambiguous second saved image.
#[test]
fn selects_saved_image_and_rejects_ambiguous_alternatives() {
    let m = PackageInspection::from_bytes(
        &fixture(
            0x3f800000,
            0x447a0000,
            0,
            0,
            "keep",
            Some(0x3f900000),
            false,
        ),
        "overlay",
    )
    .unwrap();
    assert_eq!(m.tables[0].body.words[0], 0x3f900000);
    assert_eq!(m.shadowed.len(), 1);
    assert_eq!(&m.shadowed[0].bytes[..4], &0x3f800000u32.to_be_bytes());
    assert!(
        PackageInspection::from_bytes(
            &fixture(0x3f800000, 0x447a0000, 0, 0, "keep", Some(0x3f900000), true),
            "ambiguous"
        )
        .is_err()
    );
}

// Catch a selected-cell-only comparison missing axes, flag bytes, unmapped bytes, or unrelated opaque content.
#[test]
fn compares_all_decoded_and_opaque_categories() {
    let a = PackageInspection::from_bytes(
        &fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false),
        "a",
    )
    .unwrap();
    let b = PackageInspection::from_bytes(
        &fixture(0x3f900000, 0x44898000, 0x80, 7, "changed", None, false),
        "b",
    )
    .unwrap();
    let result = compare_packages(&a, &b);
    assert!(result.is_ok(), "Supported package comparison must complete");
    let d = result.unwrap();
    assert_eq!(d.summary.body_words, 1);
    assert_eq!(d.summary.axis_words, 1);
    assert_eq!(d.summary.flag_bytes, 1);
    assert_eq!(d.summary.unmapped_bytes, 1);
    assert_eq!(d.summary.opaque_records, 1);
    assert_eq!(d.table_changes[0].coordinates, [0, 0, 0]);
    assert_eq!(d.table_changes[0].before, Some(0x3f800000));
    assert_eq!(
        d.byte_changes
            .iter()
            .find(|d| d.region == "flags")
            .unwrap()
            .offset,
        7
    );
}

// Catch a magic-looking native memory word being recursively parsed as an invented record.
#[test]
fn treats_memory_payload_as_data_even_when_it_starts_with_mo() {
    let m = PackageInspection::from_bytes(
        &fixture(0x4d6f0000, 0x447a0000, 0, 0, "keep", None, false),
        "magic",
    )
    .unwrap();
    assert_eq!(m.tables[0].body.words[0], 0x4d6f0000);
}

// Catch ignoring a file preamble when all decoded numeric words match.
#[test]
fn preamble_is_a_reported_representation_difference() {
    let bytes = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    let mut prefixed = vec![0xff, 0xff, 0, 0];
    prefixed.extend(&bytes);
    let a = PackageInspection::from_bytes(&bytes, "a").unwrap();
    let b = PackageInspection::from_bytes(&prefixed, "b").unwrap();
    let d = compare_packages(&a, &b).unwrap();
    assert_eq!(d.summary.body_words, 0);
    assert_eq!(d.summary.representation_records, 1);
}

// Catch accepting forged lengths or unimplemented codecs.
#[test]
fn malformed_frames_and_unsupported_codecs_fail_explicitly() {
    let mut bytes = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    bytes[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(PackageInspection::from_bytes(&bytes, "bad length").is_err());
    let mut bytes = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    bytes[3] = 0x55;
    assert!(PackageInspection::from_bytes(&bytes, "unknown codec").is_err());
}

fn compressed(kind: u32, raw: &[u8], metadata: u8) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(raw).unwrap();
    let mut data = (raw.len() as u32).to_be_bytes().to_vec();
    data.extend(encoder.finish().unwrap());
    let mut bytes = record(kind, &data);
    bytes[2] = metadata;
    bytes[3] = 0x1e;
    bytes
}
// Catch flattening a compressed child before retaining its own wrapper headers.
#[test]
fn nested_wrapper_headers_remain_visible_in_comparison() {
    let raw = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    let tail = record(0x04040004, b"keep");
    let build = |metadata| {
        let mut data = raw[12..raw.len() - tail.len()].to_vec();
        data.extend(compressed(0x04040004, &tail, metadata));
        let root = record(0x01000014, &data);
        compressed(0x01000014, &root, 0)
    };
    let a = PackageInspection::from_bytes(&build(0), "a").unwrap();
    let b = PackageInspection::from_bytes(&build(7), "b").unwrap();
    assert_eq!(
        a.records
            .iter()
            .filter(|r| r.role == "representation" && r.header[1] == 0x1e)
            .count(),
        2
    );
    let d = compare_packages(&a, &b).unwrap();
    assert_eq!(d.summary.body_words, 0);
    assert_eq!(d.summary.opaque_records, 0);
    assert_eq!(d.summary.representation_records, 2);
}

// Catch hashing a memory/data record while silently decoding declared table words from the wrong range or byte order.
#[test]
fn wrong_table_range_and_byte_order_fail_before_a_model_is_published() {
    let raw = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    // Preserve arbitrary binary input while replacing only an equal-length ASCII declaration.
    let mut bytes = raw.clone();
    let at = bytes.windows(9).position(|b| b == b"MSB_FIRST").unwrap();
    bytes[at..at + 9].copy_from_slice(b"LSB_FIRST");
    assert!(PackageInspection::from_bytes(&bytes, "wrong order").is_err());
    let mut bytes = raw;
    let at = bytes
        .windows(11)
        .position(|b| b == b"Offset=\"32\"")
        .unwrap();
    bytes[at + 8..at + 10].copy_from_slice(b"99");
    assert!(PackageInspection::from_bytes(&bytes, "wrong range").is_err());
}

// Catch NaN equality or signed-zero numeric comparison hiding a raw native bit change.
#[test]
fn raw_nan_and_signed_zero_bits_are_not_coerced_away() {
    let a = PackageInspection::from_bytes(
        &fixture(0x7fc00001, 0x447a0000, 0, 0, "keep", None, false),
        "a",
    )
    .unwrap();
    let b = PackageInspection::from_bytes(
        &fixture(0x7fc00002, 0x447a0000, 0, 0, "keep", None, false),
        "b",
    )
    .unwrap();
    let d = compare_packages(&a, &b).unwrap();
    assert_eq!(d.summary.body_words, 1);
    assert_eq!(d.table_changes[0].after, Some(0x7fc00002));
    let a = PackageInspection::from_bytes(&fixture(0, 0x447a0000, 0, 0, "keep", None, false), "a")
        .unwrap();
    let b = PackageInspection::from_bytes(
        &fixture(0x80000000, 0x447a0000, 0, 0, "keep", None, false),
        "b",
    )
    .unwrap();
    assert_eq!(compare_packages(&a, &b).unwrap().summary.body_words, 1);
}

// Public models can be caller-constructed: impossible dimensions must return an error rather than panic during coordinate conversion.
#[test]
fn invalid_public_axis_dimensions_return_an_error() {
    let a = PackageInspection::from_bytes(
        &fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false),
        "a",
    )
    .unwrap();
    let mut b = a.clone();
    b.tables[0].axes[0].max_sites = 0;
    b.tables[0].axes[0].values.as_mut().unwrap().words[0] = 0;
    let result = std::panic::catch_unwind(|| compare_packages(&a, &b));
    assert!(
        result.is_ok(),
        "Invalid axis dimensions must not cause a panic"
    );
    assert!(result.unwrap().is_err());
}

// Catch removing the aggregate result guard while still claiming bounded comparison output.
#[test]
fn excessive_changed_bytes_hit_the_result_budget() {
    let mut a = PackageInspection::from_bytes(
        &fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false),
        "a",
    )
    .unwrap();
    a.flags[0].bytes = vec![0; 1_000_001];
    let mut b = a.clone();
    b.flags[0].bytes.fill(1);
    let result = compare_packages(&a, &b);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("budget"));
}

fn scalar_fixture(kind: &str, offset: usize, word: u32) -> Vec<u8> {
    let mut children = root_children(&fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false));
    let xml = std::str::from_utf8(&children[0][12..]).unwrap();
    let declaration = format!(
        "<BuiltIn.Parameter Name=\"Count\"><Properties><Value Type=\"{kind}\" EnumID=\"1\"><Address Base=\"0\" Offset=\"{offset}\"/></Value></Properties></BuiltIn.Parameter><BuiltIn.Reference Name=\"Alias\"><Properties><ItemValue>Engine.Count</ItemValue></Properties></BuiltIn.Reference>"
    );
    let xml = xml.replace(
        "<BuiltIn.Table Name=\"Main\">",
        &(declaration + "<BuiltIn.Table Name=\"Main\">"),
    );
    children[0] = record(0x0201002c, xml.as_bytes());
    // Native current image in this synthetic fixture lives in the only section.
    let mut mem = children[2].clone();
    let payload = mem.len() - 64;
    if offset + 4 <= 64 {
        mem[payload + offset..payload + offset + 4].copy_from_slice(&word.to_be_bytes());
    }
    children[2] = mem;
    record(0x01000014, &sequence(children))
}

#[test]
fn scalar_annotations_keep_raw_differences_and_do_not_count_reference_aliases() {
    let a = PackageInspection::from_bytes(&scalar_fixture("u32", 52, 6), "before").unwrap();
    let b = PackageInspection::from_bytes(&scalar_fixture("u32", 52, 4), "after").unwrap();
    assert_eq!(a.parameters.len(), 1);
    assert_eq!(a.parameters[0].name, "Engine.Count");
    let d = compare_packages(&a, &b).unwrap();
    assert_eq!(d.parameter_changes.len(), 1);
    assert_eq!(
        d.parameter_changes[0].after.as_ref().unwrap().bytes,
        4u32.to_be_bytes()
    );
    assert_eq!(d.summary.unmapped_bytes, 1); // raw/non-table review remains independent
    assert_eq!(d.byte_changes[0].offset, 55);
}

#[test]
fn scalar_raw_bits_and_schema_changes_are_not_silently_coerced() {
    for (kind, a, b) in [
        ("f32", 0x7fc00001, 0x7fc00002),
        ("f32", 0, 0x80000000),
        ("s32", 0xffffffff, 0xfffffffe),
        ("s32e7", 1, 2),
        ("enum", 0, 1),
    ] {
        let a = PackageInspection::from_bytes(&scalar_fixture(kind, 52, a), "a").unwrap();
        let b = PackageInspection::from_bytes(&scalar_fixture(kind, 52, b), "b").unwrap();
        assert_eq!(compare_packages(&a, &b).unwrap().parameter_changes.len(), 1);
    }
    let raw = scalar_fixture("enum", 52, 0);
    let changed = with_schema(&raw, |x| x.replace("Name=\"A\"", "Name=\"Renamed\""));
    let a = PackageInspection::from_bytes(&raw, "a").unwrap();
    let b = PackageInspection::from_bytes(&changed, "b").unwrap();
    let d = compare_packages(&a, &b).unwrap();
    assert!(d.schema_changed);
    assert_eq!(d.parameter_changes.len(), 1);
    assert!(d.byte_changes.is_empty());
}

#[test]
fn unsupported_resource_types_remain_raw_and_declared_ranges_fail_closed() {
    let raw = scalar_fixture("unknown-storage", 52, 5);
    let a = PackageInspection::from_bytes(&raw, "unknown").unwrap();
    assert!(a.parameters.is_empty());
    assert_eq!(a.issues.len(), 1);
    let raw = with_schema(&scalar_fixture("u32", 52, 5), |x| {
        x.replace("BuiltIn.Parameter", "BuiltIn.IOResourceParameter")
    });
    let a = PackageInspection::from_bytes(&raw, "unqualified resource").unwrap();
    assert!(a.parameters.is_empty());
    assert_eq!(a.issues.len(), 1);
    assert!(PackageInspection::from_bytes(&scalar_fixture("u32", 63, 5), "overflow").is_err());
}

#[test]
fn preserved_package_exact_copy_keeps_unknown_compressed_envelopes() {
    use ecuworkbench_core::package_inspection::PreservedPackage;
    let raw = fixture(
        0x3f800000,
        0x447a0000,
        0,
        0,
        "opaque data kept",
        None,
        false,
    );
    let mut bytes = vec![0xff, 0xff, 0, 0];
    bytes.extend(compressed(0x01000014, &raw, 7));
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC.m1pkg-archive");
    let output = dir.path().join("SYNTHETIC-copy.m1pkg-archive");
    std::fs::write(&input, &bytes).unwrap();
    let doc = PreservedPackage::load_file(&input).unwrap();
    assert_eq!(doc.source_bytes(), bytes);
    let receipt = doc.export_unchanged_with(&output, &|| false).unwrap();
    assert!(receipt.readback_verified);
    assert_eq!(receipt.sha256, doc.inspection().sha256);
    assert_eq!(std::fs::read(&output).unwrap(), bytes);
    assert_eq!(std::fs::read(&input).unwrap(), bytes);
    assert!(doc.export_unchanged_with(&output, &|| false).is_err());
    assert!(doc.export_unchanged_with(&input, &|| false).is_err());
}

#[test]
fn preserved_package_rejects_changed_and_same_byte_replaced_sources() {
    use ecuworkbench_core::package_inspection::PreservedPackage;
    let bytes = fixture(0x3f800000, 0x447a0000, 0, 0, "keep", None, false);
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC.m1pkg");
    let output = dir.path().join("copy.m1pkg");
    std::fs::write(&input, &bytes).unwrap();
    let doc = PreservedPackage::load_file(&input).unwrap();
    std::fs::write(&input, b"changed").unwrap();
    assert!(doc.export_unchanged_with(&output, &|| false).is_err());
    assert!(!output.exists());
    std::fs::write(&input, &bytes).unwrap();
    std::fs::rename(&input, dir.path().join("old.m1pkg")).unwrap();
    std::fs::write(&input, &bytes).unwrap();
    assert!(doc.check_source_with(&|| false).is_err());
    assert!(doc.export_unchanged_with(&output, &|| false).is_err());
    assert!(!output.exists());
}

#[test]
fn preservation_cancellation_and_parse_cancellation_publish_nothing() {
    use ecuworkbench_core::package_inspection::PreservedPackage;
    let bytes = scalar_fixture("u32", 52, 6);
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC.m1pkg");
    let output = dir.path().join("copy.m1pkg");
    std::fs::write(&input, &bytes).unwrap();
    assert!(PreservedPackage::load_file_with(&input, &|| true).is_err());
    let doc = PreservedPackage::load_file(&input).unwrap();
    assert!(doc.export_unchanged_with(&output, &|| true).is_err());
    assert!(!output.exists());
    let calls = std::cell::Cell::new(0);
    assert!(
        PackageInspection::from_bytes_with(&bytes, "cancel", &|| {
            calls.set(calls.get() + 1);
            calls.get() > 6
        })
        .is_err()
    );
    assert!(calls.get() > 6);
}

#[cfg(unix)]
#[test]
fn preservation_rejects_dangling_symlink_destination() {
    use ecuworkbench_core::package_inspection::PreservedPackage;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("SYNTHETIC.m1pkg");
    let output = dir.path().join("copy.m1pkg");
    std::fs::write(&input, scalar_fixture("u32", 52, 6)).unwrap();
    std::os::unix::fs::symlink(dir.path().join("absent"), &output).unwrap();
    let doc = PreservedPackage::load_file(&input).unwrap();
    assert!(doc.export_unchanged_with(&output, &|| false).is_err());
}

#[test]
fn package_comparison_cancels_after_raw_scan_progress_without_partial_result() {
    use ecuworkbench_core::package_inspection::compare_packages_with;
    let mut a = PackageInspection::from_bytes(&scalar_fixture("u32", 52, 6), "a").unwrap();
    a.parameters.clear();
    a.tables.clear();
    a.flags.clear();
    a.records.clear();
    a.calibration[0].bytes.resize(128 * 1024, 0);
    let mut b = a.clone();
    for changed in [false, true] {
        if changed {
            b.calibration[0].bytes.fill(1);
        }
        let calls = std::cell::Cell::new(0);
        let error = compare_packages_with(&a, &b, &|| {
            let n = calls.get() + 1;
            calls.set(n);
            n == 12
        })
        .unwrap_err();
        assert!(error.to_string().contains("comparison cancelled"));
        assert_eq!(calls.get(), 12);
        assert_eq!(a.calibration[0].bytes.len(), 128 * 1024);
    }
    assert!(compare_packages_with(&a, &b, &|| true).is_err());
}
