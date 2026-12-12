use ecuworkbench_core::{
    CalibrationDocument, CalibrationItemKind, CalibrationSession, compact_native_number,
};

const XML: &str = "<?xml version=\"1.0\"?>\r\n<Configuration Locale=\"English_Australia.1252\"><!-- unknown &amp; preserved -->\r\n <Group Name=\"\"><Unknown Setting=\"keep &gt; 9\"/><Parameter Name=\"Engine.Offset\"><Cell Type=\"f32\" Unit=\"ratio\"> 1.00 </Cell></Parameter>\r\n <Table Name=\"Engine.Efficiency\"><X><Cells Type=\"f32\" Unit=\"deg/s\"><Cell Site=\"0,0,0\">1000</Cell><Cell Site=\"1,0,0\">2000</Cell></Cells></X><Y><Cells Type=\"f32\" Unit=\"Pa\"><Cell Site=\"0,0,0\">50000</Cell></Cells></Y><Body><Cells Type=\"f32\" Unit=\"ratio\"><Cell Site=\"0,0,0\" State=\"4\"> 10.0 </Cell><Cell Site=\"1,0,0\"><![CDATA[ 20.0 ]]></Cell></Cells></Body></Table>\r\n </Group></Configuration>";

// A serializer or empty export would destroy exact original bytes and unknown metadata.
#[test]
fn no_op_export_preserves_every_original_byte() {
    let bytes = [b"\xef\xbb\xbf".as_slice(), XML.as_bytes()].concat();
    let session =
        CalibrationSession::new(CalibrationDocument::load(&bytes, "synthetic.m1cfg").unwrap());
    assert_eq!(bytes, session.build_export().unwrap());
}

// Dropping native items/coordinates, scaling values, or enabling flagged/axis cells misrepresents the file.
#[test]
fn loads_native_values_axes_state_and_stable_ids_without_scaling() {
    let doc = CalibrationDocument::load(XML.as_bytes(), "synthetic").unwrap();
    assert_eq!(doc.items().len(), 2);
    let p = &doc.items()[0];
    assert_eq!(p.kind(), CalibrationItemKind::Parameter);
    assert_eq!(p.cells()[0].original_text(), "1.00");
    assert_eq!(p.cells()[0].id(), "item:Engine.Offset/Parameter/0,0,0");
    assert!(p.cells()[0].is_editable());
    let t = &doc.items()[1];
    assert_eq!((t.unit(), t.native_type()), ("ratio", "f32"));
    assert_eq!(t.cells()[1].coordinates(), [1, 0, 0]);
    assert_eq!(t.cells()[1].original_text(), "20.0");
    assert_eq!(t.cells()[0].state(), Some("4"));
    assert!(!t.cells()[0].is_editable());
    assert_eq!(t.axes()[0].unit(), "deg/s");
    assert!(
        t.axes()
            .iter()
            .flat_map(|a| a.cells())
            .all(|c| !c.is_editable())
    );
    assert!(doc.cell(t.axes()[0].cells()[0].id()).is_some());
}

// A permissive parser would admit ambiguous identities/patch spans, malformed XML, DTDs or wrong encodings.
#[test]
fn rejects_unsafe_unsupported_and_ambiguous_documents() {
    for xml in [
        "<!DOCTYPE Configuration><Configuration/>",
        "<!DOCTYPE Configuration [<!ENTITY p '2'>]><Configuration/>",
        "<Configuration><Parameter Name='P'/><Parameter Name='P'/></Configuration>",
        "<Configuration><Table Name='T'><Body><Cells Type='f32'><Cell Site='0,0,0'>1</Cell><Cell Site='00,0,0'>2</Cell></Cells></Body></Table></Configuration>",
        "<Configuration><Table Name='T'><Body><Cells Type='f32'><Cell>1</Cell></Cells></Body></Table></Configuration>",
        "<Configuration><Table Name='T'><Body/><Body/></Table></Configuration>",
        "<Configuration><Table Name='T'><Body><Cells><Cell Site='-1,0,0'>1</Cell></Cells></Body></Table></Configuration>",
        "<Configuration><Group></Configuration>",
        "<TuneConfig/>",
        "<Configuration xmlns='urn:unknown'/>",
        "<Configuration/><Configuration/>",
        "<Configuration Bad='1' Bad='2'/>",
        "<Configuration>\u{0}</Configuration>",
        "<?xml version='1.0' encoding='windows-1252'?><Configuration/>",
    ] {
        assert!(
            CalibrationDocument::load(xml.as_bytes(), "invalid").is_err(),
            "accepted {xml:?}"
        );
    }
    for bytes in [
        vec![],
        vec![0xff, 0x61],
        vec![0xff, 0xfe, 0, 0],
        vec![0; 32 * 1024 * 1024 + 1],
    ] {
        assert!(CalibrationDocument::load(&bytes, "invalid").is_err());
    }
}

// Entity/nested/comment content and conflicting metadata must stay inspectable without becoming writable.
#[test]
fn ambiguous_content_and_metadata_are_inspection_only() {
    for (kind, value) in [
        ("enum", "1"),
        ("text", "2"),
        ("f32", "NaN"),
        ("f32", "&#49;"),
        ("f32", "<Unknown>1</Unknown>"),
        ("f32", "1<!--gap-->2"),
    ] {
        let xml = format!(
            "<Configuration><Parameter Name='P'><Cell Type='{kind}'>{value}</Cell></Parameter></Configuration>"
        );
        let doc = CalibrationDocument::load(xml.as_bytes(), "synthetic").unwrap();
        assert!(!doc.items()[0].cells()[0].is_editable(), "{xml}");
    }
    for attrs in ["Type='text'", "Unit='rpm'"] {
        let xml = format!(
            "<Configuration><Table Name='T'><Body><Cells Type='f32' Unit='ratio'><Cell Site='0,0,0' {attrs}>1</Cell></Cells></Body></Table></Configuration>"
        );
        let doc = CalibrationDocument::load(xml.as_bytes(), "synthetic").unwrap();
        assert!(!doc.items()[0].cells()[0].is_editable());
        assert!(
            [doc.items()[0].native_type(), doc.items()[0].unit()].contains(&"(metadata differs)")
        );
    }
    let doc = CalibrationDocument::load(b"<Configuration><Parameter Name='P'><Cell Site='0,0,0' Type='f32' Unit='ratio'>1</Cell><Cell Site='1,0,0' Type='f32' Unit='Pa'>2</Cell></Parameter></Configuration>", "synthetic").unwrap();
    assert_eq!(doc.items()[0].unit(), "(metadata differs)");
    assert!(doc.items()[0].cells().iter().all(|c| !c.is_editable()));
}

// Long scientific source text must fit the display without losing native float bits.
#[test]
fn compact_numbers_keep_native_float_bits() {
    assert_eq!(
        compact_native_number("7.5000000000000000000000E-01"),
        "0.75"
    );
    assert_eq!(compact_native_number("-0.000000000E+00"), "-0");
    assert_eq!(compact_native_number("Not in Use"), "Not in Use");
    for text in [
        "1.401298464324817e-45",
        "3.4028234663852886e38",
        "1.23456789012345",
    ] {
        assert_eq!(
            text.parse::<f32>().unwrap().to_bits(),
            compact_native_number(text)
                .parse::<f32>()
                .unwrap()
                .to_bits()
        );
    }
}

fn session() -> CalibrationSession {
    CalibrationSession::new(CalibrationDocument::load(XML.as_bytes(), "synthetic").unwrap())
}
fn scalar_id(s: &CalibrationSession) -> String {
    s.document().items()[0].cells()[0].id().to_owned()
}

// Rewriting XML or entire cells would destroy CDATA and surrounding exact source bytes.
#[test]
fn edits_only_selected_numeric_span_and_reopens() {
    let mut s = session();
    let id = s.document().items()[1].cells()[1].id().to_owned();
    assert!(s.stage(&id, "21.25").unwrap());
    let expected = XML
        .replace("<![CDATA[ 20.0 ]]>", "<![CDATA[ 21.25 ]]>")
        .into_bytes();
    assert_eq!(s.build_export().unwrap(), expected);
    let change = &s.changes()[0];
    assert_eq!(
        (&*change.before, &*change.after, &*change.site),
        ("20.0", "21.25", "1,0,0")
    );
}

// Lexical-only equivalent input must not add a change or undo step; reverting restores original spelling.
#[test]
fn f32_equivalence_reversion_and_history_are_bit_exact() {
    let mut s = session();
    let id = scalar_id(&s);
    assert!(!s.stage(&id, "1.00000004").unwrap());
    assert!(!s.can_undo());
    assert!(s.changes().is_empty());
    assert_eq!(s.value(&id).unwrap(), "1.00");
    s.stage(&id, "1.23456789012345").unwrap();
    assert_eq!(s.value(&id).unwrap(), "1.2345679");
    assert!(s.undo());
    assert_eq!(s.value(&id).unwrap(), "1.00");
    assert!(s.changes().is_empty());
    assert!(s.redo());
    assert_eq!(s.value(&id).unwrap(), "1.2345679");
    assert!(s.undo());
    s.stage(&id, "2.5").unwrap();
    assert!(!s.redo());
    s.stage(&id, "1").unwrap();
    assert!(s.changes().is_empty());
    assert!(s.undo());
    assert_eq!(s.value(&id).unwrap(), "2.5");
    s.stage(&id, "-0").unwrap();
    assert_eq!(s.value(&id).unwrap(), "-0");
    s.stage(&id, "0").unwrap();
    assert_eq!(s.value(&id).unwrap(), "0");
}

// Invalid text, axes, unknown IDs and flagged cells must fail without changing history or staged bytes.
#[test]
fn rejects_invalid_or_protected_edits_without_state_change() {
    let mut s = session();
    let id = scalar_id(&s);
    for text in [
        "NaN",
        "Infinity",
        "1e40",
        "1e-50",
        "1e-4000",
        "1,25",
        "<Cell>2</Cell>",
        "",
        "  ",
        "1 2",
    ] {
        assert!(s.stage(&id, text).is_err(), "accepted {text:?}");
        assert!(s.changes().is_empty());
        assert!(!s.can_undo());
    }
    let axis = s.document().items()[1].axes()[0].cells()[0].id().to_owned();
    let flagged = s.document().items()[1].cells()[0].id().to_owned();
    for id in [axis.as_str(), flagged.as_str(), "not in document"] {
        assert!(s.stage(id, "2").is_err());
    }
    assert!(s.value("not in document").is_err());
}

// f32 boundary values and signed zero must reopen without native precision loss.
#[test]
fn float32_boundaries_roundtrip() {
    for (text, expected) in [
        ("1.401298464324817e-45", "1E-45"),
        ("3.4028234663852886e38", "3.4028235E+38"),
        ("-0", "-0"),
        ("0.00001", "1E-05"),
        ("1e9", "1E+09"),
    ] {
        let mut s = session();
        let id = scalar_id(&s);
        s.stage(&id, text).unwrap();
        assert_eq!(s.value(&id).unwrap(), expected);
        let reopened = CalibrationDocument::load(&s.build_export().unwrap(), "output").unwrap();
        assert_eq!(reopened.cell(&id).unwrap().original_text(), expected);
    }
}

// Disk export must produce verified new bytes while leaving the loaded source and existing files intact.
#[test]
fn file_export_is_verified_non_overwriting_and_bound_to_loaded_source() {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let source = dir.path().join("source.m1cfg");
    std::fs::write(&source, XML).unwrap();
    let mut s = CalibrationSession::new(CalibrationDocument::load_file(&source).unwrap());
    let id = scalar_id(&s);
    s.stage(&id, "2.5").unwrap();
    let output = dir.path().join("out-é猫🚗.m1cfg");
    let receipt = s.export_file(&output).unwrap();
    assert!(receipt.readback_verified);
    assert_eq!(receipt.change_count, 1);
    assert_eq!(
        std::fs::read(&output).unwrap(),
        XML.replace("> 1.00 <", "> 2.5 <").as_bytes()
    );
    assert_eq!(std::fs::read(&source).unwrap(), XML.as_bytes());
    assert_eq!(
        receipt.output_hash,
        CalibrationDocument::load_file(&output)
            .unwrap()
            .source_hash()
    );
    assert!(s.export_file(&source).is_err());
    assert!(s.export_file(&output).is_err());
    assert_eq!(std::fs::read(&source).unwrap(), XML.as_bytes());
    assert_eq!(std::fs::read(&output).unwrap(), s.build_export().unwrap());
    std::fs::write(&source, format!("{XML} ")).unwrap();
    let stale = dir.path().join("stale.m1cfg");
    assert!(s.export_file(&stale).is_err());
    assert!(!stale.exists());
    std::fs::remove_file(&source).unwrap();
    let missing = dir.path().join("missing.m1cfg");
    assert!(s.export_file(&missing).is_err());
    assert!(!missing.exists());
}

// Failed publication must leave no final calibration and retain only a clearly named, complete temporary file.
#[test]
fn failed_publication_retains_reviewable_temporary_bytes() {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let s = session();
    let destination = dir.path().join(format!("{}.m1cfg", "x".repeat(300)));
    let error = s.export_file(&destination).unwrap_err();
    let temps: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(temps.len(), 1);
    assert!(
        temps[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".ecuworkbench-")
    );
    assert_eq!(std::fs::read(&temps[0]).unwrap(), XML.as_bytes());
    assert!(error.to_string().contains(&temps[0].display().to_string()));
}

// Foreign attributes must never grant f32 editability or hide a native State protection flag.
#[test]
fn namespaced_attributes_do_not_override_native_metadata() {
    let xml = "<Configuration xmlns:f='urn:other'><Parameter Name='P'><Cell f:Type='f32'>1</Cell></Parameter></Configuration>";
    let doc = CalibrationDocument::load(xml.as_bytes(), "synthetic").unwrap();
    assert_eq!(doc.items()[0].native_type(), "");
    assert!(!doc.items()[0].cells()[0].is_editable());
    let xml = "<Configuration xmlns:f='urn:other'><Parameter Name='P'><Cell Type='f32' State='4' f:State='0'>1</Cell></Parameter></Configuration>";
    let doc = CalibrationDocument::load(xml.as_bytes(), "synthetic").unwrap();
    assert_eq!(doc.items()[0].cells()[0].state(), Some("4"));
    assert!(!doc.items()[0].cells()[0].is_editable());
}

// XML 1.1 has different character rules and is outside the supported C# native XML contract.
#[test]
fn rejects_xml_11_declaration() {
    assert!(
        CalibrationDocument::load(b"<?xml version='1.1'?><Configuration/>", "synthetic").is_err()
    );
}

// Equally short decimal ties may differ lexically; reopening must preserve the intended native bits.
#[test]
fn canonical_decimal_ties_preserve_native_bits() {
    for expected in ["-272190.12", "-2108357.2", "-523277.62"] {
        let mut s = session();
        let id = scalar_id(&s);
        s.stage(&id, expected).unwrap();
        let reopened = CalibrationDocument::load(&s.build_export().unwrap(), "output").unwrap();
        assert_eq!(
            reopened
                .cell(&id)
                .unwrap()
                .original_text()
                .parse::<f32>()
                .unwrap()
                .to_bits(),
            expected.parse::<f32>().unwrap().to_bits()
        );
    }
}

// XML allocation and recursion must be bounded even when the file itself is below 32 MiB.
#[test]
fn enforces_structure_and_cell_limits_before_excessive_work() {
    let deep = format!(
        "<Configuration>{}{}</Configuration>",
        "<Group>".repeat(130),
        "</Group>".repeat(130)
    );
    assert!(CalibrationDocument::load(deep.as_bytes(), "deep").is_err());
    let many = format!(
        "<Configuration>{}</Configuration>",
        "<Unknown/>".repeat(1_000_000)
    );
    assert!(CalibrationDocument::load(many.as_bytes(), "many-elements").is_err());
    let mut cells = String::from("<Configuration><Table Name='T'><Body><Cells Type='f32'>");
    use std::fmt::Write;
    for x in 0..=ecuworkbench_core::MAX_CELLS {
        write!(&mut cells, "<Cell Site='{x},0,0'>1</Cell>").unwrap();
    }
    cells.push_str("</Cells></Body></Table></Configuration>");
    assert!(CalibrationDocument::load(cells.as_bytes(), "too-many-cells").is_err());
}

// Caller-owned buffers and XML-looking comments must never mutate or redirect a numeric patch.
#[test]
fn owns_source_buffers_and_ignores_fake_comment_and_cdata_cells() {
    let xml=XML.replace("<Group Name=\"\">","<Group Name=\"\"><!-- <Cell Site='0,0,0'>1.00</Cell> --><Unknown><![CDATA[<Cell Type='f32'>20.0</Cell>]]></Unknown>");
    let mut bytes = xml.as_bytes().to_vec();
    let mut s = CalibrationSession::new(CalibrationDocument::load(&bytes, "synthetic").unwrap());
    bytes[0] = 0;
    let mut output = s.build_export().unwrap();
    output[0] = 0;
    assert_eq!(s.build_export().unwrap(), xml.as_bytes());
    let id = scalar_id(&s);
    s.stage(&id, "2.5").unwrap();
    assert_eq!(
        s.build_export().unwrap(),
        xml.replace("> 1.00 <", "> 2.5 <").as_bytes()
    );
}

// Native metadata requires exact case and absent/zero State; XML namespace and sibling metadata cannot grant access.
#[test]
fn editability_is_conservative_for_state_and_container_metadata() {
    for (kind, state, expected) in [
        ("f32", "", true),
        ("f32", " State='0'", true),
        ("f32", " State='000'", true),
        ("f32", " State='+0'", false),
        ("f32", " State='-0'", false),
        ("f32", " State='4294967296'", false),
        ("f32", " State='unknown'", false),
        ("F32", "", false),
    ] {
        let xml = format!(
            "<Configuration><Parameter Name='P'><Cell Type='{kind}'{state}>1</Cell></Parameter></Configuration>"
        );
        let doc = CalibrationDocument::load(xml.as_bytes(), "synthetic").unwrap();
        assert_eq!(doc.items()[0].cells()[0].is_editable(), expected, "{xml}");
    }
    let xml=b"<Configuration><Table Name='T'><Body><Cells Type='enum'><Cell Site='0,0,0' Type='f32'>1</Cell></Cells></Body></Table><Parameter Name='P'><Cell Site='0,0,0' Type='f32'>1</Cell><Cell Site='1,0,0'>2</Cell></Parameter></Configuration>";
    let doc = CalibrationDocument::load(xml, "synthetic").unwrap();
    assert!(
        doc.items()
            .iter()
            .flat_map(|i| i.cells())
            .all(|c| !c.is_editable())
    );
    assert_eq!(doc.items()[1].native_type(), "(metadata differs)");
}

// Native names must use stable escaped IDs while foreign namespace descendants remain unknown preserved data.
#[test]
fn stable_ids_escape_unicode_and_ignore_foreign_groups() {
    let xml = "<Configuration xmlns:f='urn:other'><f:Group><Parameter Name='hidden'/></f:Group><Group><Parameter Name='猫 /%'><Cell Type='f32'>.75</Cell></Parameter></Group></Configuration>";
    let doc = CalibrationDocument::load(xml.as_bytes(), "synthetic").unwrap();
    assert_eq!(doc.items().len(), 1);
    assert_eq!(
        doc.items()[0].cells()[0].id(),
        "item:%E7%8C%AB%20%2F%25/Parameter/0,0,0"
    );
    assert_eq!(
        CalibrationSession::new(doc).build_export().unwrap(),
        xml.as_bytes()
    );
}

// Even concurrent callers selecting one new path must publish at most one complete calibration.
#[test]
fn concurrent_exports_never_replace_another_completed_output() {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let output = dir.path().join("race.m1cfg");
    let mut a = session();
    let id = scalar_id(&a);
    a.stage(&id, "2.5").unwrap();
    let mut b = session();
    b.stage(&id, "3.5").unwrap();
    let barrier = std::sync::Barrier::new(2);
    let (a_result, b_result) = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            barrier.wait();
            a.export_file(&output)
        });
        let second = scope.spawn(|| {
            barrier.wait();
            b.export_file(&output)
        });
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(
        usize::from(a_result.is_ok()) + usize::from(b_result.is_ok()),
        1
    );
    let winner = if a_result.is_ok() { &a } else { &b };
    assert_eq!(
        std::fs::read(&output).unwrap(),
        winner.build_export().unwrap()
    );
}

// Publishing a substituted staging pathname would issue a verified receipt for unrelated bytes.
#[test]
fn replacement_of_temporary_path_cannot_publish_unverified_bytes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let xml = format!(
        "<Configuration>{}<Parameter Name='P'><Cell Type='f32'>1</Cell></Parameter></Configuration>",
        "<Unknown/>".repeat(400_000)
    );
    let s =
        CalibrationSession::new(CalibrationDocument::load(xml.as_bytes(), "synthetic").unwrap());
    let output = dir.path().join("output.m1cfg");
    let stop = AtomicBool::new(false);
    let (result, attempted) = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            while !stop.load(Ordering::SeqCst) {
                for entry in std::fs::read_dir(dir.path()).unwrap() {
                    let path = entry.unwrap().path();
                    if path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".ecuworkbench-")
                    {
                        if std::fs::rename(&path, dir.path().join("held-original.tmp")).is_ok() {
                            let mut replacement = std::fs::OpenOptions::new()
                                .create_new(true)
                                .write(true)
                                .open(&path)
                                .unwrap();
                            std::io::Write::write_all(&mut replacement, b"REPLACEMENT SENTINEL")
                                .unwrap();
                        }
                        return true;
                    }
                }
                std::thread::yield_now();
            }
            false
        });
        let result = s.export_file(&output);
        stop.store(true, Ordering::SeqCst);
        (result, watcher.join().unwrap())
    });
    assert!(
        attempted,
        "watcher did not exercise the real temporary-file boundary"
    );
    if result.is_ok() {
        assert!(
            std::fs::read(&output).unwrap() == xml.as_bytes(),
            "Published bytes differed from the verified document"
        );
    } else {
        assert!(!output.exists());
    }
}

fn encoded(text: &str, form: usize) -> Vec<u8> {
    match form {
        0 => text.as_bytes().to_vec(),
        1 => [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat(),
        2 | 4 => [
            if form == 2 { vec![0xff, 0xfe] } else { vec![] },
            text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ]
        .concat(),
        _ => [
            if form == 3 { vec![0xfe, 0xff] } else { vec![] },
            text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        ]
        .concat(),
    }
}
// Character spans must map to original byte spans after non-ASCII content in every supported encoding.
#[test]
fn edits_preserve_all_supported_encodings_boms_and_unicode() {
    for form in 0..6 {
        let label = if form < 2 { "utf-8" } else { "utf-16" };
        let xml = XML
            .replace(
                "version=\"1.0\"",
                &format!("version=\"1.0\" encoding=\"{label}\""),
            )
            .replace("unknown &amp; preserved", "unknown é 猫 🚗 &amp; preserved");
        let original = encoded(&xml, form);
        let mut s =
            CalibrationSession::new(CalibrationDocument::load(&original, "synthetic").unwrap());
        assert_eq!(s.build_export().unwrap(), original);
        let id = scalar_id(&s);
        s.stage(&id, "-3.5").unwrap();
        assert_eq!(
            s.build_export().unwrap(),
            encoded(&xml.replace("> 1.00 <", "> -3.5 <"), form)
        );
    }
}
